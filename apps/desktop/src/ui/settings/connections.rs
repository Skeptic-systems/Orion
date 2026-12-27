//! The accounts Orion plays from, Discord, and the keys for the AI DJ.

use super::{
    Look, RED, SettingsView, dangerous, edged, field, line, small, spread, stack, tiny, titled,
};
use crate::ai::client::Vendor;
use crate::backend::{ai_keyring, discord_rpc, jellyfin, music_video, soundcloud, spotify_auth};
use crate::host::AppHandle;
use crate::search::{self, CONNECTIONS};
use crate::settings::{self, AIProviderConfig, SETTINGS};
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::boot::{Step, listen};
use crate::ui::shell::SignIn;
use crate::ui::theme::{black, color, white};
use crate::ui::widgets::{Face, button, fetch, spinner};
use egpui::text_input::{TextInput, TextInputEvent};
use gpui::prelude::*;
use gpui::{Context, Div, Entity, Hsla, SharedString, Stateful, Subscription, Window, div, px};

fn brand(vendor: Vendor) -> Hsla {
    color(match vendor {
        Vendor::OpenAi => "#10A37F",
        Vendor::Anthropic => "#D97757",
        Vendor::Google => "#4285F4",
        Vendor::Groq => "#F55036",
    })
}

pub(super) struct JellyfinForm {
    open: bool,
    with_key: bool,
    server: Entity<TextInput>,
    user: Entity<TextInput>,
    secret: Entity<TextInput>,
    busy: bool,
    error: Option<String>,
}

impl JellyfinForm {
    pub fn new(
        inputs: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) -> Self {
        let mut input = |placeholder: &'static str, secret: bool| {
            let input = cx.new(|cx| {
                TextInput::new(window, cx)
                    .placeholder(placeholder)
                    .password(secret)
                    .text_size(px(14.))
                    .line_height(px(20.))
            });
            inputs.push(cx.subscribe(&input, |this, _, event, cx| match event {
                TextInputEvent::Enter => this.connect_jellyfin(cx),
                _ => cx.notify(),
            }));
            input
        };
        Self {
            open: false,
            with_key: false,
            server: input(
                "Server, e.g. jellyfin.example.com or 192.168.1.10:8096",
                false,
            ),
            user: input("Username", false),
            secret: input("Password", true),
            busy: false,
            error: None,
        }
    }
}

pub(super) fn key_input(
    vendor: Vendor,
    inputs: &mut Vec<Subscription>,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> Entity<TextInput> {
    let input = cx.new(|cx| {
        TextInput::new(window, cx)
            .placeholder("Enter API key...")
            .password(true)
            .text_size(px(12.))
            .line_height(px(16.))
    });
    inputs.push(cx.subscribe(&input, move |this, _, event, cx| match event {
        TextInputEvent::Enter => this.connect_vendor(vendor, cx),
        _ => cx.notify(),
    }));
    input
}

fn badge(what: Icon, background: Hsla, tone: Hsla) -> Div {
    div()
        .flex()
        .flex_none()
        .size(px(40.))
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .bg(background)
        .text_color(tone)
        .child(icon(what, 24., Weight::Fill))
}

/// The dot and words that say an account is in use.
fn status(on: Option<&'static str>, off: &'static str, tone: Hsla, muted: Hsla) -> Div {
    let line = small().flex().items_center().gap(px(4.));
    match on {
        Some(on) => line
            .text_color(tone)
            .child(div().size(px(8.)).rounded_full().bg(tone))
            .child(on),
        None => line.text_color(muted).child(off),
    }
}

fn named(badge: Div, name: &'static str, below: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(12.))
        .child(badge)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().face(14., 500).child(name))
                .child(below),
        )
}

/// The button in a service's colour, or the red one that signs out.
fn account_button(
    id: &'static str,
    connected: bool,
    busy: bool,
    paint: (Hsla, Hsla),
    what: Icon,
    label: &'static str,
) -> Stateful<Div> {
    let face = if connected {
        dangerous(id).child(match busy {
            true => spinner(16., Weight::Bold),
            false => icon(Icon::SignOut, 16., Weight::Regular),
        })
    } else {
        button(id, white(0.8))
            .rounded(px(8.))
            .bg(paint.0)
            .text_color(paint.1)
            .face(14., 500)
            .hover(|button| button.opacity(0.9))
            .child(match busy {
                true => spinner(16., Weight::Bold),
                false => icon(what, 16., Weight::Fill),
            })
    };
    face.gap(px(8.))
        .px(px(12.))
        .py(px(8.))
        .when(busy, |button| button.opacity(0.5).cursor_not_allowed())
        .child(label)
}

