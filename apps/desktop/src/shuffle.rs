//! Spotify's shuffle. It is a setting of the player, not of a playlist, and can
//! be flipped from any other Spotify app, so Orion reads it back instead of
//! keeping a copy of its own.

use crate::host;
use crate::session::{self, Command, SESSION};
use crate::spotify::{client, web_playback};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shuffle {
    pub on: bool,
    /// A toggle is on its way to Spotify; reports in the meantime are stale.
    pub busy: bool,
}

store!(pub SHUFFLE: Shuffle);

fn report(on: bool) {
    let current = *SHUFFLE.read();
    if !current.busy && current.on != on {
        SHUFFLE.update(|shuffle| shuffle.on = on);
    }
}

pub async fn refresh() {
    if session::owns_playback() {
        report(SESSION.read().shuffle);
    } else if let Some(local) = web_playback::local().filter(|_| web_playback::is_ready()) {
        report(local.shuffle);
    } else if let Some(state) = client::player_state().await {
        report(state.shuffle);
    }
}

/// Follows what Orion's own player reports, whoever changed it.
pub fn start() {
    let mut changes = web_playback::subscribe();
    host::spawn(async move {
        while changes.changed().await.is_ok() {
            let local = changes.borrow_and_update().clone();
            if let Some(local) = local.filter(|_| !session::owns_playback()) {
                report(local.shuffle);
            }
        }
    });
}

pub async fn toggle() -> Result<(), String> {
    let on = {
        let current = *SHUFFLE.read();
        if current.busy {
            return Ok(());
        }
        !current.on
    };
    SHUFFLE.set(Shuffle { on, busy: true });
    let result = if session::owns_playback() {
        session::run(Command::Shuffle(on)).await
    } else {
        client::set_shuffle(on).await
    };
    SHUFFLE.set(Shuffle {
        on: on == result.is_ok(),
        busy: false,
    });
    result
}
