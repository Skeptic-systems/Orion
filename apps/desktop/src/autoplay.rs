//! Spotify's autoplay, rebuilt on what the Web API still allows. Whatever was
//! playing ends first; then a radio built from the session takes over, and the
//! last song of a radio starts the next one.
//!
//! The radio is started as its own `uris` context, never pushed onto the user
//! queue: Spotify plays the queue before the context and the Web API cannot
//! remove from it, so radio songs left there would jump ahead of the next
//! playlist. Spotify stops when a context runs out; that stop is the signal.

use crate::backend::debug::write_log;
use crate::model::{Track, now_ms};
use crate::related::{self, Seed};
use crate::spotify::{self, client, keep_alive, web_playback};
use crate::{ai, host, session};
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

#[derive(Clone, Debug)]
struct Sample {
    track: Track,
    playing: bool,
    position_ms: u64,
    duration_ms: u64,
    sampled_at: i64,
    /// Tracks Spotify plays after this one; `None` when unknown.
    upcoming: Option<usize>,
}

/// Long enough that running out is rare, small enough to build quickly.
const RADIO_SIZE: usize = 40;
/// How close to its end a track must have got for a stop to mean "ran out".
pub const END_SLACK_MS: u64 = 2500;
const POLL: Duration = Duration::from_millis(2500);
/// A remote device's queue costs a request, so it is re-read at most this often.
const QUEUE_RECHECK_MS: i64 = 8000;
const RETRY_MS: i64 = 5000;
const HISTORY_SIZE: usize = 200;
/// Recent tracks whose artists also seed the radio, so it follows the session.
const SEED_TRACKS: usize = 5;

// Tracks of the radio currently playing, for the "Autoplay" label.
store!(pub RADIO: HashSet<String>);

type Building = Shared<BoxFuture<'static, Vec<Track>>>;

#[derive(Default)]
struct Watch {
    last: Option<Sample>,
    history: Vec<Track>,
    prepared: Option<(String, Building)>,
    starting: bool,
    retry: Option<(Track, i64)>,
    remote_queue: Option<(String, i64, usize)>,
}

static WATCH: LazyLock<Mutex<Watch>> = LazyLock::new(Default::default);

fn watch<R>(work: impl FnOnce(&mut Watch) -> R) -> R {
    work(
        &mut WATCH
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    )
}

/// Fails when Spotify cannot be read; `None` when nothing is loaded.
async fn read_sample(fresh_queue: bool) -> Result<Option<Sample>, String> {
    if web_playback::is_ready()
        && let Some(local) = web_playback::local()
        && let Some(track) = local.track
    {
        return Ok(Some(Sample {
            track,
            playing: !local.paused,
            position_ms: local.position_ms,
            duration_ms: local.duration_ms,
            sampled_at: local.sampled_at,
            upcoming: Some(local.next_track_count),
        }));
    }
    let Some(current) = client::currently_playing().await? else {
        return Ok(None);
    };
    let Some(track) = current.track else {
        return Ok(None);
    };
    Ok(Some(Sample {
        playing: current.is_playing,
        position_ms: current.progress_ms,
        duration_ms: track.duration_ms,
        sampled_at: now_ms(),
        upcoming: remote_upcoming(&track.id, fresh_queue).await,
        track,
    }))
}

async fn remote_upcoming(track_id: &str, fresh: bool) -> Option<usize> {
    if !fresh
        && let Some((id, at, upcoming)) = watch(|watch| watch.remote_queue.clone())
        && id == track_id
        && now_ms() - at < QUEUE_RECHECK_MS
    {
        return Some(upcoming);
    }
    // With nothing left, Spotify echoes the current track back several times
    // instead of answering with an empty list.
    let queue = client::queue_ids().await.ok()?;
    let upcoming = queue.iter().filter(|id| *id != track_id).count();
    watch(|watch| watch.remote_queue = Some((track_id.into(), now_ms(), upcoming)));
    Some(upcoming)
}

fn remember(track: &Track) {
    let previous = watch(|watch| {
        let previous = watch.history.last().map(|track| track.id.clone());
        if previous.as_ref() == Some(&track.id) {
            return None;
        }
        watch.history.push(track.clone());
        let excess = watch.history.len().saturating_sub(HISTORY_SIZE);
        watch.history.drain(..excess);
        previous
    });
    // Left the radio for something else: the label goes with it.
    let left = previous.is_some_and(|previous| {
        let radio = RADIO.read();
        radio.contains(&previous) && !radio.contains(&track.id)
    });
    if left {
        RADIO.set(HashSet::new());
    }
}

fn build_radio(seed: &Track) -> Building {
    let (artists, exclude) = watch(|watch| {
        let recent = &watch.history[watch.history.len().saturating_sub(SEED_TRACKS)..];
        let mut artists: Vec<String> = Vec::new();
        for artist in std::iter::once(seed)
            .chain(recent)
            .flat_map(|track| &track.artists)
        {
            if !artists.contains(&artist.name) {
                artists.push(artist.name.clone());
            }
        }
        let played = watch.history.iter().chain([seed]);
        (artists, played.map(|track| track.id.clone()).collect())
    });
    let seed = Seed {
        artists,
        genres: Vec::new(),
        exclude,
    };
    let building = related::tracks(seed, RADIO_SIZE).boxed().shared();
    host::spawn(building.clone());
    building
}

/// Builds the continuation while the last song still plays, so the gap is short.
fn prepare(seed: &Track) {
    let known = watch(|watch| {
        watch
            .prepared
            .as_ref()
            .is_some_and(|prepared| prepared.0 == seed.id)
    });
    if !known {
        let building = build_radio(seed);
        watch(|watch| watch.prepared = Some((seed.id.clone(), building)));
    }
}