impl SettingsView {
    pub(super) fn watch_connections(&mut self, cx: &mut Context<Self>) {
        self.look_for_spotify(cx);
        let this = cx.weak_entity();
        listen("oauth-success", this.clone(), |this, _, cx| {
            this.spotify_busy = false;
            this.look_for_spotify(cx);
        });
        listen("oauth-failed", this.clone(), |this, _, _| {
            this.spotify_busy = false
        });
        listen("youtube-web-sign-in", this.clone(), |this, _, _| {
            this.youtube_busy = false
        });
        listen("soundcloud-sign-in", this, |this, _, _| {
            this.soundcloud_busy = false
        });
    }

    fn look_for_spotify(&mut self, cx: &mut Context<Self>) {
        fetch(cx, spotify_auth::has_valid_tokens(), |this, valid, _| {
            this.spotify = valid
        });
    }

    fn leave_spotify(&mut self, cx: &mut Context<Self>) {
        self.spotify_busy = true;
        let work = async {
            let cleared = spotify_auth::clear_credentials().await;
            super::pages::forget_account().await;
            cleared
        };
        fetch(cx, work, |this, cleared, cx| {
            this.spotify_busy = false;
            match cleared {
                Ok(_) => {
                    this.spotify = false;
                    cx.emit(SignIn(Step::Provider));
                }
                Err(error) => log::error!("signing out of Spotify failed: {error}"),
            }
        });
    }

    fn switch_youtube(&mut self, signed_in: bool, cx: &mut Context<Self>) {
        self.youtube_busy = true;
        if signed_in {
            fetch(
                cx,
                music_video::youtube_web_sign_out(AppHandle),
                |this, left, _| {
                    this.youtube_busy = false;
                    match left {
                        Ok(_) => CONNECTIONS.update(|connections| connections.youtube = false),
                        Err(error) => log::error!("YouTube sign-out failed: {error}"),
                    }
                },
            );
        } else {
            // Opens a window; how it went arrives as an event.
            fetch(
                cx,
                music_video::youtube_web_sign_in(AppHandle),
                |this, opened, _| {
                    if let Err(error) = opened {
                        log::error!("YouTube sign-in failed: {error}");
                        this.youtube_busy = false;
                    }
                },
            );
        }
        cx.notify();
    }

    fn switch_soundcloud(&mut self, signed_in: bool, cx: &mut Context<Self>) {
        self.soundcloud_busy = true;
        if signed_in {
            fetch(
                cx,
                soundcloud::soundcloud_sign_out(AppHandle),
                |this, left, _| {
                    this.soundcloud_busy = false;
                    match left {
                        Ok(_) => CONNECTIONS.update(|connections| connections.soundcloud = false),
                        Err(error) => log::error!("SoundCloud sign-out failed: {error}"),
                    }
                },
            );
        } else {
            fetch(
                cx,
                soundcloud::soundcloud_sign_in(AppHandle),
                |this, opened, _| {
                    if let Err(error) = opened {
                        log::error!("SoundCloud sign-in failed: {error}");
                        this.soundcloud_busy = false;
                    }
                },
            );
        }
        cx.notify();
    }

    fn connect_jellyfin(&mut self, cx: &mut Context<Self>) {
        let form = &mut self.jellyfin;
        let text = |input: &Entity<TextInput>| input.read(cx).value().to_string();
        let (server, user, secret) = (text(&form.server), text(&form.user), text(&form.secret));
        let needed = if form.with_key { &secret } else { &user };
        if form.busy || server.trim().is_empty() || needed.trim().is_empty() {
            return;
        }
        form.busy = true;
        form.error = None;
        let with_key = form.with_key;
        let work = async move {
            match with_key {
                true => jellyfin::jellyfin_connect_with_key(server, user, secret).await,
                false => jellyfin::jellyfin_connect(server, user, secret).await,
            }
        };
        fetch(cx, work, |this, connected, cx| {
            let form = &mut this.jellyfin;
            form.busy = false;
            match connected {
                Ok(status) => {
                    search::set_jellyfin(status);
                    // Nothing typed is worth keeping once the token is stored.
                    form.open = false;
                    for input in [&form.server, &form.user, &form.secret] {
                        input.update(cx, |input, cx| input.clear(cx));
                    }
                }
                Err(error) => form.error = Some(error),
            }
        });
        cx.notify();
    }

