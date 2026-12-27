//! The song's music video, muted, following the song's position, play and
//! pause. The page in [`crate::webhost`] only carries YouTube's player; what it
//! does is decided here. Loading, ads and end screens are never shown.

use crate::backend::debug::write_log;
use crate::backend::music_video::{VideoCandidate, search_music_videos};
use crate::cache;
use crate::host::{self, AppHandle};
use crate::model::{Track, now_ms};
use crate::webhost::{self, VideoPlacement};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

// Finding it ----------------------------------------------------------------

const CACHE: &str = "music-videos";
const CACHE_LIMIT: usize = 400;
const FOUND_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// A track without a video may get one; ask again the next day.
const EMPTY_TTL_MS: i64 = 24 * 60 * 60 * 1000;
/// Fallbacks for when a video refuses to be embedded.
const MAX_CHOICES: usize = 5;
/// Below this a result is more likely a lyric video or a fan upload.
const MIN_SCORE: f64 = 5.0;

/// Only counted against a result when the track itself is not one.
const UNWANTED: [&str; 33] = [
    "lyric",
    "lyrics",
    "audio",
    "visualizer",
    "visualiser",
    "live",
    "cover",
    "karaoke",
    "reaction",
    "remix",
    "sped up",
    "slowed",
    "reverb",
    "8d",
    "nightcore",
    "instrumental",
    "hour",
    "loop",
    "fan made",
    "fanmade",
    "tutorial",
    "lesson",
    "piano",
    "guitar",
    "drum",
    "teaser",
    "trailer",
    "behind the scenes",
    "making of",
    "shorts",
    "amv",
    "tiktok",
    // Portrait cuts made for phones; cropped to 16:9 only their middle is left.
    "vertical",
];

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("the pattern is valid")
}

fn normalize(text: &str) -> String {
    static MARKS: LazyLock<Regex> = LazyLock::new(|| pattern(r"\p{M}"));
    static OTHER: LazyLock<Regex> = LazyLock::new(|| pattern(r"[^\p{L}\p{N}]+"));
    use unicode_normalization::UnicodeNormalization;
    let plain: String = text.nfd().collect();
    let plain = MARKS
        .replace_all(&plain, "")
        .to_lowercase()
        .replace('&', " and ");
    OTHER.replace_all(&plain, " ").trim().into()
}

/// "Song - Remastered 2011" or "Song (feat. X)" becomes "song".
fn base_name(name: &str) -> String {
    static ASIDE: LazyLock<Regex> = LazyLock::new(|| pattern(r"[(\[][^)\]]*[)\]]"));
    normalize(&ASIDE.replace_all(name.split(" - ").next().unwrap_or(name), " "))
}

fn has_word(text: &str, word: &str) -> bool {
    format!(" {text} ").contains(&format!(" {word} "))
}

fn score(candidate: &VideoCandidate, index: usize, track: &Track) -> f64 {
    // One word may sit in between: "Official 4K Video".
    static OFFICIAL: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"\b(official( \w+)? (music )?video|music video|official mv|videoclip|video clip)\b",
        )
    });
    static CHANNEL_WORDS: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"\b(vevo|official|music|tv)\b"));
    let title = normalize(&candidate.title);
    let channel = normalize(&candidate.channel);
    let track_words = normalize(&track.name);
    let base = base_name(&track.name);
    let artists: Vec<String> = track
        .artists
        .iter()
        .map(|artist| normalize(&artist.name))
        .filter(|name| !name.is_empty())
        .collect();
    // "Artist - Topic" channels carry the audio over a still of the cover.
    if channel.ends_with(" topic") {
        return f64::NEG_INFINITY;
    }
    let mut points = if !base.is_empty() && title.contains(&base) {
        4.0
    } else {
        -6.0
    };
    let squash = |text: &str| text.split_whitespace().collect::<String>();
    let channel_key = squash(&CHANNEL_WORDS.replace_all(&channel, ""));
    let artist_channel = artists
        .iter()
        .any(|artist| channel_key.starts_with(&squash(artist)));
    let artist_in_title = artists.iter().any(|artist| title.contains(artist.as_str()));
    points += if artist_channel { 4.0 } else { 0.0 } + if artist_in_title { 2.0 } else { 0.0 };
    if !artist_channel && !artist_in_title {
        points -= 4.0;
    }
    if candidate.verified_artist {
        points += 3.0;
    } else if candidate.verified {
        points += 1.0;
    }
    if channel.ends_with("vevo") {
        points += 3.0;
    }
    points += if OFFICIAL.is_match(&title) {
        5.0
    } else if has_word(&title, "video") {
        2.0
    } else {
        -2.0
    };
    points -= 8.0
        * UNWANTED
            .iter()
            .filter(|word| has_word(&title, word) && !has_word(&track_words, word))
            .count() as f64;
    if let Some(length) = candidate.duration_s.map(f64::from) {
        if length < 60.0 {
            points -= 10.0;
        }
        if track.duration_ms > 0 {
            let off = (length - track.duration_ms as f64 / 1000.0).abs();
            points += match off {
                off if off <= 20.0 => 2.0,
                off if off > 300.0 => -8.0,
                off if off > 90.0 => -3.0,
                _ => 0.0,
            };
        }
    }
    // YouTube's own order is a signal too, just a weak one.
    points + 12usize.saturating_sub(index) as f64 * 0.15
}

