//! The transport: seek bar, buttons, volume, shuffle and the device to play on.

use crate::host;
use crate::model::clock;
use crate::now::{self, now};
use crate::session::{self, Command};
use crate::settings::{self, SETTINGS, SavedSpotifyDevice};
use crate::shuffle::{self, SHUFFLE};
use crate::spotify::client::{self, Device};
use crate::spotify::{keep_alive, web_playback};
use crate::ui::assets::FONT;
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::paint;
use crate::ui::theme::{Surfaces, black, color, shadow, theme};
use crate::ui::widgets::{
    Face, Phase, Slider, arrow, button, drag_area, fetch, spinner, tabular, tip,
};
use gpui::prelude::*;
use gpui::{
    Anchor, Bounds, Context, CursorStyle, Div, Pixels, Stateful, Task, Window, anchored, canvas,
    deferred, div, point, px, relative,
};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

// Seek bar --------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Bar {
    /// Times above the bar, for the mini player.
    Stacked,
    /// Times on either side.
    Inline,
}

pub struct Playbar {
    kind: Bar,
    dragged: Option<u64>,
}

impl Playbar {
    pub fn new(kind: Bar) -> Self {
        Self {
            kind,
            dragged: None,
        }
    }
}

impl Render for Playbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let now = now();
        let duration = now.duration_ms;
        let position = self.dragged.unwrap_or(now.position_ms).min(duration.max(1));
        let share = if duration > 0 {
            position as f32 / duration as f32
        } else {
            0.
        };
        let stacked = self.kind == Bar::Stacked;
        let time = |ms: u64| {
            let label = tabular(div())
                .flex_none()
                .text_color(theme.bar_time)
                .child(clock(ms));
            match stacked {
                true => label.font_family(FONT).text_size(px(16.)).italic(),
                false => label.face(11., 600).min_w(px(36.)).text_center(),
            }
        };
        let height = if stacked { 8. } else { 5. };
        let this = cx.entity();
        let track = div()
            .id("seek")
            .relative()
            .flex_1()
            .h(px(height))
            .rounded_full()
            .tab_index(0)
            .on_key_down(move |event, _, cx| {
                if let Some(sign) = arrow(event) {
                    let next = position as f32 + sign * 5000.;
                    now::seek(next.clamp(0., duration as f32) as u64);
                    cx.stop_propagation();
                }
            })
            .child(paint::layer(&theme.bar, height / 2.))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .h_full()
                    .w(relative(share))
                    .rounded_full()
                    .when(stacked, |fill| {
                        fill.shadow(vec![shadow(0., 2., 6., black(0.5))])
                    })
                    .child(paint::layer(&theme.bar_fill, height / 2.)),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(share))
                    .top(px(height / 2. - 6.))
                    .ml(px(-4.))
                    .size(px(12.))
                    .rounded_full()
                    .when(!stacked && self.dragged.is_none(), |thumb| {
                        thumb
                            .opacity(0.)
                            .group_hover("playbar", |thumb| thumb.opacity(1.))
                    })
                    .child(paint::layer(&theme.bar_thumb, 6.)),
            )
            // Taller than the bar, which is thin to hit.
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(-4.))
                    .bottom(px(-4.))
                    .child(drag_area(
                        "seek-drag",
                        CursorStyle::PointingHand,
                        move |grab, _, cx| {
                            let ms = (grab.along(0.) * duration as f32) as u64;
                            this.update(cx, |this, _| {
                                this.dragged = (grab.phase != Phase::End).then_some(ms);
                            });
                            if grab.phase == Phase::End && duration > 0 {
                                now::seek(ms);
                            }
                        },
                    )),
            );
        let bar = div().group("playbar").w_full().flex();
        match self.kind {
            Bar::Stacked => bar
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(time(position))
                        .child(time(duration)),
                )
                .child(div().flex().child(track)),
            Bar::Inline => bar
                .items_center()
                .gap(px(10.))
                .child(time(position))
                .child(track)
                .child(time(duration)),
        }
    }
}

// Buttons ----------------------------------------------------------------------------

