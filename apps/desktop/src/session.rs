//! What plays, whoever plays it. Commands run one after the other; one that
//! replaces the song also ends the wait for a song still loading.

use crate::autoplay::{self, END_SLACK_MS};
use crate::backend::{jellyfin, youtube_audio};
use crate::host::AppHandle;
use crate::library::{self, Entry, SharedPlaylist};
use crate::model::{Playback, Provider, Track, now_ms};
use crate::spotify::{self, client, web_playback};
use crate::{ai, audio, host, settings};
use rand::seq::IndexedRandom;
use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};

#[derive(Clone, Debug)]
pub enum Command {
    Track {
        track: Track,
        position_ms: u64,
    },
    Playlist {
        playlist: SharedPlaylist,
        entry_id: String,
        shuffle: bool,
    },
    Playing(bool),
    Seek(u64),
    Shuffle(bool),
    Next,
    Previous,
    Stop,
    /// Resolve the song's stream again; a cached address can expire midway.
    Retry,
}

#[derive(Clone, Debug, Default)]
pub struct Session {
    /// Orion decides what plays next, rather than Spotify.
    pub local: bool,
    pub playback: Option<Playback>,
    pub playlist: Option<SharedPlaylist>,
    pub entry_id: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub shuffle: bool,
}

store!(pub SESSION: Session);

pub fn owns_playback() -> bool {
    SESSION.read().local
}

/// The last reading of the Spotify song, to tell its end from a pause.
#[derive(Clone, Copy, Debug)]
struct Progress {
    position_ms: u64,
    duration_ms: u64,
    playing: bool,
    sampled_at: i64,
}

#[derive(Default)]
struct Inner {
    /// The registered stream to hand back afterwards. Jellyfin plays from its
    /// own server with nothing registered.
    stream_id: Option<String>,
    playing_locally: bool,
    history: Vec<String>,
    heard: HashSet<String>,
    /// The shuffle pick for "next", chosen early so its audio can load ahead.
    planned: Option<String>,
    ended: bool,
    retried: bool,
    spotify: Option<Progress>,
}

static INNER: LazyLock<Mutex<Inner>> = LazyLock::new(Default::default);
static GENERATION: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);

type Job = (Command, oneshot::Sender<Result<(), String>>);
static QUEUE: OnceLock<mpsc::UnboundedSender<Job>> = OnceLock::new();

const PROGRESS_EVERY: Duration = Duration::from_millis(1000);
/// Without the SDK Spotify says nothing when a song ends; it is asked this often.
const REMOTE_POLL: Duration = Duration::from_millis(2500);

fn inner<R>(work: impl FnOnce(&mut Inner) -> R) -> R {
    work(
        &mut INNER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    )
}

fn generation() -> u64 {
    *GENERATION.borrow()
}

fn self_played(session: &Session) -> bool {
    session
        .playback
        .as_ref()
        .and_then(|playback| playback.track.as_ref())
        .is_some_and(|track| track.provider.is_self_played())
}

fn enqueue(command: Command) -> oneshot::Receiver<Result<(), String>> {
    let supersedes = match command {
        Command::Playing(playing) => !playing && SESSION.read().loading,
        Command::Seek(_) | Command::Shuffle(_) | Command::Retry => false,
        _ => true,
    };
    if supersedes {
        GENERATION.send_modify(|generation| *generation += 1);
    }
    let (sender, answer) = oneshot::channel();
    if let Some(queue) = QUEUE.get() {
        let _ = queue.send((command, sender));
    }
    answer
}

/// Runs a command and waits for it.
pub async fn run(command: Command) -> Result<(), String> {
    enqueue(command)
        .await
        .unwrap_or_else(|_| Err("The player is not ready yet".into()))
}

/// Runs a command; a failure shows up as the session's error.
pub fn send(command: Command) {
    drop(enqueue(command));
}

