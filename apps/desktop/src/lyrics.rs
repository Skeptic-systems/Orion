//! Lyrics from LRCLIB, a free community database without keys. Only title,
//! artist, album and duration leave the app.

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub at_ms: u64,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lyrics {
    /// Present when LRCLIB has a timed transcript.
    pub lines: Option<Vec<Line>>,
    pub plain: Option<String>,
    pub instrumental: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    plain_lyrics: Option<String>,
    synced_lyrics: Option<String>,
}

const ENDPOINT: &str = "https://lrclib.net/api";
const DURATION_TOLERANCE_S: f64 = 8.0;
/// `/get` falls back to external sources on a miss, which can hang.
const TIMEOUT: Duration = Duration::from_secs(15);
/// Waits between attempts when LRCLIB fails rather than answers.
const RETRY_DELAYS_MS: [u64; 3] = [1500, 4000, 8000];
const MAX_RETRY_AFTER_MS: u64 = 15_000;

/// `Ok(None)` is a definite "none"; an error means the service failed, which
/// is never remembered.
pub type Found = Result<Option<Arc<Lyrics>>, String>;
type Lookup = Shared<BoxFuture<'static, Found>>;

static KNOWN: LazyLock<Mutex<HashMap<String, Lookup>>> = LazyLock::new(Default::default);
static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .unwrap_or_default()
});

struct Failure {
    message: String,
    retry_after_ms: Option<u64>,
}

fn present(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

fn parse_synced(lrc: &str) -> Vec<Line> {
    static STAMP: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\[(\d+):(\d+)(?:[.:](\d+))?\]").expect("the pattern is valid")
    });
    static TAG: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\[[^\]]*\]").expect("the pattern is valid"));
    let mut lines = Vec::new();
    for raw in lrc.lines() {
        let text = TAG.replace_all(raw, "").trim().to_string();
        // A line can carry several timestamps: "[00:12.00][01:04.00] chorus".
        for stamp in STAMP.captures_iter(raw) {
            let number = |at: usize| stamp[at].parse::<f64>().unwrap_or(0.0);
            let fraction = stamp.get(3).map_or(0.0, |digits| {
                format!("0.{}", digits.as_str())
                    .parse::<f64>()
                    .unwrap_or(0.0)
            });
            let at_ms = ((number(1) * 60.0 + number(2) + fraction) * 1000.0).round() as u64;
            lines.push(Line {
                at_ms,
                text: text.clone(),
            });
        }
    }
    lines.sort_by_key(|line| line.at_ms);
    lines
}

fn to_lyrics(record: Record) -> Option<Lyrics> {
    if record.instrumental {
        return Some(Lyrics {
            instrumental: true,
            ..Default::default()
        });
    }
    let (synced, plain) = (present(record.synced_lyrics), present(record.plain_lyrics));
    if synced.is_none() && plain.is_none() {
        return None;
    }
    Some(Lyrics {
        lines: synced.as_deref().map(parse_synced),
        plain,
        instrumental: false,
    })
}

/// `None` for LRCLIB's 404 "no such track".
async fn get<T: DeserializeOwned>(
    path: &str,
    query: &[(&str, &str)],
) -> Result<Option<T>, Failure> {
    let failed = |error: reqwest::Error| Failure {
        message: error.without_url().to_string(),
        retry_after_ms: None,
    };
    let response = HTTP
        .get(format!("{ENDPOINT}/{path}"))
        .query(query)
        .send()
        .await
        .map_err(failed)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        let seconds = response
            .headers()
            .get("retry-after")
            .and_then(|after| after.to_str().ok());
        return Err(Failure {
            message: format!("LRCLIB answered {}", response.status()),
            retry_after_ms: seconds
                .and_then(|s| s.parse::<u64>().ok())
                .map(|s| s * 1000),
        });
    }
    response.json().await.map(Some).map_err(failed)
}

