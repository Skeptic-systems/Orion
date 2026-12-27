//! Orion as a Spotify Connect device of its own, through the Web Playback SDK
//! running in [`crate::webhost`].

use super::client;
use crate::backend::debug::write_log;
use crate::model::{Track, now_ms};
use crate::{host, settings, webhost};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::{oneshot, watch};

/// Orion's own players run at 63% of their raw level: at full raw volume the
/// app was louder than everything else on the machine. The slider still reads
/// 0 to 100. Remote devices are not scaled; a speaker has its own amplifier.
const OUTPUT_VOLUME_SCALE: f32 = 0.63;
const MAX_RECONNECT_ATTEMPTS: u32 = 6;
/// A rejected token is retried with a freshly minted one. If that is rejected
/// too, the grant itself is the problem, almost always a login from before
/// Orion asked for the `streaming` scope.
const MAX_AUTH_RETRIES: u32 = 2;
/// How long a device has to survive before its connection counts as healthy.
const HEALTHY_AFTER: Duration = Duration::from_secs(20);
/// The Web API does not see a device the instant the SDK reports it ready.
const TRANSFER_RETRY_DELAYS_MS: [u64; 5] = [0, 600, 1500, 3000, 6000];
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Slider percent to the level Orion's own players are set to, 0 to 1.
pub fn output_volume(percent: f32) -> f32 {
    percent.clamp(0.0, 100.0) * OUTPUT_VOLUME_SCALE / 100.0
}

/// Why local playback is unavailable. A missing Widevine module and a free
/// account both end in "no audio here", but only one is the user's to fix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Failure {
    #[default]
    None,
    DrmUnavailable,
    PremiumRequired,
    Auth,
    SdkUnavailable,
    ConnectFailed,
    Playback,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Orion is registered with Spotify as a playable Connect device.
    pub ready: bool,
    pub connecting: bool,
    pub device_id: Option<String>,
    pub failure: Failure,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalPlayback {
    pub paused: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub shuffle: bool,
    pub track: Option<Track>,
    /// Tracks lined up after this one; the SDK lists at most two.
    pub next_track_count: usize,
    /// Wall clock at capture, so the position can be extrapolated.
    pub sampled_at: i64,
}

impl LocalPlayback {
    pub fn position_now(&self) -> u64 {
        let drift = if self.paused {
            0
        } else {
            (now_ms() - self.sampled_at).max(0) as u64
        };
        (self.position_ms + drift).min(self.duration_ms)
    }
}

store!(pub STATUS: Status);

static LOCAL: LazyLock<watch::Sender<Option<LocalPlayback>>> =
    LazyLock::new(|| watch::channel(None).0);
static PAGE_LOADED: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::channel(false).0);
static CALLS: LazyLock<Mutex<HashMap<u64, oneshot::Sender<Option<String>>>>> =
    LazyLock::new(Default::default);
static NEXT_CALL: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct Link {
    /// Counts connections; whatever an older one still reports is ignored.
    run: u64,
    active: bool,
    drm: Option<bool>,
    drm_waiter: Option<oneshot::Sender<bool>>,
    reconnect_attempts: u32,
    reconnecting: bool,
    auth_retries: u32,
    /// SDK volume, already scaled by [`output_volume`].
    volume: f32,
}

static LINK: LazyLock<Mutex<Link>> = LazyLock::new(|| {
    Mutex::new(Link {
        volume: output_volume(50.0),
        ..Default::default()
    })
});