    fn leave_jellyfin(&mut self, cx: &mut Context<Self>) {
        self.jellyfin.busy = true;
        let work = async {
            let _ = jellyfin::jellyfin_disconnect().await;
            jellyfin::jellyfin_status().await
        };
        fetch(cx, work, |this, status, _| {
            this.jellyfin.busy = false;
            search::set_jellyfin(status);
        });
        cx.notify();
    }

    fn connect_vendor(&mut self, vendor: Vendor, cx: &mut Context<Self>) {
        let Some((_, input)) = self.keys.iter().find(|(owner, _)| *owner == vendor) else {
            return;
        };
        let key = input.read(cx).value().trim().to_string();
        if key.is_empty() || self.checking.is_some() {
            return;
        }
        self.checking = Some(vendor);
        self.refused.retain(|refused| *refused != vendor);
        let work = async move {
            vendor.accepts(&key).await
                && match ai_keyring::save_ai_api_key(vendor.id().into(), key).await {
                    Ok(()) => true,
                    Err(error) => {
                        log::error!("the API key could not be stored: {error}");
                        false
                    }
                }
        };
        fetch(cx, work, move |this, accepted, cx| {
            this.checking = None;
            if !accepted {
                this.refused.push(vendor);
                return;
            }
            if let Some((_, input)) = this.keys.iter().find(|(owner, _)| *owner == vendor) {
                input.update(cx, |input, cx| input.clear(cx));
            }
            settings::write(|settings| {
                settings
                    .ai_providers
                    .retain(|config| config.provider != vendor.id());
                settings.ai_providers.push(AIProviderConfig {
                    provider: vendor.id().into(),
                    enabled: true,
                    api_key: String::new(),
                });
                settings
                    .active_ai_provider
                    .get_or_insert_with(|| vendor.id().into());
            });
        });
        cx.notify();
    }

    fn remove_vendor(&mut self, vendor: Vendor, cx: &mut Context<Self>) {
        fetch(
            cx,
            ai_keyring::delete_ai_api_key(vendor.id().into()),
            move |_, removed, _| {
                if let Err(error) = removed {
                    log::error!("the API key could not be removed: {error}");
                    return;
                }
                settings::write(|settings| {
                    settings
                        .ai_providers
                        .retain(|config| config.provider != vendor.id());
                    if settings.active_ai_provider.as_deref() == Some(vendor.id()) {
                        let next = settings.ai_providers.iter().find(|config| config.enabled);
                        settings.active_ai_provider = next.map(|config| config.provider.clone());
                    }
                });
            },
        );
    }

