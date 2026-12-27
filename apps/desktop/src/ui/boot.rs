//! Signing in to Spotify, shown until somebody is.

use crate::backend::spotify_auth;
use crate::host::{self, AppHandle};
use crate::settings;
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::dj::dots;
use crate::ui::theme::{black, color, white};
use crate::ui::widgets::{Face, button, fetch, later, scroll_area};
use egpui::motion::{self, Easing, Tween};
use egpui::text_input::{TextInput, TextInputEvent};
use gpui::prelude::*;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, EventEmitter, FontWeight, ScrollHandle,
    Subscription, Task, WeakEntity, Window, div, px,
};
use std::time::Duration;

const MONO: &str = if cfg!(windows) { "Consolas" } else { "Menlo" };

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Provider,
    Setup,
    Connecting,
    Complete,
}

pub struct Boot {
    step: Step,
    input: Entity<TextInput>,
    error: Option<String>,
    copied: Option<Task<()>>,
    done: Option<Task<()>>,
    scroll: ScrollHandle,
    _input: Subscription,
}

/// Somebody is signed in.
pub struct SignedIn;

impl EventEmitter<SignedIn> for Boot {}

impl Boot {
    /// `again` when the user asked to sign in anew.
    pub fn new(step: Step, again: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("e.g. 4f8b2c1a9d3e4f5a6b7c8d9e0f1a2b3c")
                .text_size(px(14.))
                .line_height(px(20.))
                .font_family(MONO)
        });
        let on_input = cx.subscribe(&input, |this, _, event, cx| match event {
            TextInputEvent::Enter => this.submit(cx),
            _ => cx.notify(),
        });
        let weak = cx.weak_entity();
        listen("oauth-success", weak.clone(), |this, _, cx| {
            this.step = Step::Complete;
            this.done = Some(later(cx, Duration::from_millis(500), |_, cx| {
                cx.emit(SignedIn)
            }));
        });
        listen("oauth-failed", weak, |this, payload, _| {
            let error = payload["error"].as_str().filter(|error| !error.is_empty());
            this.error = Some(
                error
                    .unwrap_or("Authentication failed. Please try again.")
                    .to_string(),
            );
            this.step = Step::Provider;
        });
        if !again {
            fetch(cx, spotify_auth::has_valid_tokens(), |_, valid, cx| {
                if valid {
                    cx.emit(SignedIn);
                }
            });
        }
        // With the Client ID known there is nothing to set up.
        if step == Step::Setup {
            fetch(
                cx,
                spotify_auth::needs_spotify_setup(),
                |this, needs, cx| {
                    if !needs {
                        this.connect(Step::Setup, cx);
                    }
                },
            );
        }
        Self {
            step,
            input,
            error: None,
            copied: None,
            done: None,
            scroll: ScrollHandle::new(),
            _input: on_input,
        }
    }

    /// `otherwise` is where to go when it cannot even start.
    fn connect(&mut self, otherwise: Step, cx: &mut Context<Self>) {
        self.step = Step::Connecting;
        self.error = None;
        fetch(
            cx,
            spotify_auth::start_oauth_flow(AppHandle),
            move |this, started, _| {
                if let Err(error) = started {
                    this.error = Some(error);
                    this.step = otherwise;
                }
            },
        );
        cx.notify();
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        fetch(
            cx,
            spotify_auth::needs_spotify_setup(),
            |this, needs, cx| match needs {
                true => this.step = Step::Setup,
                false => this.connect(Step::Provider, cx),
            },
        );
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let id = self.input.read(cx).value().trim().to_string();
        cx.notify();
        if id.len() != 32 || !id.chars().all(|digit| digit.is_ascii_hexdigit()) {
            let text = "Please enter the 32-character Client ID from your Spotify Developer \
                        Dashboard";
            self.error = Some(text.into());
            return;
        }
        self.error = None;
        fetch(
            cx,
            spotify_auth::save_spotify_client_id(id),
            |this, saved, cx| match saved {
                Ok(()) => this.connect(Step::Provider, cx),
                Err(error) => this.error = Some(format!("Failed to save Client ID: {error}")),
            },
        );
    }

    fn fault(&self) -> Option<Div> {
        self.error.clone().map(|error| {
            div()
                .px(px(16.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(gpui::rgba(0xfb2c361a))
                .text_color(color("#ff6467"))
                .face(14., 400)
                .line_height(px(20.))
                .text_center()
                .child(error)
        })
    }

    fn provider(&self, cx: &mut Context<Self>) -> Div {
        column()
            .max_w(px(448.))
            .w_full()
            .child(heading("Connect Spotify", 24., 32.).child(quiet(
                "Orion is a Spotify client. Sign in to control playback.",
            )))
            .child(
                button("choose-spotify", white(1.))
                    .justify_start()
                    .gap(px(16.))
                    .p(px(16.))
                    .w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(white(0.1))
                    .hover(|card| card.border_color(white(0.3)).bg(white(0.05)))
                    .on_click(cx.listener(|this, _, _, cx| this.choose(cx)))
                    .child(logo(48., 28., 8.))
                    .child(
                        div()
                            .flex_1()
                            .child(div().face(16., 500).child("Spotify"))
                            .child(
                                div()
                                    .face(12., 400)
                                    .line_height(px(16.))
                                    .text_color(white(0.4))
                                    .child("Music provider"),
                            ),
                    )
                    .child(div().text_color(white(0.4)).child("→")),
            )
            .children(self.fault())
    }

    fn setup(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let green = color("#1DB954");
        let number = |number: &'static str| {
            div()
                .flex()
                .flex_none()
                .size(px(20.))
                .mt(px(2.))
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(green.opacity(0.2))
                .text_color(green)
                .face(12., 700)
                .child(number)
        };
        let step = |at: &'static str| {
            div()
                .flex()
                .gap(px(12.))
                .face(14., 400)
                .line_height(px(20.))
                .text_color(white(0.7))
                .child(number(at))
        };
        let words = |text: &'static str| {
            text.split_inclusive(' ')
                .map(|word| div().child(word.replace(' ', "\u{a0}")))
        };
        let uris = spotify_auth::get_spotify_redirect_uris();
        let copy = uris.join("\n");
        let focused = self.input.read(cx).is_focused(window);
        self.input
            .update(cx, |input, _| input.set_placeholder_color(white(0.3)));
        let input = self.input.clone();
        let list = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                step("1").child(
                    div()
                        .flex()
                        .flex_wrap()
                        .flex_1()
                        .min_w_0()
                        .children(words("Open the "))
                        .child(
                            div()
                                .id("dashboard")
                                .cursor_pointer()
                                .text_color(green)
                                .hover(|link| link.underline())
                                .on_click(|_, _, cx| {
                                    cx.open_url("https://developer.spotify.com/dashboard")
                                })
                                .child("Spotify Developer Dashboard"),
                        )
                        .children(words(" and create an app (any name).")),
                ),
            )
            .child(
                step("2").child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .children(words("In the app settings, add these exact "))
                                .child(div().text_color(white(1.)).child("Redirect URIs"))
                                .children(words(" and save:")),
                        )
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .gap(px(8.))
                                .mt(px(8.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .flex_1()
                                        .min_w_0()
                                        .px(px(12.))
                                        .py(px(8.))
                                        .rounded(px(8.))
                                        .border_1()
                                        .border_color(white(0.1))
                                        .bg(black(0.4))
                                        .text_color(white(0.9))
                                        .font_family(MONO)
                                        .face(12., 400)
                                        .line_height(px(16.))
                                        .children(
                                            uris.into_iter().map(|uri| div().truncate().child(uri)),
                                        ),
                                )
                                .child(
                                    button("copy-uris", white(1.))
                                        .px(px(12.))
                                        .py(px(8.))
                                        .rounded(px(8.))
                                        .border_1()
                                        .border_color(white(0.1))
                                        .face(12., 500)
                                        .line_height(px(16.))
                                        .hover(|button| button.bg(white(0.1)))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let text = ClipboardItem::new_string(copy.clone());
                                            cx.write_to_clipboard(text);
                                            let wait = Duration::from_millis(1500);
                                            this.copied =
                                                Some(later(cx, wait, |this, _| this.copied = None));
                                            cx.notify();
                                        }))
                                        .child(if self.copied.is_some() {
                                            "Copied!"
                                        } else {
                                            "Copy"
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .mt(px(4.))
                                .face(12., 400)
                                .line_height(px(16.))
                                .text_color(white(0.4))
                                .child(
                                    "Add all of them. Orion uses the first free port, so old \
                                     login attempts cannot block Spotify auth.",
                                ),
                        ),
                ),
            );
        let field = div()
            .pt(px(4.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .mb(px(6.))
                    .face(12., 400)
                    .line_height(px(16.))
                    .text_color(white(0.5))
                    .children(words("Then paste your "))
                    .child(div().text_color(white(0.8)).child("Client ID"))
                    .children(words(" (from the app's settings page)")),
            )
            .child(
                div()
                    .id("client-id")
                    .w_full()
                    .px(px(16.))
                    .py(px(12.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(if focused {
                        green.opacity(0.5)
                    } else {
                        white(0.1)
                    })
                    .bg(white(0.05))
                    .cursor_text()
                    .on_click(move |_, window, cx| {
                        input.update(cx, |input, cx| input.focus(window, cx));
                    })
                    .child(self.input.clone()),
            );
        column()
            .max_w(px(448.))
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(logo(64., 36., 16.).mb(px(16.)))
                    .child(
                        heading("Spotify Setup", 20., 28.)
                            .child(quiet("Two quick steps and you're in")),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(list)
                    .child(field)
                    .child(
                        button("connect", white(1.))
                            .w_full()
                            .py(px(12.))
                            .rounded(px(12.))
                            .bg(green)
                            .text_color(black(1.))
                            .font_weight(FontWeight(500.))
                            .hover(|button| button.opacity(0.9))
                            .on_click(cx.listener(|this, _, _, cx| this.submit(cx)))
                            .child("Connect to Spotify"),
                    )
                    .child(
                        button("setup-back", white(1.))
                            .w_full()
                            .py(px(8.))
                            .face(14., 400)
                            .line_height(px(20.))
                            .text_color(white(0.5))
                            .hover(|button| button.text_color(white(0.7)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step = Step::Provider;
                                this.error = None;
                                this.input.update(cx, |input, cx| input.clear(cx));
                                cx.notify();
                            }))
                            .child("← Back"),
                    ),
            )
            .children(self.fault())
    }

    fn connecting(&self, cx: &mut Context<Self>) -> Div {
        column()
            .child(pulse(logo(80., 44., 16.)))
            .child(
                heading("Connecting to Spotify", 20., 28.)
                    .child(quiet("Please complete the login in your browser")),
            )
            .child(dots(8., white(0.5), 0.15))
            .child(
                button("cancel", white(1.))
                    .mt(px(8.))
                    .px(px(16.))
                    .py(px(8.))
                    .face(14., 400)
                    .line_height(px(20.))
                    .text_color(white(0.5))
                    .hover(|button| button.text_color(white(0.8)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        host::spawn(spotify_auth::cancel_oauth_flow());
                        this.error = None;
                        this.step = Step::Provider;
                        cx.notify();
                    }))
                    .child("Cancel"),
            )
            .child(
                div()
                    .max_w(px(320.))
                    .face(12., 400)
                    .line_height(px(16.))
                    .text_center()
                    .text_color(white(0.3))
                    .child(
                        "Seeing a \"redirect_uri not matching\" error in your browser? Cancel and \
                         make sure the Redirect URI is added to your Spotify app.",
                    ),
            )
    }
}