fn link<R>(work: impl FnOnce(&mut Link) -> R) -> R {
    work(&mut LINK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
}

pub fn is_ready() -> bool {
    STATUS.read().ready
}

pub fn device_id() -> Option<String> {
    STATUS.read().device_id.clone()
}

pub fn local() -> Option<LocalPlayback> {
    LOCAL.borrow().clone()
}

/// Reports every change of what Orion's Spotify device plays.
pub fn subscribe() -> watch::Receiver<Option<LocalPlayback>> {
    LOCAL.subscribe()
}

fn fail(failure: Failure, error: impl Into<String>) {
    let error = Some(error.into());
    STATUS.update(|status| {
        *status = Status {
            failure,
            error,
            ..Default::default()
        };
    });
}

/// Listens to the page. Call once, before the web engine starts.
pub fn attach() {
    host::listen("web-player", |message| {
        let run = message["run"].as_u64().unwrap_or(0);
        let current = run == link(|link| link.run);
        match message["type"].as_str().unwrap_or_default() {
            "loaded" => {
                PAGE_LOADED.send_replace(true);
            }
            "drm" => {
                write_log("drm", message["detail"].as_str().unwrap_or_default());
                let widevine = message["widevine"].as_bool().unwrap_or(false);
                link(|link| {
                    link.drm = Some(widevine);
                    if let Some(waiter) = link.drm_waiter.take() {
                        let _ = waiter.send(widevine);
                    }
                });
            }
            "done" => {
                let id = message["id"].as_u64().unwrap_or(0);
                let waiter = CALLS.lock().ok().and_then(|mut calls| calls.remove(&id));
                if let Some(waiter) = waiter {
                    let _ = waiter.send(message["error"].as_str().map(Into::into));
                }
            }
            "token" if current => {
                host::spawn(async {
                    match client::access_token().await {
                        Ok(token) => {
                            webhost::player_script(format!("orion.token({})", Value::String(token)))
                        }
                        Err(error) => fail(Failure::Auth, error),
                    }
                });
            }
            "refused" if current => {
                fail(
                    Failure::ConnectFailed,
                    "The Spotify Web Playback SDK refused to connect",
                );
            }
            // Run 0 is the engine itself, which never got as far as a page.
            "failed" if current || run == 0 => {
                let detail = message["message"]
                    .as_str()
                    .unwrap_or("The player did not start");
                fail(Failure::SdkUnavailable, detail);
            }
            "spotify" if current => {
                on_event(
                    message["event"].as_str().unwrap_or_default(),
                    &message["payload"],
                );
            }
            _ => {}
        }
    });
}

pub fn clear_auth_failure() {
    if STATUS.read().failure == Failure::Auth {
        STATUS.update(|status| {
            status.failure = Failure::None;
            status.error = None;
            status.connecting = false;
        });
    }
}

/// Registers Orion with Spotify, unless it already is or is about to be.
pub fn initialize() {
    let run = link(|link| {
        if link.active {
            return None;
        }
        link.active = true;
        link.run += 1;
        Some(link.run)
    });
    if let Some(run) = run {
        host::spawn(connect(run));
    }
}

async fn has_widevine() -> bool {
    if cfg!(not(windows)) {
        return false;
    }
    if let Some(known) = link(|link| link.drm) {
        return known;
    }
    let mut loaded = PAGE_LOADED.subscribe();
    if loaded.wait_for(|loaded| *loaded).await.is_err() {
        return false;
    }
    let (sender, answer) = oneshot::channel();
    link(|link| link.drm_waiter = Some(sender));
    webhost::player_script("orion.drm()".into());
    answer.await.unwrap_or(false)
}

async fn connect(run: u64) {
    STATUS.set(Status {
        connecting: true,
        ..Default::default()
    });
    let widevine = has_widevine().await;
    if link(|link| link.run) != run {
        return;
    }
    if !widevine {
        // Without it the SDK still connects and even plays the few seconds
        // Spotify leaves unencrypted, then dies mid-track. Refusing keeps
        // Connect pointed at a device that can actually play.
        fail(
            Failure::DrmUnavailable,
            "This system has no Widevine module, so Spotify audio cannot be decrypted here. \
             Orion can still control your other Spotify devices.",
        );
        return;
    }
    if let Some(saved) = settings::read().spotify_volume {
        link(|link| link.volume = output_volume(saved.into()));
    }
    let volume = link(|link| link.volume);
    webhost::player_script(format!("orion.connect({run}, {volume})"));
}

fn on_event(event: &str, payload: &Value) {
    let message = payload["message"]
        .as_str()
        .unwrap_or("Spotify playback failed")
        .to_string();
    match event {
        "ready" => {
            let Some(id) = payload["device_id"].as_str().map(str::to_string) else {
                return;
            };
            // The retry budget is not cleared here: a grant without
            // `streaming` still reaches `ready` before it is rejected. Only a
            // connection that survives counts.
            let run = link(|link| link.run);
            host::spawn(async move {
                tokio::time::sleep(HEALTHY_AFTER).await;
                link(|link| {
                    if link.run == run {
                        link.reconnect_attempts = 0;
                        link.auth_retries = 0;
                    }
                });
            });
            STATUS.set(Status {
                ready: true,
                device_id: Some(id.clone()),
                ..Default::default()
            });
            write_log("playback", &format!("device ready: {id}"));
            host::spawn(claim_playback(id));
        }
        "not_ready" => {
            STATUS.set(Status {
                connecting: true,
                ..Default::default()
            });
            schedule_reconnect("device went offline");
        }
        "initialization_error" => fail(Failure::SdkUnavailable, message),
        "account_error" => fail(Failure::PremiumRequired, message),
        "authentication_error" => on_rejected_token(message),
        "playback_error" => {
            write_log("playback", &format!("playback_error: {message}"));
            STATUS.update(|status| {
                status.failure = Failure::Playback;
                status.error = Some(message);
            });
        }
        "autoplay_failed" => STATUS.update(|status| {
            status.failure = Failure::Playback;
            status.error = Some("Spotify blocked autoplay. Press play once to start audio.".into());
        }),
        "player_state_changed" => on_state(payload),
        _ => {}
    }
}

fn on_state(state: &Value) {
    // `null` once playback moved to a different device.
    if state.is_null() {
        LOCAL.send_replace(None);
        return;
    }
    if STATUS.read().failure == Failure::Playback {
        STATUS.update(|status| {
            status.failure = Failure::None;
            status.error = None;
        });
    }
    let window = &state["track_window"];
    LOCAL.send_replace(Some(LocalPlayback {
        paused: state["paused"].as_bool().unwrap_or(true),
        position_ms: state["position"].as_f64().unwrap_or(0.0) as u64,
        duration_ms: state["duration"].as_f64().unwrap_or(0.0) as u64,
        shuffle: state["shuffle"].as_bool().unwrap_or(false),
        track: client::track_from_sdk(&window["current_track"]),
        next_track_count: window["next_tracks"].as_array().map_or(0, Vec::len),
        sampled_at: now_ms(),
    }));
}

fn on_rejected_token(message: String) {
    let retries = link(|link| {
        link.auth_retries += 1;
        link.auth_retries
    });
    if retries > MAX_AUTH_RETRIES {
        teardown();
        fail(
            Failure::Auth,
            "Spotify rejected this login for playback. Reconnect your account. A login made \
             before Orion could stream does not carry the streaming permission.",
        );
        write_log(
            "playback",
            &format!("auth rejected {retries}x, giving up: {message}"),
        );
        return;
    }
    STATUS.set(Status {
        connecting: true,
        failure: Failure::Auth,
        error: Some(message.clone()),
        ..Default::default()
    });
    host::spawn(async move {
        let rejected = crate::backend::spotify_auth::get_tokens()
            .await
            .map(|tokens| tokens.access_token)
            .unwrap_or_default();
        match client::refresh_token(&rejected).await {
            Ok(_) => schedule_reconnect("token rejected"),
            Err(_) => fail(
                Failure::Auth,
                format!("{message} Sign in to Spotify again."),
            ),
        }
    });
}

fn schedule_reconnect(reason: &'static str) {
    let attempt = link(|link| {
        if link.reconnecting {
            return None;
        }
        if link.reconnect_attempts < MAX_RECONNECT_ATTEMPTS {
            link.reconnecting = true;
            link.reconnect_attempts += 1;
            return Some((link.reconnect_attempts, link.run));
        }
        Some((0, link.run))
    });
    let Some((attempt, run)) = attempt else {
        return;
    };
    if attempt == 0 {
        fail(
            Failure::ConnectFailed,
            format!(
                "Gave up reconnecting to Spotify after {MAX_RECONNECT_ATTEMPTS} attempts ({reason})"
            ),
        );
        return;
    }
    let delay = (1000 * 2u64.pow(attempt - 1)).min(30_000);
    write_log(
        "playback",
        &format!("reconnect in {delay}ms (attempt {attempt}): {reason}"),
    );
    host::spawn(async move {
        tokio::time::sleep(Duration::from_millis(delay)).await;
        link(|link| link.reconnecting = false);
        // Signed out, or connected anew, in the meantime.
        if link(|link| link.run) != run {
            return;
        }
        teardown();
        initialize();
    });
}

fn teardown() {
    link(|link| {
        link.active = false;
        link.run += 1;
    });
    webhost::player_script("orion.disconnect()".into());
    LOCAL.send_replace(None);
    STATUS.update(|status| {
        status.ready = false;
        status.device_id = None;
    });
}

pub fn disconnect() {
    teardown();
    link(|link| {
        link.reconnect_attempts = 0;
        link.auth_retries = 0;
    });
    STATUS.set(Status::default());
}

/// Returns playback to the speaker picked last session, if it is online.
/// False means Orion should claim playback itself.
async fn restore_saved_device(local_id: &str) -> bool {
    let Some(saved) = settings::read().spotify_device.filter(|saved| !saved.local) else {
        return false;
    };
    let restored = async {
        let devices = client::devices().await?;
        // Some devices come back with a new id after a restart; the name is
        // the next best thing to recognise them by.
        let target = devices
            .iter()
            .find(|device| device.id == saved.id)
            .or_else(|| {
                devices
                    .iter()
                    .find(|device| device.name == saved.name && device.id != local_id)
            });
        let Some(target) = target else {
            write_log(
                "playback",
                &format!("saved device {} is offline, using Orion", saved.name),
            );
            return Ok(false);
        };
        if !target.is_active {
            client::transfer_playback(&target.id, false).await?;
        }
        write_log(
            "playback",
            &format!("restored saved device {}", target.name),
        );
        Ok::<_, String>(true)
    }
    .await;
    restored.unwrap_or_else(|error| {
        write_log(
            "playback",
            &format!("could not restore saved device: {error}"),
        );
        false
    })
}

/// Registering is not enough: until playback is transferred, Web API calls
/// target whatever Spotify considers the active device.
async fn claim_playback(id: String) {
    if restore_saved_device(&id).await {
        return;
    }
    for delay in TRANSFER_RETRY_DELAYS_MS {
        tokio::time::sleep(Duration::from_millis(delay)).await;
        if device_id().as_ref() != Some(&id) {
            return;
        }
        match client::transfer_playback(&id, false).await {
            Ok(()) => {
                write_log("playback", &format!("transferred playback to {id}"));
                // A transfer can carry the previous device's level over.
                let volume = link(|link| link.volume);
                let _ = call("setVolume", &[volume.into()]).await;
                return;
            }
            Err(error) if error.contains("404") => {}
            Err(error) => {
                write_log("playback", &format!("transfer failed: {error}"));
                return;
            }
        }
    }
    write_log(
        "playback",
        &format!("device {id} never became visible to the Web API"),
    );
}

/// Calls a method of the SDK's player and waits for it to finish.
pub async fn call(method: &str, args: &[Value]) -> Result<(), String> {
    let id = NEXT_CALL.fetch_add(1, Ordering::Relaxed);
    let (sender, answer) = oneshot::channel();
    if let Ok(mut calls) = CALLS.lock() {
        calls.insert(id, sender);
    }
    let args: String = args.iter().map(|arg| format!(", {arg}")).collect();
    webhost::player_script(format!("orion.call({id}, \"{method}\"{args})"));
    let result = tokio::time::timeout(CALL_TIMEOUT, answer).await;
    if let Ok(mut calls) = CALLS.lock() {
        calls.remove(&id);
    }
    match result {
        Ok(Ok(None)) => Ok(()),
        Ok(Ok(Some(error))) => Err(error),
        _ => Err("Spotify's player did not answer".into()),
    }
}

pub async fn set_volume(percent: f32) {
    let volume = output_volume(percent);
    link(|link| link.volume = volume);
    let _ = call("setVolume", &[volume.into()]).await;
}
