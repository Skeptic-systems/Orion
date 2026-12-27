//! Music without end: the model suggests five songs at a time, and asks for
//! more follow shortly before they run out.

use super::client::{self as ai, Turn};
use super::{tools, toon};
use crate::model::{Track, shuffled};
use crate::spotify::client;
use crate::{cache, host, session};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

const PROMPT: &str = include_str!("queue-prompt.md");
const PLAYED: &str = "ai-played";
const MAX_PLAYED: usize = 500;
const WATCH_EVERY: Duration = Duration::from_secs(3);
const BATCH: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct Queued {
    pub name: String,
    pub artists: String,
    pub uri: String,
}

#[derive(Clone, Debug, Default)]
pub struct Queue {
    pub active: bool,
    pub loading: bool,
    pub tracks: Vec<Queued>,
    pub current: usize,
    pub error: Option<String>,
    mood: Option<String>,
    /// Counts starts and stops, so an outdated answer is told from a current one.
    run: u64,
}

store!(pub QUEUE: Queue);

/// Oldest first.
static HISTORY: Mutex<Option<Vec<String>>> = Mutex::new(None);

fn history<R>(work: impl FnOnce(&mut Vec<String>) -> R) -> R {
    let mut history = HISTORY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    work(history.get_or_insert_with(|| cache::load(PLAYED)))
}

fn remember(uris: impl IntoIterator<Item = String>) {
    history(|played| {
        for uri in uris {
            if !played.contains(&uri) {
                played.push(uri);
            }
        }
        let excess = played.len().saturating_sub(MAX_PLAYED);
        played.drain(..excess);
        cache::save(PLAYED, played);
    });
}

pub fn is_active() -> bool {
    QUEUE.read().active
}

pub fn stop() {
    let idle = {
        let queue = QUEUE.read();
        !queue.active && queue.tracks.is_empty() && queue.error.is_none()
    };
    if !idle {
        QUEUE.update(|queue| {
            *queue = Queue {
                run: queue.run + 1,
                ..Default::default()
            }
        });
    }
}

fn is_current(run: u64) -> bool {
    let queue = QUEUE.read();
    queue.active && queue.run == run
}

pub async fn start(mood: Option<String>) -> Result<(), String> {
    if session::owns_playback() {
        return Err("Stop the local playlist before starting AI DJ.".into());
    }
    let run = QUEUE.update(|queue| {
        if queue.active {
            return None;
        }
        *queue = Queue {
            active: true,
            mood,
            run: queue.run + 1,
            ..Default::default()
        };
        Some(queue.run)
    });
    let Some(run) = run else { return Ok(()) };
    let started = async {
        let batch = next_batch().await?;
        // Something else was started while the model was thinking.
        if !is_current(run) || session::owns_playback() {
            return Ok(());
        }
        let uris: Vec<String> = batch.iter().map(|track| track.uri.clone()).collect();
        remember(uris.clone());
        QUEUE.update(|queue| queue.tracks = batch);
        client::play_uris(&uris, 0).await?;
        host::spawn(watch(run, uris.first().cloned()));
        Ok(())
    }
    .await;
    if let Err(error) = &started {
        QUEUE.update(|queue| {
            if queue.run == run {
                let error = Some(String::clone(error));
                *queue = Queue {
                    error,
                    run: run + 1,
                    ..Default::default()
                };
            }
        });
    }
    started
}

/// Boxed, because the queue asks the model, the model may start a queue, and
/// the compiler cannot look through that circle.
fn watch(run: u64, last: Option<String>) -> BoxFuture<'static, ()> {
    Box::pin(watch_queue(run, last))
}

async fn watch_queue(run: u64, mut last: Option<String>) {
    loop {
        tokio::time::sleep(WATCH_EVERY).await;
        if !is_current(run) {
            return;
        }
        let Ok(Some(playing)) = client::currently_playing().await else {
            continue;
        };
        let Some(uri) = playing.track.map(|track| track.uri) else {
            continue;
        };
        if last.as_ref() == Some(&uri) || !is_current(run) {
            continue;
        }
        last = Some(uri.clone());
        let at = QUEUE
            .read()
            .tracks
            .iter()
            .position(|track| track.uri == uri);
        let Some(at) = at else {
            // Someone chose something else, which ends the queue.
            if !history(|played| played.contains(&uri)) {
                stop();
                return;
            }
            continue;
        };
        QUEUE.update(|queue| queue.current = at);
        remember([uri]);
        if QUEUE.read().tracks.len() - at - 1 > 2 {
            continue;
        }
        match next_batch().await {
            Ok(batch) if is_current(run) => {
                remember(batch.iter().map(|track| track.uri.clone()));
                QUEUE.update(|queue| queue.tracks.extend(batch.iter().cloned()));
                for track in batch {
                    if !session::owns_playback()
                        && let Err(error) = client::add_to_queue(&track.uri).await
                    {
                        log::warn!("AI queue could not add a track: {error}");
                    }
                }
            }
            Ok(_) => return,
            Err(error) => log::warn!("AI queue got no next batch: {error}"),
        }
    }
}