/// Applied at once: a volume drag must not queue behind a song still loading.
pub fn set_volume(percent: f32) {
    audio::set_volume(web_playback::output_volume(percent));
    if !self_played(&SESSION.read()) {
        host::spawn(spotify::set_volume(percent));
    }
}

pub fn start() {
    let (sender, mut jobs) = mpsc::unbounded_channel::<Job>();
    if QUEUE.set(sender).is_err() {
        return;
    }
    host::spawn(async move {
        while let Some((command, answer)) = jobs.recv().await {
            let result = execute(command).await;
            if let Err(error) = &result {
                SESSION.update(|session| {
                    session.loading = false;
                    session.error = Some(error.clone());
                });
            }
            let _ = answer.send(result);
        }
    });
    audio::set_volume(web_playback::output_volume(
        settings::read().spotify_volume.unwrap_or(50).into(),
    ));
    host::spawn(follow_player());
    host::spawn(async {
        loop {
            tokio::time::sleep(PROGRESS_EVERY).await;
            sync_audio();
        }
    });
    host::spawn(async {
        loop {
            tokio::time::sleep(REMOTE_POLL).await;
            poll_remote_spotify().await;
        }
    });
    host::spawn(follow_sdk());
    host::listen("local-playlist-changed", |change| {
        let Some(current) = SESSION.read().playlist.clone() else {
            return;
        };
        if change["playlistId"] != current.playlist_id.as_str()
            || change["accountId"] != current.account_id.as_str()
            || change["revision"]
                .as_u64()
                .is_none_or(|revision| revision <= current.revision)
        {
            return;
        }
        host::spawn(async move {
            let id = &current.playlist_id;
            let Ok(playlist) = library::read_for(current.account_id.clone(), id).await else {
                return;
            };
            SESSION.update(|session| {
                if session
                    .playlist
                    .as_ref()
                    .is_some_and(|playing| playing.playlist_id == *id)
                {
                    session.playlist = Some(Arc::new(playlist));
                }
            });
        });
    });
}

async fn follow_player() {
    let Some(mut events) = audio::events() else {
        return;
    };
    while let Some(event) = events.recv().await {
        match event {
            audio::Event::Ended => {
                if !inner(|inner| std::mem::replace(&mut inner.ended, true)) {
                    send(Command::Next);
                }
            }
            audio::Event::Failed(error) => {
                log::warn!("playback broke off: {error}");
                if inner(|inner| std::mem::replace(&mut inner.retried, true)) {
                    SESSION.update(|session| {
                        session.error = Some("The audio is unavailable. Try again.".into());
                        if let Some(playback) = &mut session.playback {
                            playback.is_playing = false;
                        }
                    });
                } else {
                    send(Command::Retry);
                }
            }
        }
    }
}

fn sync_audio() {
    if !inner(|inner| inner.playing_locally) {
        return;
    }
    let (playing, position) = (audio::is_playing(), audio::position_ms());
    let stale = {
        let session = SESSION.read();
        self_played(&session)
            && session.playback.as_ref().is_some_and(|playback| {
                playback.is_playing != playing || playback.progress_ms != position
            })
    };
    if stale {
        SESSION.update(|session| {
            if let Some(playback) = &mut session.playback {
                playback.is_playing = playing;
                playback.progress_ms = position;
            }
        });
    }
}

async fn release_audio() {
    let stream = inner(|inner| {
        inner.playing_locally = false;
        inner.stream_id.take()
    });
    audio::stop();
    if let Some(id) = stream {
        youtube_audio::release_audio(id).await;
    }
}