/// Spotify stopped because the context ran out, not because someone paused.
fn ran_out(prev: &Sample, next: Option<&Sample>, now: i64) -> bool {
    if !prev.playing || prev.upcoming != Some(0) || next.is_some_and(|next| next.playing) {
        return false;
    }
    let elapsed = next.map_or(now, |next| next.sampled_at) - prev.sampled_at;
    let reached = prev.position_ms + elapsed.max(0) as u64 + END_SLACK_MS >= prev.duration_ms;
    // At the end of a context Spotify either parks on the last track or jumps
    // back to the first one, paused.
    reached
        || next.is_some_and(|next| {
            next.track.id != prev.track.id || next.position_ms + END_SLACK_MS >= next.duration_ms
        })
}

/// Starts the radio after `seed` finished, whoever was playing it. False when
/// no radio could be built.
pub async fn continue_with_radio(seed: &Track) -> bool {
    remember(seed);
    start_radio(seed).await
}

async fn start_radio(seed: &Track) -> bool {
    let started = now_ms();
    let prepared = watch(|watch| {
        if watch.starting {
            return None;
        }
        watch.starting = true;
        watch.retry = None;
        Some(
            watch
                .prepared
                .take()
                .filter(|prepared| prepared.0 == seed.id),
        )
    });
    let Some(prepared) = prepared else {
        return false;
    };
    let building = prepared.map_or_else(|| build_radio(seed), |prepared| prepared.1);
    let result = async {
        let tracks = building.await;
        if tracks.is_empty() {
            return Err("no radio tracks found".to_string());
        }
        if !web_playback::is_ready() {
            keep_alive::ensure_active_device().await;
        }
        let uris: Vec<String> = tracks
            .iter()
            .map(|track| format!("spotify:track:{}", track.id))
            .collect();
        client::play_uris(&uris, 0).await?;
        RADIO.set(tracks.into_iter().map(|track| track.id).collect());
        Ok(uris.len())
    }
    .await;
    watch(|watch| {
        watch.starting = false;
        // The next sample is the radio's first; comparing it with the stopped
        // track would read as another run-out.
        watch.last = None;
        if result.is_err() {
            watch.retry = Some((seed.clone(), now_ms() + RETRY_MS));
        }
    });
    match &result {
        Ok(count) => write_log(
            "autoplay",
            &format!(
                "radio after \"{}\" ({count} tracks) in {} ms",
                seed.name,
                now_ms() - started
            ),
        ),
        Err(error) => write_log("autoplay", &format!("radio failed, retrying: {error}")),
    }
    result.is_ok()
}

async fn tick() {
    // The AI DJ steers playback itself; a radio on top would fight it.
    if session::owns_playback() || ai::queue::is_active() {
        watch(|watch| {
            watch.last = None;
            watch.prepared = None;
            watch.retry = None;
        });
        return;
    }
    if !spotify::is_authenticated().await {
        return;
    }
    // A failed read says nothing about playback; wait for the next one.
    let Ok(sample) = read_sample(false).await else {
        return;
    };
    if let Some(sample) = &sample {
        remember(&sample.track);
        if sample.playing && sample.upcoming == Some(0) {
            prepare(&sample.track);
        }
    }
    let seed = watch(|watch| {
        let prev = std::mem::replace(&mut watch.last, sample.clone());
        let playing = sample.as_ref().is_some_and(|sample| sample.playing);
        if playing {
            // Whatever failed earlier no longer matters.
            watch.retry = None;
        }
        if watch.starting {
            return None;
        }
        if let Some(prev) = prev.filter(|prev| ran_out(prev, sample.as_ref(), now_ms())) {
            return Some(prev.track);
        }
        watch
            .retry
            .clone()
            .filter(|(_, at)| !playing && now_ms() >= *at)
            .map(|(seed, _)| seed)
    });
    if let Some(seed) = seed {
        host::spawn(async move { start_radio(&seed).await });
    }
}

pub fn start() {
    let mut changes = web_playback::subscribe();
    host::spawn(async move {
        loop {
            let _ = tokio::time::timeout(POLL, changes.changed()).await;
            tick().await;
        }
    });
}

/// Next, the way Spotify does it: a normal skip inside a playlist or radio, and
/// straight into the radio on the last song instead of stopping.
pub async fn skip_to_next() {
    if !ai::queue::is_active()
        && let Ok(Some(sample)) = read_sample(true).await
        && sample.upcoming == Some(0)
        && start_radio(&sample.track).await
    {
        return;
    }
    spotify::next_track().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, playing: bool, position_ms: u64, at: i64) -> Sample {
        Sample {
            track: Track {
                id: id.into(),
                ..Default::default()
            },
            playing,
            position_ms,
            duration_ms: 200_000,
            sampled_at: at,
            upcoming: Some(0),
        }
    }

    #[test]
    fn a_pause_is_not_the_end() {
        let prev = sample("a", true, 10_000, 0);
        assert!(!ran_out(
            &prev,
            Some(&sample("a", false, 12_000, 2000)),
            2000
        ));
        assert!(!ran_out(&prev, None, 2000));
    }

    #[test]
    fn stopping_at_the_end_or_jumping_back_is() {
        let prev = sample("b", true, 10_000, 0);
        assert!(ran_out(
            &prev,
            Some(&sample("b", false, 0, 189_000)),
            189_000
        ));
        assert!(ran_out(&prev, Some(&sample("a", false, 0, 3000)), 3000));
        assert!(ran_out(&prev, None, 190_000));
        let more = Sample {
            upcoming: Some(3),
            ..prev
        };
        assert!(!ran_out(&more, None, 190_000));
    }
}