/// Best first; results that are no music video are dropped.
fn rank(candidates: Vec<VideoCandidate>, track: &Track) -> Vec<VideoCandidate> {
    let mut scored: Vec<(f64, VideoCandidate)> = candidates
        .into_iter()
        .enumerate()
        .map(|(index, candidate)| (score(&candidate, index, track), candidate))
        .filter(|(points, _)| *points >= MIN_SCORE)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut seen = HashSet::new();
    scored
        .into_iter()
        .map(|(_, candidate)| candidate)
        .filter(|candidate| seen.insert(candidate.video_id.clone()))
        .take(MAX_CHOICES)
        .collect()
}

#[derive(Clone, Serialize, Deserialize)]
struct Cached {
    at: i64,
    videos: Vec<VideoCandidate>,
}

async fn find(track: &Track) -> Result<Vec<VideoCandidate>, String> {
    static KNOWN: LazyLock<std::sync::Mutex<HashMap<String, Cached>>> =
        LazyLock::new(|| std::sync::Mutex::new(cache::load(CACHE)));
    let known = || {
        KNOWN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    };
    if let Some(entry) = known().get(&track.id) {
        let ttl = if entry.videos.is_empty() {
            EMPTY_TTL_MS
        } else {
            FOUND_TTL_MS
        };
        if now_ms() - entry.at < ttl {
            return Ok(entry.videos.clone());
        }
    }
    let artist = track.artists.first().map_or("", |artist| &artist.name);
    let query = format!("{artist} {} official music video", track.name);
    let started = Instant::now();
    let videos = rank(
        search_music_videos(AppHandle, query.trim().into()).await?,
        track,
    );
    write_log(
        "video",
        &format!(
            "search for \"{}\": {} usable in {} ms",
            track.name,
            videos.len(),
            started.elapsed().as_millis()
        ),
    );
    let mut known = known();
    known.insert(
        track.id.clone(),
        Cached {
            at: now_ms(),
            videos: videos.clone(),
        },
    );
    if known.len() > CACHE_LIMIT {
        let mut ages: Vec<i64> = known.values().map(|entry| entry.at).collect();
        ages.sort_unstable();
        let oldest = ages[ages.len() - CACHE_LIMIT];
        known.retain(|_, entry| entry.at >= oldest);
    }
    cache::save(CACHE, &*known);
    Ok(videos)
}

// Playing it ----------------------------------------------------------------

/// Further apart than this, the video is moved to where the song is.
const DRIFT_S: f64 = 2.5;
/// Every move is a fresh buffer; never more often than this.
const SEEK_RETRY: Duration = Duration::from_secs(4);
/// Hides YouTube's title bar and play animation on the first start.
const REVEAL_AFTER_START: Duration = Duration::from_millis(3500);
/// A stall only adds a spinner, gone as soon as frames move again.
const REVEAL_AFTER_STALL: Duration = Duration::from_millis(800);
/// An ad runs under the same player; its length gives it away.
const AD_TOLERANCE_S: f64 = 3.0;
/// Hidden this early so YouTube's end screen never shows.
const END_GUARD_S: f64 = 1.5;
/// Removed, private, or not allowed to be embedded: try the next result.
const UNPLAYABLE: [i64; 6] = [2, 5, 100, 101, 150, 153];
/// How long a song has to stay current before YouTube hears about it.
const SETTLE: Duration = Duration::from_millis(800);
const PLAY_RETRY: Duration = Duration::from_millis(1500);
/// More player events than this within the window: it is going in circles.
const CHURN_LIMIT: usize = 40;
const CHURN_WINDOW: Duration = Duration::from_secs(10);
const SYNC_EVERY: Duration = Duration::from_millis(500);