/// The entry "next" plays: in order, or the shuffle pick made ahead of time.
fn upcoming(session: &Session, inner: &mut Inner) -> Option<Entry> {
    let entries = &session.playlist.as_ref().filter(|_| session.local)?.entries;
    if !session.shuffle {
        let current = entries
            .iter()
            .position(|entry| Some(&entry.entry_id) == session.entry_id.as_ref());
        return entries.get(current.map_or(0, |at| at + 1)).cloned();
    }
    let options: Vec<&Entry> = entries
        .iter()
        .filter(|entry| {
            Some(&entry.entry_id) != session.entry_id.as_ref()
                && !inner.heard.contains(&entry.entry_id)
        })
        .collect();
    let planned = options
        .iter()
        .find(|entry| Some(&entry.entry_id) == inner.planned.as_ref())
        .copied();
    let pick = planned
        .or_else(|| options.choose(&mut rand::rng()).copied())
        .cloned();
    inner.planned = pick.as_ref().map(|entry| entry.entry_id.clone());
    pick
}

/// Loads tracks in the background, the first most urgently, so playing one
/// later starts at once.
pub fn prefetch<'a>(tracks: impl IntoIterator<Item = &'a Track>) {
    let refs: Vec<String> = tracks.into_iter().filter_map(Track::resolver_ref).collect();
    if !refs.is_empty() {
        host::spawn(youtube_audio::prefetch_audio(AppHandle, refs));
    }
}

fn prefetch_upcoming() {
    let session = SESSION.get();
    let next = inner(|inner| upcoming(&session, inner));
    prefetch(next.as_ref().map(|entry| &entry.track));
}

/// The registered stream's id, if there is one, and the address to play.
async fn local_stream(track: &Track, fresh: bool) -> Result<(Option<String>, String), String> {
    if let Some(reference) = track.resolver_ref() {
        let stream = youtube_audio::resolve_audio(AppHandle, reference, Some(fresh)).await?;
        return Ok((Some(stream.stream_id), stream.url));
    }
    match track.provider {
        Provider::Jellyfin => Ok((None, jellyfin::jellyfin_stream_url(track.id.clone()).await?)),
        other => Err(format!("Orion cannot play {} tracks", other.label())),
    }
}

async fn play_entry(track: Track, position_ms: u64, fresh: bool) -> Result<(), String> {
    let run = generation();
    let show = |loading: bool, playing: bool, error: Option<String>| {
        SESSION.update(|session| {
            session.loading = loading;
            session.error = error;
            session.playback = Some(Playback {
                is_playing: playing,
                progress_ms: position_ms,
                track: Some(track.clone()),
            });
        });
    };
    show(true, false, None);
    inner(|inner| {
        inner.spotify = None;
        inner.ended = false;
        inner.retried = fresh;
    });
    release_audio().await;
    let result = if track.provider.is_self_played() {
        match start_stream(&track, position_ms, fresh, run).await {
            // The services now and then refuse an address they just gave out.
            Err(_)
                if !inner(|inner| std::mem::replace(&mut inner.retried, true))
                    && run == generation() =>
            {
                start_stream(&track, position_ms, true, run).await
            }
            result => result,
        }
    } else {
        spotify::play_track(&track.uri, position_ms).await
    };
    if run != generation() {
        // A newer command took over; what it shows is not to be touched.
        return Ok(());
    }
    match result {
        Ok(()) => {
            show(false, true, None);
            prefetch_upcoming();
            Ok(())
        }
        Err(error) => {
            show(false, false, Some(error.clone()));
            Err(error)
        }
    }
}

async fn start_stream(
    track: &Track,
    position_ms: u64,
    fresh: bool,
    run: u64,
) -> Result<(), String> {
    // Spotify is paused alongside and never waited for: its two round trips
    // would come on top of the resolve.
    host::spawn(async {
        if spotify::playback_state()
            .await
            .is_some_and(|playback| playback.is_playing)
        {
            spotify::pause().await;
        }
    });
    let (resolving, wanted) = (track.clone(), track.name.clone());
    let mut resolved =
        host::async_runtime::spawn(async move { local_stream(&resolving, fresh).await });
    let mut generations = GENERATION.subscribe();
    let (stream_id, url) = tokio::select! {
        stream = &mut resolved => stream.map_err(|error| error.to_string())??,
        _ = generations.wait_for(|generation| *generation != run) => {
            log::debug!("gave up waiting for {wanted}");
            // It still registers its stream, which is handed back.
            host::spawn(async move {
                if let Ok(Ok((Some(id), _))) = resolved.await {
                    youtube_audio::release_audio(id).await;
                }
            });
            return Ok(());
        }
    };
    inner(|inner| {
        inner.stream_id = stream_id;
        inner.playing_locally = true;
    });
    let started = tokio::select! {
        started = audio::play(url, position_ms) => started,
        _ = generations.wait_for(|generation| *generation != run) => Ok(()),
    };
    if run != generation() || started.is_err() {
        release_audio().await;
    }
    started
}