/// Passes an event of the backend on to the view, for as long as it is there.
pub fn listen<V: 'static>(
    name: &'static str,
    view: WeakEntity<V>,
    then: fn(&mut V, serde_json::Value, &mut Context<V>),
) {
    host::listen_while(name, move |payload| {
        let watched = view.clone();
        crate::state::on_ui(move |cx| {
            let _ = watched.update(cx, |view, cx| {
                then(view, payload, cx);
                cx.notify();
            });
        });
        view.is_upgradable()
    });
}

fn column() -> Div {
    div().flex().flex_col().items_center().gap(px(24.))
}

fn heading(text: &'static str, size: f32, line: f32) -> Div {
    div().text_center().child(
        div()
            .mb(px(8.))
            .face(size, 700)
            .line_height(px(line))
            .child(text),
    )
}

fn quiet(text: &'static str) -> Div {
    div()
        .face(14., 400)
        .line_height(px(20.))
        .text_color(white(0.6))
        .child(text)
}

fn logo(edge: f32, mark: f32, radius: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .size(px(edge))
        .items_center()
        .justify_center()
        .rounded(px(radius))
        .bg(color("#1DB954"))
        .text_color(black(1.))
        .child(icon(Icon::SpotifyLogo, mark, Weight::Fill))
}

fn pulse(mark: Div) -> impl IntoElement {
    use gpui::{Animation, AnimationExt};
    let breath = Animation::new(Duration::from_secs(2)).repeat();
    mark.with_animation("pulse", breath, |mark, at| {
        mark.opacity(0.75 + 0.25 * (at * std::f32::consts::TAU).cos())
    })
}