const ENDED: i64 = 0;
const PLAYING: i64 = 1;
const PAUSED: i64 = 2;
const BUFFERING: i64 = 3;

/// Where the video goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stage {
    pub placement: VideoPlacement,
    /// A large, dimmed backdrop makes do with a lighter stream.
    pub low: bool,
    /// The window can be seen, so decoding is worth it.
    pub seen: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Song {
    track: Track,
    progress_ms: u64,
    playing: bool,
}

enum Input {
    Stage(Option<Stage>),
    Song(Option<Song>),
    Page(Value),
    Found(String, Vec<VideoCandidate>),
}

// Whether there is a frame worth showing; until then the cover stays.
store!(pub VISIBLE: bool);

static INPUT: OnceLock<mpsc::UnboundedSender<Input>> = OnceLock::new();

fn tell(input: Input) {
    if let Some(sender) = INPUT.get() {
        let _ = sender.send(input);
    }
}

/// `None` takes the video down and frees YouTube's player.
pub fn set_stage(stage: Option<Stage>) {
    tell(Input::Stage(stage));
}

/// `progress_ms` is where the song is right now, not when last reported.
pub fn set_song(track: Option<&Track>, progress_ms: u64, playing: bool) {
    tell(Input::Song(track.map(|track| Song {
        track: track.clone(),
        progress_ms,
        playing,
    })));
}

pub fn start() {
    let (sender, mut inputs) = mpsc::unbounded_channel();
    if INPUT.set(sender).is_err() {
        return;
    }
    host::listen("web-video", |message| tell(Input::Page(message)));
    host::spawn(async move {
        let mut player = Player::default();
        loop {
            match tokio::time::timeout(SYNC_EVERY, inputs.recv()).await {
                Ok(Some(input)) => player.take(input),
                Ok(None) => return,
                Err(_) => {}
            }
            player.tick();
        }
    });
}

#[derive(Default)]
struct Player {
    stage: Option<Stage>,
    ready: bool,
    song: Option<(Song, Instant)>,
    /// A song that has yet to settle before its video is looked for.
    settling: Option<Instant>,
    candidates: Vec<VideoCandidate>,
    choice: usize,
    asked_at: Option<Instant>,
    shown: bool,
    has_shown: bool,
    /// When the video last started moving; `None` while it is not.
    moving_since: Option<Instant>,
    after_stall: bool,
    last_play: Option<Instant>,
    last_seek: Option<Instant>,
    churn: VecDeque<Instant>,
}

/// What a report of the player asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Report {
    state: i64,
    duration: f64,
    time: f64,
}

fn older(than: Duration, at: Option<Instant>) -> bool {
    at.is_none_or(|at| at.elapsed() > than)
}

fn command(script: impl Into<String>) {
    webhost::video_script(format!("orion.{}", script.into()));
}

impl Player {
    fn take(&mut self, input: Input) {
        match input {
            Input::Stage(stage) => self.place(stage),
            Input::Song(song) => self.follow(song),
            Input::Found(track, videos) => {
                if self
                    .song
                    .as_ref()
                    .is_some_and(|(song, _)| song.track.id == track)
                {
                    self.candidates = videos;
                    self.choice = 0;
                    self.load();
                }
            }
            Input::Page(message) => self.hear(&message),
        }
    }

    fn place(&mut self, stage: Option<Stage>) {
        let before = std::mem::replace(&mut self.stage, stage);
        if before == stage {
            return;
        }
        webhost::place_video(stage.map(|stage| stage.placement));
        match (before, stage) {
            (None, Some(_)) => webhost::open_video(),
            (Some(_), None) => {
                webhost::close_video();
                self.ready = false;
                self.reset();
            }
            _ => {}
        }
        if self.ready
            && let Some(stage) = stage
            && before.is_none_or(|before| before.low != stage.low)
        {
            command(format!("low({})", stage.low));
        }
    }

