//! The system's media keys and the song it shows beside its volume, for music
//! Orion plays by itself. Spotify's player brings its own.

use crate::now::now;
use crate::session::{self, Command};
use crate::{host, now};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};
use std::cell::RefCell;
use std::time::{Duration, Instant};

/// The system counts on by itself; this only corrects it.
const EVERY: Duration = Duration::from_secs(5);
const STEP_MS: u64 = 10_000;

struct Shown {
    controls: MediaControls,
    song: String,
    playing: bool,
    position_ms: u64,
    at: Instant,
}

thread_local! {
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
}

fn obey(event: MediaControlEvent) {
    let position = now().position_ms;
    match event {
        MediaControlEvent::Play => session::send(Command::Playing(true)),
        MediaControlEvent::Pause | MediaControlEvent::Stop => {
            session::send(Command::Playing(false));
        }
        MediaControlEvent::Toggle => now::toggle(),
        MediaControlEvent::Next => session::send(Command::Next),
        MediaControlEvent::Previous => session::send(Command::Previous),
        MediaControlEvent::SetPosition(MediaPosition(to)) => now::seek(to.as_millis() as u64),
        MediaControlEvent::Seek(way) => now::seek(moved(position, way, STEP_MS)),
        MediaControlEvent::SeekBy(way, by) => {
            now::seek(moved(position, way, by.as_millis() as u64));
        }
        _ => {}
    }
}

fn moved(position: u64, way: SeekDirection, by: u64) -> u64 {
    match way {
        SeekDirection::Forward => position + by,
        SeekDirection::Backward => position.saturating_sub(by),
    }
}

fn connect(handle: isize) -> Option<MediaControls> {
    if cfg!(windows) && handle == 0 {
        return None;
    }
    let config = PlatformConfig {
        dbus_name: "orion",
        display_name: "Orion",
        hwnd: (handle != 0).then_some(handle as *mut std::ffi::c_void),
    };
    let connected = MediaControls::new(config).and_then(|mut controls| {
        // Called on a thread of the system's.
        controls.attach(|event| host::spawn(async move { obey(event) }))?;
        Ok(controls)
    });
    connected
        .inspect_err(|error| log::warn!("no media keys: {error:?}"))
        .ok()
}

/// Keeps the system up to date; call it a few times per second.
pub fn follow(handle: isize) {
    let now = now();
    let track = now.track.filter(|_| session::owns_playback());
    SHOWN.with_borrow_mut(|shown| {
        let Some(track) = track else {
            *shown = None;
            return;
        };
        if shown.is_none() {
            *shown = connect(handle).map(|controls| Shown {
                controls,
                song: String::new(),
                playing: false,
                position_ms: 0,
                at: Instant::now(),
            });
        }
        let Some(shown) = shown else { return };
        let new = shown.song != track.uri;
        if new {
            shown.song = track.uri.clone();
            let artist = track.artist_line();
            let cover = track.cover(300).filter(|url| url.starts_with("http"));
            let told = shown.controls.set_metadata(MediaMetadata {
                title: Some(&track.name),
                artist: Some(&artist),
                album: Some(&track.album.name),
                cover_url: cover,
                duration: (now.duration_ms > 0).then(|| Duration::from_millis(now.duration_ms)),
            });
            if let Err(error) = told {
                log::debug!("the song could not be shown to the system: {error:?}");
            }
        }
        let expected = shown.position_ms
            + if shown.playing {
                shown.at.elapsed().as_millis() as u64
            } else {
                0
            };
        let jumped = expected.abs_diff(now.position_ms) > 1500;
        if new || jumped || shown.playing != now.playing || shown.at.elapsed() > EVERY {
            (shown.playing, shown.position_ms) = (now.playing, now.position_ms);
            shown.at = Instant::now();
            let progress = Some(MediaPosition(Duration::from_millis(now.position_ms)));
            let state = match now.playing {
                true => MediaPlayback::Playing { progress },
                false => MediaPlayback::Paused { progress },
            };
            let _ = shown.controls.set_playback(state);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeking_back_stops_at_the_start() {
        assert_eq!(moved(4_000, SeekDirection::Backward, STEP_MS), 0);
        assert_eq!(moved(4_000, SeekDirection::Forward, STEP_MS), 14_000);
    }
}