async fn next_batch() -> Result<Vec<Queued>, String> {
    QUEUE.update(|queue| queue.loading = true);
    let batch = build_batch().await;
    QUEUE.update(|queue| queue.loading = false);
    batch
}

#[derive(Deserialize)]
struct Suggestion {
    n: String,
    a: String,
}

fn suggestions(answer: &str) -> Result<Vec<Suggestion>, String> {
    let list = answer
        .find('[')
        .zip(answer.rfind(']'))
        .and_then(|(from, to)| answer.get(from..=to))
        .ok_or("Invalid AI response format")?;
    serde_json::from_str(list).map_err(|error| format!("Failed to parse AI suggestions: {error}"))
}

async fn build_batch() -> Result<Vec<Queued>, String> {
    let model = ai::connection().await.ok_or("No AI provider configured")?;
    let (recent, artists) = tokio::try_join!(
        client::recently_played(30),
        client::top_artists("short_term", 10)
    )?;
    let mut sample = shuffled(recent.clone());
    sample.truncate(15);
    let artists: Vec<[String; 2]> = shuffled(artists)
        .into_iter()
        .map(|(name, genres)| {
            let genres = genres.into_iter().take(3).collect::<Vec<_>>().join(", ");
            [
                name,
                if genres.is_empty() {
                    "unknown".into()
                } else {
                    genres
                },
            ]
        })
        .collect();
    let mood = QUEUE.read().mood.as_ref().map_or_else(String::new, |mood| {
        format!(
            "\n\nIMPORTANT USER REQUEST: The user specifically wants \"{mood}\". Prioritize \
             this mood/genre!"
        )
    });
    let prompt = format!(
        "[{:06x}] Recent tracks (TOON):\n{}\n\nTop artists (TOON):\n{}{mood}\n\nSuggest 5 tracks \
         that would flow well. Consider energy, mood, and genre continuity.",
        rand::random::<u32>() & 0xff_ffff,
        tools::encode(&sample),
        toon::table(["n", "g"], &artists),
    );
    let turn = Turn {
        from_user: true,
        text: prompt,
    };
    let answer = model.generate(PROMPT, &[turn], false, 1).await?;

    let mut seen: HashSet<String> = recent.into_iter().map(|track| track.uri).collect();
    seen.extend(history(|played| played.clone()));
    let mut batch = Vec::new();
    for suggestion in shuffled(suggestions(&answer.text)?) {
        if let Some(uri) = find(&suggestion.n, &suggestion.a).await
            && seen.insert(uri.clone())
        {
            batch.push(Queued {
                name: suggestion.n,
                artists: suggestion.a,
                uri,
            });
        }
    }
    if batch.is_empty() {
        batch = fallback(&mut seen).await?;
    }
    if batch.is_empty() {
        return Err("Could not find any new tracks to play".into());
    }
    Ok(shuffled(batch))
}

async fn fallback(seen: &mut HashSet<String>) -> Result<Vec<Queued>, String> {
    let queries = [
        "indie hits 2020s",
        "alternative rock classics",
        "electronic dance",
        "pop hits",
        "r&b soul",
        "hip hop essentials",
        "rock anthems",
    ];
    for query in shuffled(queries.to_vec()).into_iter().take(3) {
        let mut found = shuffled(client::search_tracks(query, 20).await?);
        found.retain(|track| seen.insert(track.uri.clone()));
        if !found.is_empty() {
            let queued = found.into_iter().take(BATCH).map(|track| Queued {
                artists: track.artist_line(),
                name: track.name,
                uri: track.uri,
            });
            return Ok(queued.collect());
        }
    }
    Ok(Vec::new())
}

async fn find(name: &str, artist: &str) -> Option<String> {
    let found = client::search_tracks(&format!("{name} {artist}"), 5)
        .await
        .ok()?;
    if let Some(track) = best_match(&found, name, artist).or(found.first()) {
        return Some(track.uri.clone());
    }
    let found = client::search_tracks(name, 3).await.ok()?;
    found.first().map(|track| track.uri.clone())
}

fn best_match<'a>(found: &'a [Track], name: &str, artist: &str) -> Option<&'a Track> {
    let (name, artist) = (name.to_lowercase(), artist.to_lowercase());
    let either = |a: &str, b: &str| a.contains(b) || b.contains(a);
    found.iter().find(|track| {
        track
            .artists
            .iter()
            .any(|credited| either(&credited.name.to_lowercase(), &artist))
            && either(&track.name.to_lowercase(), &name)
    })
}

#[cfg(test)]
mod tests {
    use super::suggestions;

    #[test]
    fn suggestions_are_found_inside_chatter() {
        let answer = "Here you go:\n```json\n[{\"n\":\"Dreams\",\"a\":\"Fleetwood Mac\"}]\n```";
        assert_eq!(suggestions(answer).unwrap()[0].n, "Dreams");
        assert!(suggestions("] nothing [").is_err());
    }
}