    fn follow(&mut self, song: Option<Song>) {
        let id = |song: &Song| song.track.id.clone();
        let changed = self.song.as_ref().map(|(song, _)| id(song)) != song.as_ref().map(id);
        let resumed = song.as_ref().is_some_and(|song| song.playing)
            && self
                .song
                .as_ref()
                .is_some_and(|(before, _)| !before.playing);
        let toggled = self.song.as_ref().map(|(before, _)| before.playing)
            != song.as_ref().map(|song| song.playing);
        self.song = song.map(|song| (song, Instant::now()));
        if changed {
            self.candidates.clear();
            self.choice = 0;
            self.settling = self.song.is_some().then(Instant::now);
            self.load();
        } else if toggled {
            // A user's resume must not wait for the automatic retry throttle.
            if resumed {
                self.last_play = None;
            }
            command("report()");
        }
    }

    fn hear(&mut self, message: &Value) {
        match message["type"].as_str().unwrap_or_default() {
            "ready" => {
                self.ready = self.stage.is_some();
                if let Some(stage) = self.stage {
                    command(format!("low({})", stage.low));
                    self.load();
                }
            }
            "status" => {
                let report = Report {
                    state: message["state"].as_i64().unwrap_or(-1),
                    duration: message["duration"].as_f64().unwrap_or(0.0),
                    time: message["time"].as_f64().unwrap_or(0.0),
                };
                if message["changed"] == true {
                    if self.too_busy() {
                        return;
                    }
                    if report.state == BUFFERING && self.shown {
                        self.after_stall = true;
                    }
                }
                self.sync(report);
            }
            "error" => {
                self.reset();
                if message["code"]
                    .as_i64()
                    .is_some_and(|code| UNPLAYABLE.contains(&code))
                {
                    self.choice += 1;
                    self.load();
                }
            }
            "unavailable" => write_log("video", "YouTube's player could not be loaded"),
            _ => {}
        }
    }

    fn tick(&mut self) {
        if self.stage.is_none() {
            return;
        }
        if self.settling.is_some_and(|since| since.elapsed() >= SETTLE) {
            self.settling = None;
            if let Some((song, _)) = &self.song {
                let track = song.track.clone();
                host::spawn(async move {
                    let videos = find(&track).await.unwrap_or_else(|error| {
                        log::warn!("no music video: {error}");
                        Vec::new()
                    });
                    tell(Input::Found(track.id, videos));
                });
            }
        }
        if self.ready && self.candidate().is_some() && older(SYNC_EVERY, self.asked_at) {
            self.asked_at = Some(Instant::now());
            command("report()");
        }
    }

    fn candidate(&self) -> Option<&VideoCandidate> {
        self.candidates.get(self.choice)
    }

    fn song_seconds(&self) -> f64 {
        let Some((song, at)) = &self.song else {
            return 0.0;
        };
        let drift = if song.playing {
            at.elapsed().as_millis() as u64
        } else {
            0
        };
        let position = song.progress_ms + drift;
        let end = if song.track.duration_ms > 0 {
            song.track.duration_ms
        } else {
            u64::MAX
        };
        position.min(end) as f64 / 1000.0
    }

    fn is_playing(&self) -> bool {
        self.song.as_ref().is_some_and(|(song, _)| song.playing)
    }

    fn show(&mut self, shown: bool) {
        self.shown = shown;
        self.has_shown |= shown;
        if !shown {
            self.moving_since = None;
        }
        if *VISIBLE.read() != shown {
            VISIBLE.set(shown);
        }
    }

    fn reset(&mut self) {
        self.show(false);
        self.has_shown = false;
        self.after_stall = false;
    }

    fn load(&mut self) {
        self.reset();
        if !self.ready {
            return;
        }
        let Some(id) = self.candidate().map(|candidate| candidate.video_id.clone()) else {
            command("stop()");
            return;
        };
        // Starts where the song is, so a video switched on midway lines up.
        self.last_seek = Some(Instant::now());
        let play = self.is_playing() && self.stage.is_some_and(|stage| stage.seen);
        command(format!(
            "load({}, {}, {play})",
            Value::from(id),
            self.song_seconds()
        ));
    }