/// Previous, play and next. `play_height` trims the middle button's area so
/// that the player bar can stay low; `scale` shrinks all of it.
pub fn controls(play_height: f32, scale: f32) -> Div {
    let theme = theme();
    let (rest, lit) = (theme.controls, theme.controls_active);
    let round = |id: &'static str, name: Icon, size: f32| {
        button(id, lit)
            .rounded_full()
            .text_color(rest)
            .hover(move |button| button.text_color(lit))
            .child(icon(name, size * scale, Weight::Fill))
    };
    let (label, middle) = if now().playing {
        ("Pause", Icon::PauseCircle)
    } else {
        ("Play", Icon::PlayCircle)
    };
    div()
        .flex()
        .items_center()
        .child(
            round("previous", Icon::SkipBack, 36.)
                .aria_label("Previous")
                .on_click(|_, _, _| session::send(Command::Previous)),
        )
        .child(
            round("toggle", middle, 40.)
                .aria_label(label)
                .w(px(72. * scale))
                .h(px(play_height * scale))
                .on_click(|_, _, _| now::toggle()),
        )
        .child(
            round("next", Icon::SkipForward, 36.)
                .aria_label("Next")
                // On the last song this goes on with a radio instead of stopping.
                .on_click(|_, _, _| session::send(Command::Next)),
        )
}

/// Spotify's shuffle toggle; accent colour and a dot underneath when on.
pub fn shuffle_button(id: &'static str, on: &Surfaces) -> Stateful<Div> {
    let shuffle = SHUFFLE.get();
    let (text, accent) = (on.text, on.accent);
    button(id, on.text)
        .relative()
        .size(px(34.))
        .rounded_full()
        .text_color(if shuffle.on { on.accent } else { on.muted })
        .when(!shuffle.on, |button| {
            button.hover(move |button| button.text_color(text))
        })
        .map(|button| match shuffle.busy {
            true => button.opacity(0.6).cursor_default(),
            false => button.on_click(|_, _, _| {
                host::spawn(async {
                    if let Err(error) = shuffle::toggle().await {
                        log::warn!("shuffle could not be switched: {error}");
                    }
                });
            }),
        })
        .tooltip(tip(if shuffle.on {
            "Disable shuffle"
        } else {
            "Enable shuffle"
        }))
        .child(icon(Icon::Shuffle, 20., Weight::Bold))
        .when(shuffle.on, |button| {
            button.child(
                div()
                    .absolute()
                    .bottom(px(1.))
                    .left(px(15.))
                    .size(px(4.))
                    .rounded_full()
                    .bg(accent),
            )
        })
}

/// The round buttons at the end of the player bar.
pub fn action(id: &'static str, lit: bool, on: &Surfaces) -> Stateful<Div> {
    let on = *on;
    button(id, on.text)
        .size(px(38.))
        .rounded_full()
        .text_color(if lit { on.text } else { on.muted })
        .when(lit, |button| button.bg(on.strong))
        .hover(move |button| button.bg(on.strong).text_color(on.text))
}

// Volume ------------------------------------------------------------------------------

pub fn volume_icon(volume: f32, low: f32, high: f32) -> Icon {
    if volume <= 0. {
        Icon::SpeakerX
    } else if volume < low {
        Icon::SpeakerNone
    } else if volume < high {
        Icon::SpeakerLow
    } else {
        Icon::SpeakerHigh
    }
}

/// The level the slider stands at: what was saved, unless the music is meant to
/// play on another speaker with a level of its own.
pub async fn current_volume() -> (f32, Option<Device>) {
    let device = client::player_state().await.and_then(|state| state.device);
    let local = web_playback::device_id();
    let settings = settings::read();
    let expects_local = local.is_some()
        && settings
            .spotify_device
            .as_ref()
            .is_none_or(|device| device.local);
    let elsewhere = device
        .as_ref()
        .is_some_and(|device| Some(&device.id) != local.as_ref());
    let reported = device.as_ref().and_then(|device| {
        let level = device.volume_percent?;
        // Orion's own device reports the scaled level it actually plays at.
        Some(if elsewhere {
            level
        } else {
            level / web_playback::output_volume(100.)
        })
    });
    let saved = settings.spotify_volume.map(f32::from);
    let level = if elsewhere && !expects_local {
        reported
    } else {
        saved.or(reported)
    };
    (level.unwrap_or(50.).clamp(0., 100.).round(), device)
}

pub struct Volume {
    level: f32,
    /// What unmuting goes back to.
    before_mute: f32,
    for_device: Option<String>,
    saving: Option<Task<()>>,
}

