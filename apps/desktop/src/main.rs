#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod state;
mod ai;
mod audio;
mod autoplay;
mod backend;
mod cache;
mod equalizer;
mod host;
mod library;
mod lyrics;
mod model;
mod now;
mod related;
mod search;
mod session;
mod settings;
mod shuffle;
mod spotify;
mod stats;
mod ui;
mod updater;
mod video;
mod webhost;

use backend::{debug, discord_rpc, spotify_auth};
use host::AppHandle;
use ui::{assets, skins, theme, windows};

fn main() {
    // Without a console a crash would leave no trace.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        debug::write_log("crash", &info.to_string());
        report(info);
    }));
    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(|cx| {
            egpui::init(cx);
            assets::load_fonts(cx);
            state::attach_ui(cx);
            debug::start_watchdog(AppHandle);
            theme::apply();
            skins::load_background();

            library::attach();
            spotify::web_playback::attach();
            webhost::start();
            session::start();
            autoplay::start();
            shuffle::start();
            video::start();
            spotify::keep_alive::start();
            now::start();
            search::start();
            host::listen("taskbar-control", |action| match action.as_str() {
                Some("previous") => session::send(session::Command::Previous),
                Some("toggle") => now::toggle(),
                Some("next") => session::send(session::Command::Next),
                _ => {}
            });
            spotify_auth::spawn_token_refresh_task(AppHandle);
            discord_rpc::set_discord_rpc(settings::read().discord_rpc_enabled);

            cx.set_quit_mode(gpui::QuitMode::LastWindowClosed);
            windows::open_main(cx);
            cx.activate(true);
        });
}