    fn jellyfin_form(&self, tone: Hsla, muted: Hsla, cx: &mut Context<Self>) -> Div {
        let form = &self.jellyfin;
        let methods = [("Username & password", false), ("API key", true)];
        stack(8.)
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .children(methods.map(|(label, with_key)| {
                        let chosen = form.with_key == with_key;
                        edged(label, if chosen { tone } else { white(0.12) })
                            .rounded(px(6.))
                            .px(px(8.))
                            .py(px(4.))
                            .face(12., 400)
                            .line_height(px(16.))
                            .text_color(if chosen { tone } else { muted })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let form = &mut this.jellyfin;
                                form.with_key = with_key;
                                let (user, secret) = match with_key {
                                    true => ("Username to browse as", "API key"),
                                    false => ("Username", "Password"),
                                };
                                form.user
                                    .update(cx, |input, cx| input.set_placeholder(user, cx));
                                form.secret
                                    .update(cx, |input, cx| input.set_placeholder(secret, cx));
                                cx.notify();
                            }))
                            .child(label)
                    })),
            )
            .children(
                [&form.server, &form.user, &form.secret].map(|input| field(input, black(0.2))),
            )
            .children(
                form.error
                    .clone()
                    .map(|error| small().text_color(gpui::rgb(RED)).child(error)),
            )
            .child(
                button("jellyfin-submit", white(0.8))
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(tone)
                    .text_color(white(1.))
                    .face(14., 500)
                    .hover(|button| button.opacity(0.9))
                    .when(form.busy, |button| {
                        button.opacity(0.5).child(spinner(16., Weight::Bold))
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.connect_jellyfin(cx)))
                    .child(if form.busy {
                        "Connecting…"
                    } else {
                        "Connect"
                    }),
            )
            .child(
                small().text_color(muted).child(
                    "Orion stores the access token your server issues, never your password.",
                ),
            )
    }

    fn vendor(&self, vendor: Vendor, follows: bool, look: &Look, cx: &mut Context<Self>) -> Div {
        let tone = brand(vendor);
        let (connected, active) = {
            let settings = SETTINGS.read();
            let known =
                |config: &AIProviderConfig| config.provider == vendor.id() && config.enabled;
            (
                settings.ai_providers.iter().any(known),
                settings.active_ai_provider.as_deref() == Some(vendor.id()),
            )
        };
        let id = |what: &str| SharedString::from(format!("{what}-{}", vendor.id()));
        let edge = connected.then(|| tone.opacity(if active { 0.31 } else { 0.19 }));
        let muted = look.theme.settings_muted;
        let label = if active { "Active" } else { "Connected" };
        let about = div()
            .child(tiny().opacity(0.7).child(vendor.model_name()))
            .child(status(connected.then_some(label), "Not connected", tone, muted).mt(px(2.)));
        let small_button = |button: Stateful<Div>| {
            button
                .gap(px(4.))
                .px(px(8.))
                .py(px(6.))
                .face(12., 400)
                .line_height(px(16.))
        };
        let head =
            spread()
                .child(named(
                    badge(Icon::Brain, tone, white(1.)),
                    vendor.name(),
                    about,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .when(connected && !active, |buttons| {
                            buttons.child(
                                small_button(edged(id("activate"), white(0.2)))
                                    .hover(|button| button.bg(white(0.1)))
                                    .on_click(move |_, _, _| {
                                        settings::write(|settings| {
                                            settings.active_ai_provider = Some(vendor.id().into())
                                        })
                                    })
                                    .child("Set Active"),
                            )
                        })
                        .when(connected, |buttons| {
                            buttons.child(
                                small_button(dangerous(id("remove")))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_vendor(vendor, cx)
                                    }))
                                    .child(icon(Icon::Trash, 12., Weight::Regular))
                                    .child("Remove"),
                            )
                        }),
                );
        let row = look
            .row(follows, edge)
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(head);
        let input = self
            .keys
            .iter()
            .find(|(owner, _)| *owner == vendor)
            .filter(|_| !connected);
        let Some((_, input)) = input else { return row };
        let checking = self.checking == Some(vendor);
        let ready = !checking && !input.read(cx).value().trim().is_empty();
        row.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .mt(px(8.))
                .child(field(input, black(0.3)).flex_1().min_w_0())
                .child(
                    small_button(button(id("connect"), white(0.8)))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(tone)
                        .text_color(white(1.))
                        .face(12., 500)
                        .map(|button| match ready {
                            true => {
                                button.on_click(cx.listener(move |this, _, _, cx| {
                                    this.connect_vendor(vendor, cx)
                                }))
                            }
                            false => button.opacity(0.5).cursor_not_allowed(),
                        })
                        .child(match checking {
                            true => spinner(14., Weight::Regular),
                            false => icon(Icon::Check, 14., Weight::Regular),
                        })
                        .child(if checking { "Validating..." } else { "Connect" }),
                ),
        )
        .when(self.refused.contains(&vendor), |row| {
            row.child(
                small()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_color(gpui::rgb(RED))
                    .child(icon(Icon::Warning, 12., Weight::Regular))
                    .child("Invalid API key. Please check and try again."),
            )
        })
    }

    pub(super) fn connections(
        &mut self,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let muted = look.theme.settings_muted;
        let connections = CONNECTIONS.get();
        let discord = SETTINGS.read().discord_rpc_enabled;
        let edge = |on: bool, tone: Hsla| on.then(|| tone.opacity(0.31));
        let row = |follows, on, tone| {
            look.row(follows, edge(on, tone))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.))
        };
        let about = |text: &'static str| small().text_color(muted).child(text);
        let white = white(1.);

        let green = color("#1DB954");
        let (spotify, busy) = (self.spotify, self.spotify_busy);
        let spotify_row = row(false, spotify, green)
            .child(named(
                badge(Icon::SpotifyLogo, green, black(1.)),
                "Spotify",
                status(spotify.then_some("Active"), "Not connected", green, muted),
            ))
            .child(
                account_button(
                    "spotify",
                    spotify,
                    busy,
                    (green, black(1.)),
                    Icon::SpotifyLogo,
                    if spotify { "Disconnect" } else { "Connect" },
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    match (busy, spotify) {
                        (true, _) => {}
                        (_, true) => this.leave_spotify(cx),
                        (_, false) => cx.emit(SignIn(Step::Setup)),
                    }
                })),
            );

        let red = color("#FF0000");
        let (signed_in, busy) = (connections.youtube, self.youtube_busy);
        let youtube_row = row(true, signed_in, red)
            .child(named(
                badge(Icon::YoutubeLogo, red, white),
                "YouTube",
                about(match signed_in {
                    true => "Search YouTube and play its audio. Also used for music videos.",
                    false => {
                        "Optional. Search and playback work as a guest; signing in gives higher \
                         request rates, Premium audio and age-restricted videos."
                    }
                }),
            ))
            .child(
                account_button(
                    "youtube",
                    signed_in,
                    busy,
                    (red, white),
                    Icon::YoutubeLogo,
                    if signed_in { "Sign out" } else { "Sign in" },
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !busy {
                        this.switch_youtube(signed_in, cx);
                    }
                })),
            );

        let orange = color("#FF5500");
        let (signed_in, busy) = (connections.soundcloud, self.soundcloud_busy);
        let soundcloud_row = row(true, signed_in, orange)
            .child(named(
                badge(Icon::SoundcloudLogo, orange, white),
                "SoundCloud",
                about(match signed_in {
                    true => {
                        "Search SoundCloud and play its audio, including Go+ and private tracks."
                    }
                    false => {
                        "Optional. Search and playback work as a guest; signing in adds Go+ and \
                         private tracks."
                    }
                }),
            ))
            .child(
                account_button(
                    "soundcloud",
                    signed_in,
                    busy,
                    (orange, white),
                    Icon::SoundcloudLogo,
                    if signed_in { "Sign out" } else { "Sign in" },
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !busy {
                        this.switch_soundcloud(signed_in, cx);
                    }
                })),
            );

        let purple = color("#AA5CC3");
        let server = connections.jellyfin;
        let (connected, open) = (server.is_some(), self.jellyfin.open);
        let busy = connected && self.jellyfin.busy;
        let jellyfin_row = look
            .row(true, edge(connected, purple))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                spread()
                    .gap(px(16.))
                    .child(named(
                        badge(Icon::HardDrives, purple, white),
                        "Jellyfin",
                        small().text_color(muted).truncate().child(match &server {
                            Some(server) => format!("{} on {}", server.user, server.address),
                            None => {
                                "Optional. Play your own library and add its songs to any playlist."
                                    .into()
                            }
                        }),
                    ))
                    .child(
                        account_button(
                            "jellyfin",
                            connected,
                            busy,
                            (purple, white),
                            Icon::HardDrives,
                            match (connected, open) {
                                (true, _) => "Disconnect",
                                (_, true) => "Cancel",
                                _ => "Connect",
                            },
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if connected {
                                if !busy {
                                    this.leave_jellyfin(cx);
                                }
                            } else {
                                this.jellyfin.open = !open;
                                cx.notify();
                            }
                        })),
                    ),
            )
            .when(!connected && open, |row| {
                row.child(self.jellyfin_form(purple, muted, cx))
            });

        let blurple = color("#5865F2");
        let discord_row = row(false, discord, blurple)
            .child(named(
                badge(Icon::DiscordLogo, blurple, white),
                "Discord Status",
                status(
                    discord.then_some("Showing activity"),
                    "Disabled",
                    blurple,
                    muted,
                ),
            ))
            .child(
                look.switch("discord", discord, blurple, window, cx, move |_, _| {
                    settings::write(|settings| settings.discord_rpc_enabled = !discord);
                    discord_rpc::set_discord_rpc(!discord);
                }),
            );

        stack(16.)
            .child(titled(Icon::MusicNote, "Music Provider"))
            .child(small().child("Connect your music streaming accounts to control playback"))
            .children([spotify_row, youtube_row, soundcloud_row, jellyfin_row])
            .child(line(8.))
            .child(titled(Icon::DiscordLogo, "Discord Rich Presence"))
            .child(small().child("Show what you're listening to on your Discord profile"))
            .child(discord_row)
            .child(line(8.))
            .child(titled(Icon::Brain, "AI Provider"))
            .child(small().child("Connect an AI provider to enable the AI DJ feature"))
            .children(
                Vendor::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(at, vendor)| self.vendor(vendor, at > 0, look, cx)),
            )
    }
}