/// The candidate whose runtime is closest to the song actually playing.
fn best_match(records: Vec<Record>, duration_ms: u64) -> Option<Record> {
    let has = |text: &Option<String>| text.as_ref().is_some_and(|text| !text.is_empty());
    let mut usable = records
        .into_iter()
        .filter(|record| has(&record.synced_lyrics) || has(&record.plain_lyrics));
    if duration_ms == 0 {
        return usable.next();
    }
    let distance =
        |record: &Record| (record.duration.unwrap_or(0.0) - duration_ms as f64 / 1000.0).abs();
    let close: Vec<Record> = usable
        .filter(|record| distance(record) <= DURATION_TOLERANCE_S)
        .collect();
    let nearest = close.iter().map(distance).fold(f64::INFINITY, f64::min);
    // Timed lyrics win over plain ones at a comparable distance.
    close
        .into_iter()
        .filter(|record| distance(record) < nearest + 1.0)
        .min_by(|a, b| {
            has(&b.synced_lyrics)
                .cmp(&has(&a.synced_lyrics))
                .then(distance(a).total_cmp(&distance(b)))
        })
}

async fn look_up(
    name: &str,
    artist: &str,
    album: &str,
    duration_ms: u64,
) -> Result<Option<Lyrics>, Failure> {
    let duration = ((duration_ms as f64 / 1000.0).round() as u64).to_string();
    let exact = [
        ("artist_name", artist),
        ("track_name", name),
        ("album_name", album),
        ("duration", &duration),
    ];
    if let Some(record) = get::<Record>("get", &exact).await? {
        return Ok(to_lyrics(record));
    }
    // The exact endpoint wants all four fields to line up, which they rarely
    // do once a remix or a re-release is involved.
    let query = format!("{artist} {name}");
    let found = get::<Vec<Record>>("search", &[("q", &query)])
        .await?
        .unwrap_or_default();
    Ok(best_match(found, duration_ms).and_then(to_lyrics))
}

/// Retries a few times when LRCLIB fails, then gives the error back so that the
/// caller can try later instead of claiming a song has no lyrics.
pub async fn fetch(name: String, artist: String, album: String, duration_ms: u64) -> Found {
    let key = format!("{artist}|{name}|{duration_ms}");
    let lookup = {
        let mut known = KNOWN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        known
            .entry(key.clone())
            .or_insert_with(|| {
                async move {
                    let mut delays = RETRY_DELAYS_MS.into_iter();
                    loop {
                        match look_up(&name, &artist, &album, duration_ms).await {
                            Ok(found) => return Ok(found.map(Arc::new)),
                            Err(failure) => {
                                let Some(delay) = delays.next() else {
                                    return Err(failure.message);
                                };
                                let wait = failure
                                    .retry_after_ms
                                    .unwrap_or(delay)
                                    .min(MAX_RETRY_AFTER_MS);
                                tokio::time::sleep(Duration::from_millis(wait)).await;
                            }
                        }
                    }
                }
                .boxed()
                .shared()
            })
            .clone()
    };
    let found = lookup.await;
    if found.is_err() {
        KNOWN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&key);
    }
    found
}

/// The line to highlight at `progress_ms`.
pub fn active_line(lines: &[Line], progress_ms: u64) -> Option<usize> {
    lines
        .partition_point(|line| line.at_ms <= progress_ms)
        .checked_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_lines_are_sorted_into_place() {
        let lines = parse_synced("[ar:X]\n[00:12.50][01:04] chorus\n[00:20.1]verse\nno stamp");
        let seen: Vec<_> = lines
            .iter()
            .map(|line| (line.at_ms, line.text.as_str()))
            .collect();
        assert_eq!(
            seen,
            [(12_500, "chorus"), (20_100, "verse"), (64_000, "chorus")]
        );
        assert_eq!(active_line(&lines, 0), None);
        assert_eq!(active_line(&lines, 20_100), Some(1));
        assert_eq!(active_line(&lines, 999_999), Some(2));
    }

    #[test]
    fn timed_lyrics_win_at_a_similar_length_only() {
        let record = |duration: f64, synced: bool| Record {
            duration: Some(duration),
            instrumental: false,
            plain_lyrics: Some("x".into()),
            synced_lyrics: synced.then(|| "[00:01]x".into()),
        };
        let pick = |records| best_match(records, 200_000).and_then(|record| record.duration);
        assert_eq!(
            pick(vec![record(200.0, false), record(200.5, true)]),
            Some(200.5)
        );
        assert_eq!(
            pick(vec![record(200.0, false), record(205.0, true)]),
            Some(200.0)
        );
        assert_eq!(pick(vec![record(250.0, true)]), None);
    }
}