impl Volume {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let level = SETTINGS.read().spotify_volume.map_or(50., f32::from);
        let mut this = Self {
            level,
            before_mute: if level > 0. { level } else { 50. },
            for_device: None,
            saving: None,
        };
        this.sync(cx);
        this
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        fetch(cx, current_volume(), |this, (level, _), _| {
            this.level = level;
            this.before_mute = if level > 0. { level } else { 50. };
        });
    }

    fn apply(&mut self, level: f32, cx: &mut Context<Self>) {
        self.level = level;
        session::set_volume(level);
        // Kept once the slider rests, not at every step of a drag.
        self.saving = Some(super::widgets::later(
            cx,
            Duration::from_millis(400),
            move |_, _| {
                settings::write(|settings| settings.spotify_volume = Some(level as u8));
            },
        ));
        cx.notify();
    }
}

impl Render for Volume {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on = theme().desktop;
        // Orion's own device registers a second or two after the start; until
        // then the level shown belongs to whatever speaker was active before.
        let device = web_playback::device_id();
        if device.is_some() && device != self.for_device {
            self.sync(cx);
        }
        self.for_device = device;
        let this = cx.entity();
        let width = if window.viewport_size().width <= px(980.) {
            64.
        } else {
            92.
        };
        let muted = self.level <= 0.;
        let slider = |fill| {
            let this = this.clone();
            Slider::new(
                "volume",
                self.level,
                (0., 100.),
                (on.border, fill, on.text),
                { move |level, _, _, cx| this.update(cx, |this, cx| this.apply(level, cx)) },
            )
            .sizes(4., 12.)
            .quiet("volume")
        };
        let held = super::widgets::holds(window, "volume");
        div()
            .group("volume")
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                button("mute", on.text)
                    .size(px(32.))
                    .rounded_full()
                    .text_color(on.muted)
                    .hover(move |button| button.text_color(on.text))
                    .tooltip(tip(if muted { "Unmute" } else { "Mute" }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.level <= 0. {
                            this.apply(this.before_mute, cx);
                        } else {
                            this.before_mute = this.level;
                            this.apply(0., cx);
                        }
                    }))
                    .child(icon(volume_icon(self.level, 34., 67.), 18., Weight::Fill)),
            )
            .child(
                div()
                    .relative()
                    .w(px(width))
                    .h(px(12.))
                    .child(slider(if held { on.accent } else { on.text }))
                    // The filled part takes the accent colour under the pointer.
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(4.))
                            .h(px(4.))
                            .rounded_full()
                            .w(px((12. / 2.) + (width - 12.) * self.level / 100.))
                            .when(muted, |fill| fill.hidden())
                            .opacity(0.)
                            .bg(on.accent)
                            .group_hover("volume", |fill| fill.opacity(1.)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px((width - 12.) * self.level / 100.))
                            .size(px(12.))
                            .rounded_full()
                            .bg(on.text)
                            .opacity(0.)
                            .group_hover("volume", |thumb| thumb.opacity(1.)),
                    ),
            )
    }
}

// Devices ---------------------------------------------------------------------------------

const REFRESH: Duration = Duration::from_secs(15);

pub struct Devices {
    open: bool,
    devices: Vec<Device>,
    loading: bool,
    error: Option<String>,
    switching: Option<String>,
    place: Rc<Cell<Bounds<Pixels>>>,
    refreshing: Option<Task<()>>,
}