impl Render for Boot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, body) = match self.step {
            Step::Provider => ("boot-provider", self.provider(cx)),
            Step::Setup => ("boot-setup", self.setup(window, cx)),
            Step::Connecting => ("boot-connecting", self.connecting(cx)),
            Step::Complete => (
                "boot-complete",
                column()
                    .gap(px(16.))
                    .child(logo(80., 44., 16.))
                    .child(heading("Connected!", 20., 28.).child(quiet("Starting Orion..."))),
            ),
        };
        let come = Tween::new(0.3, Easing::CubicBezier(0., 0., 0.58, 1.));
        let there = motion::animate_from(window, cx, name, 0., 1., come);
        let body: AnyElement = body
            .relative()
            .top(px(10. * (1. - there)))
            .opacity(there)
            .into_any_element();
        let height = self.scroll.bounds().size.height;
        let scroll = self.scroll.clone();
        scroll_area("boot", &scroll, window, cx, |area| {
            area.child(
                div()
                    .min_h(height)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .p(px(24.))
                    .child(body),
            )
        })
        .size_full()
        .bg(black(0.6))
        .text_color(white(1.))
    }
}

/// Remembers that somebody got through.
pub fn finish() {
    settings::write(|settings| {
        settings.first_boot_done = true;
        settings.active_music_provider = Some("spotify".into());
    });
    host::spawn(spotify_auth::set_music_provider("spotify".into()));
}
