//! New versions of Orion: looked for at startup and from the settings,
//! installed on a click.

use crate::host::{self, async_runtime::spawn_blocking};
use cargo_packager_updater::{
    Config, Update, WindowsConfig, WindowsUpdateInstallMode, check_update,
};
use std::time::Duration;

const ENDPOINT: &str =
    "https://github.com/Skeptic-systems/Orion/releases/latest/download/latest.json";
const PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDEzOTgyRDY4QTQzMDEyQ0MKUldUTUVqQ2thQzJZRTlYZS9QZ1FiVER3dllHVTM3Smd1L3V3M1R1RmZBQ0pVNlhhblEvSHQ0K00K";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Hidden,
    Available,
    Downloading,
    Installing,
    Error,
}

/// What a check from the settings has to say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Manual {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Error,
}

#[derive(Clone, Default)]
pub struct Updater {
    pub phase: Phase,
    pub version: String,
    /// `None` while the size is unknown.
    pub percent: Option<u32>,
    pub error: String,
    pub manual: Manual,
    update: Option<Update>,
}

store!(pub UPDATER: Updater);

fn find() -> Result<Option<Update>, String> {
    let config = Config {
        endpoints: vec![ENDPOINT.parse().map_err(|error| format!("{error}"))?],
        pubkey: PUBLIC_KEY.into(),
        windows: Some(WindowsConfig {
            installer_args: None,
            install_mode: Some(WindowsUpdateInstallMode::Passive),
        }),
    };
    let version = env!("CARGO_PKG_VERSION")
        .parse()
        .map_err(|error| format!("{error}"))?;
    check_update(version, config).map_err(|error| error.to_string())
}

/// Checks at startup stay silent: there may be no network, or no release yet.
pub fn check(manual: bool) {
    if matches!(UPDATER.read().phase, Phase::Downloading | Phase::Installing) {
        return;
    }
    if manual {
        UPDATER.update(|updater| updater.manual = Manual::Checking);
    }
    host::spawn(async move {
        let found = spawn_blocking(find)
            .await
            .unwrap_or_else(|error| Err(error.to_string()));
        let shown_for = UPDATER.update(|updater| match found {
            Ok(Some(update)) => {
                updater.version = update.version.clone();
                updater.update = Some(update);
                updater.phase = Phase::Available;
                updater.manual = Manual::Idle;
                None
            }
            Ok(None) if manual => {
                updater.manual = Manual::UpToDate;
                Some(5)
            }
            Err(error) if manual => {
                updater.manual = Manual::Error;
                updater.error = error;
                Some(6)
            }
            _ => None,
        });
        if let Some(seconds) = shown_for {
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            UPDATER.update(|updater| {
                if updater.manual != Manual::Checking {
                    updater.manual = Manual::Idle;
                }
            });
        }
    });
}

pub fn install() {
    let Some(update) = UPDATER.update(|updater| {
        if matches!(updater.phase, Phase::Downloading | Phase::Installing) {
            return None;
        }
        let update = updater.update.clone()?;
        updater.phase = Phase::Downloading;
        updater.percent = Some(0);
        Some(update)
    }) else {
        return;
    };
    host::spawn(async move {
        let result = spawn_blocking(move || {
            let received = std::cell::Cell::new(0u64);
            let bytes = update.download_extended(
                |chunk, total| {
                    received.set(received.get() + chunk as u64);
                    let percent = total
                        .filter(|total| *total > 0)
                        .map(|total| (received.get() * 100 / total).min(100) as u32);
                    if UPDATER.read().percent != percent {
                        UPDATER.update(|updater| updater.percent = percent);
                    }
                },
                || {},
            )?;
            UPDATER.update(|updater| updater.phase = Phase::Installing);
            // On Windows the installer closes Orion and starts it again.
            update.install(bytes)
        })
        .await;
        let failure = match result {
            Ok(Ok(())) => return crate::state::on_ui(|cx| cx.restart()),
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        UPDATER.update(|updater| {
            updater.phase = Phase::Error;
            updater.error = failure;
        });
    });
}
