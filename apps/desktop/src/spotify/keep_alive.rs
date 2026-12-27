//! Keeps a Spotify Connect device ready, so the transport controls always have
//! somewhere to send commands. It never takes playback away from a device:
//! it only steps in when Spotify reports no active one at all.

use super::{client, web_playback};
use crate::backend::debug::write_log;
use crate::session;
use std::sync::Mutex;
use std::time::Duration;

const PING_EVERY: Duration = Duration::from_secs(120);
/// The SDK takes a few seconds to register Orion's own device. Looking before
/// then would find no active device and grab some unrelated speaker.
const FIRST_PING: Duration = Duration::from_secs(12);
const TRANSFER_SETTLE: Duration = Duration::from_millis(1500);

/// The device the user last chose; never overridden automatically.
static PREFERRED: Mutex<Option<String>> = Mutex::new(None);

pub fn set_preferred_device(id: Option<String>) {
    if let Ok(mut preferred) = PREFERRED.lock() {
        *preferred = id;
    }
}

pub fn start() {
    crate::host::spawn(async {
        tokio::time::sleep(FIRST_PING).await;
        loop {
            ping().await;
            tokio::time::sleep(PING_EVERY).await;
        }
    });
}

async fn ping() {
    let status = web_playback::STATUS.get();
    // Orion either is the device or is still becoming it.
    if session::owns_playback() || status.ready || status.connecting {
        return;
    }
    if !super::is_authenticated().await {
        return;
    }
    ensure_active_device().await;
}

/// True when Spotify has a device that can accept player commands.
pub async fn ensure_active_device() -> bool {
    if client::player_state()
        .await
        .is_some_and(|state| state.device.is_some())
    {
        return true;
    }
    match adopt_preferred_device().await {
        Ok(adopted) => adopted,
        Err(error) => {
            write_log("keepalive", &format!("no device could be woken: {error}"));
            false
        }
    }
}

async fn adopt_preferred_device() -> Result<bool, String> {
    let devices = client::devices().await?;
    let preferred = PREFERRED
        .lock()
        .ok()
        .and_then(|id| id.clone())
        .or_else(web_playback::device_id);
    let Some(target) = devices
        .iter()
        .find(|device| Some(&device.id) == preferred.as_ref())
        .or_else(|| devices.first())
    else {
        return Ok(false);
    };
    client::transfer_playback(&target.id, false).await?;
    tokio::time::sleep(TRANSFER_SETTLE).await;
    set_preferred_device(Some(target.id.clone()));
    write_log("keepalive", &format!("adopted device {}", target.name));
    Ok(true)
}