/// Moves on once the Spotify song stopped at its end. Each song plays as its
/// own one-track context, so Spotify just stops there. The last reading is
/// usually from the song's start, so the position is extrapolated from it.
fn follow_spotify(next: Option<Progress>) {
    let over = inner(|inner| {
        let prev = std::mem::replace(&mut inner.spotify, next);
        let over = !inner.ended && prev.is_some_and(|prev| finished(prev, next, now_ms()));
        inner.ended |= over;
        over
    });
    if over {
        send(Command::Next);
    }
}

fn finished(prev: Progress, next: Option<Progress>, now: i64) -> bool {
    if !prev.playing || next.is_some_and(|next| next.playing) {
        return false;
    }
    let elapsed = (next.map_or(now, |next| next.sampled_at) - prev.sampled_at).max(0) as u64;
    prev.position_ms + elapsed + END_SLACK_MS >= prev.duration_ms
}

/// The Spotify song a session of Orion's own is playing.
fn session_spotify_track() -> Option<Track> {
    let session = SESSION.read();
    if !session.local || session.loading {
        return None;
    }
    let track = session.playback.as_ref()?.track.as_ref()?;
    (track.provider == Provider::Spotify).then(|| track.clone())
}

async fn poll_remote_spotify() {
    let Some(track) = session_spotify_track() else {
        return;
    };
    if inner(|inner| inner.ended) || (web_playback::is_ready() && web_playback::local().is_some()) {
        return;
    }
    // A failed read says nothing, and by now another song may have started.
    let Ok(current) = client::currently_playing().await else {
        return;
    };
    if session_spotify_track().is_none_or(|now| now.id != track.id) {
        return;
    }
    let playing = current.and_then(|current| Some((current.track.clone()?, current)));
    // Someone started something else on another device; that is not an end.
    if playing
        .as_ref()
        .is_some_and(|(playing, _)| playing.id != track.id)
    {
        return;
    }
    follow_spotify(playing.map(|(playing, current)| Progress {
        position_ms: current.progress_ms,
        duration_ms: playing.duration_ms,
        playing: current.is_playing,
        sampled_at: now_ms(),
    }));
}

async fn follow_sdk() {
    let mut changes = web_playback::subscribe();
    while changes.changed().await.is_ok() {
        let Some(sample) = changes.borrow_and_update().clone() else {
            continue;
        };
        let Some(track) = &sample.track else { continue };
        if session_spotify_track().is_none_or(|playing| playing.id != track.id) {
            continue;
        }
        follow_spotify(Some(Progress {
            position_ms: sample.position_ms,
            duration_ms: sample.duration_ms,
            playing: !sample.paused,
            sampled_at: sample.sampled_at,
        }));
        SESSION.update(|session| {
            session.playback = Some(Playback {
                is_playing: !sample.paused,
                progress_ms: sample.position_ms,
                track: sample.track.clone(),
            });
        });
    }
}