    fn too_busy(&mut self) -> bool {
        self.churn.push_back(Instant::now());
        while self
            .churn
            .front()
            .is_some_and(|at| at.elapsed() > CHURN_WINDOW)
        {
            self.churn.pop_front();
        }
        if self.churn.len() <= CHURN_LIMIT {
            return false;
        }
        self.churn.clear();
        write_log(
            "video",
            "the player kept changing state; skipping that video",
        );
        self.choice += 1;
        self.load();
        true
    }

    fn sync(&mut self, report: Report) {
        let Some(length) = self.candidate().map(|candidate| candidate.duration_s) else {
            return;
        };
        let Report {
            state,
            duration,
            time,
        } = report;
        let running = state == PLAYING || state == BUFFERING;
        let target = self.song_seconds();
        // An unseen window stops decoding without losing the loaded video, and
        // a song that outlasts its video holds on the cover.
        let unseen = !self.stage.is_some_and(|stage| stage.seen);
        if unseen || (duration > 0.0 && target >= duration - END_GUARD_S) {
            self.show(false);
            self.after_stall &= !unseen;
            if running {
                command("pause()");
            }
            return;
        }
        let ad = length.is_some_and(|length| (duration - f64::from(length)).abs() > AD_TOLERANCE_S);
        if !self.is_playing() {
            // A frame already shown stays; a hidden one is not revealed.
            self.moving_since = None;
            if state == BUFFERING || state == ENDED || ad {
                self.show(false);
            }
            if running {
                command("pause()");
            }
            return;
        }
        if state == BUFFERING {
            self.show(false);
            return;
        }
        if state != PLAYING {
            if state != PAUSED || ad {
                self.show(false);
            }
            self.after_stall = self.has_shown;
            if older(PLAY_RETRY, self.last_play) {
                self.last_play = Some(Instant::now());
                if state == ENDED {
                    command(format!("seek({target})"));
                }
                command("play()");
            }
            return;
        }
        if ad {
            self.show(false);
            return;
        }
        if (time - target).abs() > DRIFT_S && older(SEEK_RETRY, self.last_seek) {
            self.last_seek = Some(Instant::now());
            command(format!("seek({target})"));
            return;
        }
        if time >= duration - END_GUARD_S {
            self.show(false);
            return;
        }
        let since = *self.moving_since.get_or_insert_with(Instant::now);
        let wait = if self.after_stall {
            REVEAL_AFTER_STALL
        } else {
            REVEAL_AFTER_START
        };
        if !self.shown && since.elapsed() >= wait {
            self.show(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Artist;

    fn track() -> Track {
        Track {
            name: "Señorita - Remastered".into(),
            duration_ms: 200_000,
            artists: vec![Artist {
                name: "Foo & Bar".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn video(id: &str, title: &str, channel: &str) -> VideoCandidate {
        VideoCandidate {
            video_id: id.into(),
            title: title.into(),
            channel: channel.into(),
            duration_s: Some(205),
            verified_artist: false,
            verified: false,
        }
    }

    #[test]
    fn the_official_video_beats_lyrics_topics_and_strangers() {
        let ranked = rank(
            vec![
                video("lyrics", "Foo & Bar - Señorita (Lyrics)", "Lyric Land"),
                video("topic", "Señorita", "Foo & Bar - Topic"),
                video(
                    "official",
                    "Foo & Bar - Senorita (Official 4K Video)",
                    "FooAndBarVEVO",
                ),
                video("other", "Something else", "Nobody"),
            ],
            &track(),
        );
        let ids: Vec<_> = ranked.iter().map(|video| video.video_id.as_str()).collect();
        assert_eq!(ids, ["official"]);
    }

    #[test]
    fn a_word_from_the_songs_own_name_is_no_reason_to_drop_it() {
        let mut live = track();
        live.name = "Live Forever".into();
        let title = "Foo & Bar - Live Forever (Official Video)";
        assert_eq!(rank(vec![video("a", title, "Foo & Bar")], &live).len(), 1);
    }
}