impl Devices {
    pub fn new() -> Self {
        Self {
            open: false,
            devices: Vec::new(),
            loading: false,
            error: None,
            switching: None,
            place: Rc::default(),
            refreshing: None,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        fetch(cx, client::devices(), |this, devices, _| {
            this.loading = false;
            match devices {
                Ok(devices) => {
                    this.devices = devices;
                    this.error = None;
                }
                Err(error) => this.error = Some(error),
            }
        });
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        self.refreshing = self.open.then(|| {
            self.refresh(cx);
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(REFRESH).await;
                    if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                        break;
                    }
                }
            })
        });
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.refreshing = None;
        cx.notify();
    }

    fn select(&mut self, device: Device, cx: &mut Context<Self>) {
        self.switching = Some(device.id.clone());
        let id = device.id.clone();
        // Keep playing: the user switched rooms, not stopped listening.
        fetch(
            cx,
            async move { client::transfer_playback(&id, true).await },
            |this, done, cx| {
                this.switching = None;
                match done {
                    Ok(()) => {
                        keep_alive::set_preferred_device(Some(device.id.clone()));
                        // Remembered across restarts; startup hands playback back to it.
                        let local = web_playback::device_id().as_ref() == Some(&device.id);
                        settings::write(|settings| {
                            settings.spotify_device = Some(SavedSpotifyDevice {
                                id: device.id,
                                name: device.name,
                                local,
                            });
                        });
                        this.refresh(cx);
                    }
                    Err(error) => this.error = Some(error),
                }
            },
        );
        cx.notify();
    }

    fn panel(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let on = theme().desktop;
        let own = web_playback::device_id();
        let rows = self.devices.iter().enumerate().map(|(index, device)| {
            let kind = match device.kind.to_lowercase().as_str() {
                "smartphone" => Icon::DeviceMobile,
                "computer" => Icon::DesktopTower,
                "tv" | "castvideo" => Icon::Television,
                "speaker" | "castaudio" => Icon::SpeakerHifi,
                _ => Icon::Monitor,
            };
            let active = device.is_active;
            let here = if own.as_ref() == Some(&device.id) {
                " (this app)"
            } else {
                ""
            };
            let chosen = device.clone();
            button(("device", index), on.text)
                .justify_start()
                .gap(px(10.))
                .w_full()
                .p(px(8.))
                .rounded(px(8.))
                .text_color(if active { on.accent } else { on.muted })
                .when(self.switching.is_none(), |row| {
                    row.hover(move |row| row.bg(on.strong).text_color(on.text))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select(chosen.clone(), cx);
                        }))
                })
                .child(icon(
                    kind,
                    20.,
                    if active {
                        Weight::Fill
                    } else {
                        Weight::Regular
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .face(13., 700)
                                .child(format!("{}{here}", device.name)),
                        )
                        .child(
                            div()
                                .mt(px(2.))
                                .text_size(px(11.))
                                .text_color(on.dim)
                                .child(if active {
                                    "Playing here".into()
                                } else {
                                    device.kind.clone()
                                }),
                        ),
                )
                .when(self.switching.as_ref() == Some(&device.id), |row| {
                    row.child(spinner(16., Weight::Bold))
                })
        });
        let note = |text: String, tone| {
            div()
                .px(px(6.))
                .py(px(8.))
                .text_size(px(12.))
                .text_color(tone)
                .child(text)
        };
        div()
            .id("device-panel")
            .occlude()
            .w(px(288.))
            .flex()
            .flex_col()
            .p(px(12.))
            .border_1()
            .border_color(on.border)
            .rounded(px(on.radius))
            .bg(on.raised)
            .text_color(on.text)
            .shadow(vec![shadow(0., 18., 48., black(0.55))])
            .on_mouse_down_out(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                // The trigger closes it itself.
                if !this.place.get().contains(&event.position) {
                    this.close(cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(6.))
                    .pb(px(10.))
                    .face(13., 700)
                    .child("Connect to a device")
                    .when(self.loading, |head| head.child(spinner(14., Weight::Bold))),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| note(error, color("#d92d4b"))),
            )
            .when(
                self.devices.is_empty() && !self.loading && self.error.is_none(),
                |panel| {
                    let text = "No Spotify devices found. Open Orion playback or start the Spotify \
                            app somewhere.";
                    panel.child(note(text.into(), on.muted))
                },
            )
            .child(
                div()
                    .id("device-list")
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .max_h(px(296.))
                    .overflow_y_scroll()
                    .children(rows),
            )
    }
}

impl Render for Devices {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on = theme().desktop;
        let own = web_playback::device_id();
        let active = self.devices.iter().find(|device| device.is_active);
        let here = active.is_some_and(|device| own.as_ref() == Some(&device.id));
        let title = match active {
            Some(device) => format!("Playing on {}", device.name),
            None => "Choose a device".to_string(),
        };
        let place = self.place.clone();
        let at = point(place.get().right(), place.get().top() - px(12.));
        div()
            .relative()
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if this.open && event.keystroke.key == "escape" {
                    this.close(cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                action("devices", false, &on)
                    .when(here, |trigger| trigger.text_color(on.accent))
                    .tooltip(tip(title))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
                    .child(icon(
                        Icon::Devices,
                        20.,
                        if here { Weight::Fill } else { Weight::Bold },
                    )),
            )
            .child(
                canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .when(self.open, |menu| {
                menu.child(
                    deferred(
                        anchored()
                            .anchor(Anchor::BottomRight)
                            .position(at)
                            .snap_to_window_with_margin(px(12.))
                            .child(self.panel(cx)),
                    )
                    .with_priority(10),
                )
            })
    }
}