/// The end of a session Orion drives itself: the radio continues from what just
/// played, whatever provider it came from. Handing over means giving up local
/// playback, because autoplay only watches playback Orion does not own.
async fn run_out(seed: Option<Track>) {
    let run = generation();
    // The song is over either way, and building the radio takes a moment.
    release_audio().await;
    let radio = match &seed {
        Some(seed) => autoplay::continue_with_radio(seed).await,
        None => false,
    };
    if run != generation() {
        return;
    }
    if radio {
        SESSION.update(|session| {
            *session = Session {
                shuffle: session.shuffle,
                ..Default::default()
            };
        });
        return;
    }
    // No radio to be had. Park on the last song rather than pretending that
    // something is playing.
    if seed.is_some_and(|seed| seed.provider == Provider::Spotify) {
        spotify::pause().await;
    }
    SESSION.update(|session| {
        session.loading = false;
        if let Some(playback) = &mut session.playback {
            playback.is_playing = false;
        }
    });
}

async fn seek(position_ms: u64) {
    let session = SESSION.get();
    if session.local && self_played(&session) {
        audio::seek(position_ms);
        sync_audio();
    } else {
        spotify::seek(position_ms).await;
    }
}

async fn advance(previous: bool) -> Result<(), String> {
    let session = SESSION.get();
    if !session.local {
        if previous {
            spotify::previous_track().await;
        } else {
            autoplay::skip_to_next().await;
        }
        return Ok(());
    }
    if previous
        && session
            .playback
            .as_ref()
            .is_some_and(|playback| playback.progress_ms > 3000)
    {
        seek(0).await;
        return Ok(());
    }
    let entries = session
        .playlist
        .as_ref()
        .map_or(&[][..], |playlist| &playlist.entries);
    let entry = inner(|inner| {
        if previous {
            if session.shuffle {
                let id = inner.history.pop()?;
                return entries.iter().find(|entry| entry.entry_id == id).cloned();
            }
            let at = entries
                .iter()
                .position(|entry| Some(&entry.entry_id) == session.entry_id.as_ref())?;
            return entries.get(at.checked_sub(1)?).cloned();
        }
        if session.shuffle {
            inner.heard.extend(session.entry_id.clone());
        }
        let entry = upcoming(&session, inner);
        inner.planned = None;
        if entry.is_some() {
            inner.history.extend(session.entry_id.clone());
        }
        entry
    });
    let Some(entry) = entry else {
        // "Previous" on the first song restarts it, the way Spotify does. Only
        // the forward end starts a radio.
        if previous {
            seek(0).await;
        } else {
            run_out(session.playback.and_then(|playback| playback.track)).await;
        }
        return Ok(());
    };
    SESSION.update(|session| session.entry_id = Some(entry.entry_id.clone()));
    play_entry(entry.track, 0, false).await
}

async fn execute(command: Command) -> Result<(), String> {
    match command {
        Command::Track { track, position_ms } => {
            ai::queue::stop();
            SESSION.update(|session| {
                session.local = true;
                session.playlist = None;
                session.entry_id = None;
            });
            let spotify = track.provider == Provider::Spotify;
            play_entry(track, position_ms, false).await?;
            if spotify {
                SESSION.update(|session| {
                    session.local = false;
                    session.playback = None;
                });
            }
            Ok(())
        }
        Command::Playlist {
            playlist,
            entry_id,
            shuffle,
        } => {
            let entry = playlist
                .entries
                .iter()
                .find(|entry| entry.entry_id == entry_id)
                .cloned()
                .ok_or("Playlist entry no longer exists")?;
            // Only a mixed playlist needs Spotify playing inside Orion: the two
            // halves have to hand over to each other on the same device.
            let mut own = playlist
                .entries
                .iter()
                .map(|e| e.track.provider.is_self_played());
            let mixed = own.clone().any(|own| own) && own.any(|own| !own);
            if mixed {
                let id = web_playback::device_id()
                    .filter(|_| web_playback::is_ready())
                    .ok_or(
                        "Mixed playlists need Spotify playback in Orion. Connect Spotify Premium \
                     and select Orion as the device.",
                    )?;
                client::transfer_playback(&id, false).await?;
            }
            ai::queue::stop();
            inner(|inner| {
                inner.history.clear();
                inner.heard.clear();
                inner.planned = None;
            });
            SESSION.update(|session| {
                session.local = true;
                session.playlist = Some(playlist);
                session.entry_id = Some(entry.entry_id);
                session.shuffle = shuffle;
            });
            play_entry(entry.track, 0, false).await
        }
        Command::Next => advance(false).await,
        Command::Previous => advance(true).await,
        Command::Stop => {
            release_audio().await;
            SESSION.update(|session| {
                *session = Session {
                    shuffle: session.shuffle,
                    ..Default::default()
                };
            });
            Ok(())
        }
        Command::Shuffle(on) => {
            SESSION.update(|session| session.shuffle = on);
            inner(|inner| {
                inner.heard.clear();
                inner.planned = None;
            });
            prefetch_upcoming();
            Ok(())
        }
        Command::Seek(position_ms) => {
            seek(position_ms).await;
            Ok(())
        }
        Command::Playing(playing) => set_playing(playing).await,
        Command::Retry => {
            let Some(playback) = SESSION.read().playback.clone() else {
                return Ok(());
            };
            match playback.track {
                Some(track) if track.provider.is_self_played() => {
                    play_entry(track, playback.progress_ms, true).await
                }
                _ => Ok(()),
            }
        }
    }
}

async fn set_playing(playing: bool) -> Result<(), String> {
    let session = SESSION.get();
    if session.local && self_played(&session) {
        if !playing {
            audio::pause();
        } else if session.error.is_some() || !inner(|inner| inner.playing_locally) {
            let Some(playback) = session.playback else {
                return Ok(());
            };
            let Some(track) = playback.track else {
                return Ok(());
            };
            return play_entry(track, playback.progress_ms, false).await;
        } else {
            audio::resume();
        }
    } else if playing {
        spotify::play().await;
    } else {
        spotify::pause().await;
    }
    if session.local {
        SESSION.update(|session| {
            session.loading = false;
            if let Some(playback) = &mut session.playback {
                playback.is_playing = playing;
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::LocalPlaylist;

    fn session(shuffle: bool, current: &str) -> Session {
        let entries = ["a", "b", "c"].map(|id| Entry {
            entry_id: id.into(),
            track: Track::default(),
            remote_key: None,
        });
        Session {
            local: true,
            shuffle,
            entry_id: Some(current.into()),
            playlist: Some(Arc::new(LocalPlaylist {
                entries: entries.into(),
                ..Default::default()
            })),
            ..Default::default()
        }
    }

    #[test]
    fn in_order_the_next_entry_follows_until_the_end() {
        let mut inner = Inner::default();
        let next = |current: &str, inner: &mut Inner| {
            upcoming(&session(false, current), inner).map(|entry| entry.entry_id)
        };
        assert_eq!(next("a", &mut inner).as_deref(), Some("b"));
        assert_eq!(next("c", &mut inner), None);
    }

    #[test]
    fn shuffle_sticks_to_its_pick_and_never_repeats() {
        let mut inner = Inner {
            heard: HashSet::from(["b".into()]),
            ..Default::default()
        };
        for _ in 0..20 {
            let pick = upcoming(&session(true, "a"), &mut inner).map(|entry| entry.entry_id);
            assert_eq!(pick.as_deref(), Some("c"));
        }
        inner.heard.insert("c".into());
        assert!(upcoming(&session(true, "a"), &mut inner).is_none());
    }

    #[test]
    fn only_a_stop_at_the_end_moves_on() {
        let at = |position_ms, playing, sampled_at| Progress {
            position_ms,
            duration_ms: 100_000,
            playing,
            sampled_at,
        };
        let start = at(0, true, 0);
        assert!(!finished(start, Some(at(50_000, false, 50_000)), 50_000));
        assert!(finished(start, Some(at(0, false, 99_000)), 99_000));
        assert!(!finished(at(99_000, false, 0), None, 5000));
    }
}
