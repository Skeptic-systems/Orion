//! The AI DJ: a chat that can search and play.

use crate::ai::chat::{self, CHAT, Message};
use crate::ai::queue::{self, QUEUE};
use crate::host;
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::theme::{Surfaces, black, color, theme, white};
use crate::ui::widgets::{Face, button, scroll_area, spinner, tip};
use egpui::text_input::{TextInput, TextInputEvent};
use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt, App, Context, Div, Entity, Hsla, ScrollHandle, SharedString,
    Subscription, Window, div, px, relative,
};
use std::rc::Rc;
use std::time::Duration;

const SUGGESTIONS: [&str; 3] = [
    "Play something based on my recent history",
    "Find me something upbeat",
    "What's playing now?",
];

type Go = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct Dj {
    desktop: bool,
    input: Entity<TextInput>,
    scroll: ScrollHandle,
    /// Messages seen so far; a new one scrolls into view.
    seen: usize,
    leave: Go,
    _input: Subscription,
}

struct Look {
    on: Surfaces,
    bubble: Hsla,
    avatar: Hsla,
    chip: Hsla,
    input: Hsla,
    input_border: Hsla,
    divider: Hsla,
}

impl Dj {
    /// `leave` goes to the settings on the desktop, back to the player in the mini window.
    pub fn new(desktop: bool, leave: Go, window: &mut Window, cx: &mut Context<Self>) -> Self {
        host::spawn(chat::open());
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Ask for music recommendations...")
                .text_size(px(14.))
                .line_height(px(20.))
        });
        let on_input = cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, TextInputEvent::Enter) {
                this.send(cx);
            }
            cx.notify();
        });
        Self {
            desktop,
            input,
            scroll: ScrollHandle::new(),
            seen: 0,
            leave,
            _input: on_input,
        }
    }

    fn look(&self) -> Look {
        let theme = theme();
        if self.desktop {
            let on = theme.desktop;
            let none = black(0.);
            return Look {
                on,
                bubble: on.surface,
                avatar: on.strong,
                chip: none,
                input: none,
                input_border: on.border,
                divider: none,
            };
        }
        Look {
            on: theme.mini,
            bubble: white(0.08),
            avatar: white(0.1),
            chip: white(0.05),
            input: black(0.2),
            input_border: white(0.1),
            divider: theme.settings_border,
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if !text.is_empty() && !CHAT.read().loading {
            self.input.update(cx, |input, cx| input.clear(cx));
            host::spawn(chat::send(text));
        }
    }

    fn title(&self, look: &Look) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon(Icon::Waveform, 24., Weight::Fill).text_color(look.on.accent))
            .child(div().face(16., 600).child("AI DJ"))
    }

    fn back(&self, look: &Look) -> Option<impl IntoElement> {
        let leave = self.leave.clone();
        (!self.desktop).then(|| {
            button("dj-back", look.on.text)
                .size(px(32.))
                .rounded_full()
                .hover(|button| button.bg(white(0.1)))
                .on_click(move |_, window, cx| leave(window, cx))
                .child(icon(Icon::ArrowLeft, 20., Weight::Bold))
        })
    }

    fn unconfigured(&self, look: &Look) -> Div {
        let theme = theme();
        let on = look.on;
        let leave = self.leave.clone();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap(px(16.))
            .p(px(32.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.settings_border)
            .bg(theme.settings_bg)
            .text_center()
            .child(icon(Icon::Robot, 64., Weight::Duotone).text_color(on.muted))
            .child(div().face(18., 500).child("AI DJ Not Configured"))
            .child(div().max_w(px(384.)).face(14., 400).line_height(px(20.)).child(
                "To use the AI DJ, you need to connect an AI provider first. Go to Settings → \
                 Connections and add an API key for OpenAI, Anthropic, Google AI, or Groq.",
            ))
            .child(
                button("dj-settings", on.text)
                    .mt(px(8.))
                    .px(px(16.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(on.accent)
                    .text_color(gpui::black())
                    .face(14., 500)
                    .line_height(px(20.))
                    .hover(|button| button.opacity(0.9))
                    .on_click(move |_, window, cx| leave(window, cx))
                    .child(if self.desktop { "Open Settings" } else { "Go to Settings" }),
            )
    }

    fn message(&self, message: &Message, look: &Look) -> Div {
        let on = look.on;
        let (user, corner) = (message.from_user, px(18.));
        let bubble = div()
            .px(px(16.))
            .py(px(10.))
            .face(14., 400)
            .line_height(relative(1.625))
            .rounded(corner)
            .map(|bubble| match user {
                true => bubble
                    .rounded_tr(px(4.))
                    .bg(on.accent)
                    .text_color(gpui::black()),
                false => bubble
                    .rounded_tl(px(4.))
                    .bg(look.bubble)
                    .text_color(on.text),
            })
            .child(message.text.clone());
        let used = message.used.iter().filter_map(|tool| {
            let text = match tool.as_str() {
                "playTrack" => "Now playing",
                "searchTracks" => "Searched tracks",
                "getRecentlyPlayed" => "Checked history",
                "getCurrentTrack" => "Checked current track",
                "startAIQueueWithMood" => "Started AI Queue",
                "stopAIQueuePlayback" => "Stopped AI Queue",
                "getAIQueueStatus" => "Checked queue status",
                _ => return None,
            };
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(look.chip)
                    .text_color(on.muted)
                    .face(12., 400)
                    .line_height(px(16.))
                    .child(icon(Icon::MusicNote, 12., Weight::Fill))
                    .child(text),
            )
        });
        div()
            .flex()
            .gap(px(12.))
            .when(user, |row| row.flex_row_reverse())
            .child(self.face(user, look))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .max_w(relative(0.8))
                    .map(|copy| {
                        if user {
                            copy.items_end()
                        } else {
                            copy.items_start()
                        }
                    })
                    .child(bubble)
                    .when(!message.used.is_empty(), |copy| {
                        copy.child(
                            div()
                                .mt(px(8.))
                                .flex()
                                .flex_col()
                                .items_start()
                                .gap(px(4.))
                                .children(used),
                        )
                    })
                    .child(
                        div()
                            .mt(px(4.))
                            .face(12., 400)
                            .line_height(px(16.))
                            .text_color(on.muted)
                            .child(message.at.format("%H:%M").to_string()),
                    ),
            )
    }

    fn face(&self, user: bool, look: &Look) -> Div {
        div()
            .flex()
            .flex_none()
            .size(px(32.))
            .items_center()
            .justify_center()
            .rounded_full()
            .map(|face| match user {
                true => face
                    .bg(look.avatar)
                    .child(icon(Icon::User, 18., Weight::Fill)),
                false => face
                    .bg(look.on.accent)
                    .text_color(gpui::black())
                    .child(icon(Icon::Robot, 18., Weight::Fill)),
            })
    }

    fn queue_button(&self, look: &Look) -> impl IntoElement + use<> {
        let (active, loading) = {
            let queue = QUEUE.read();
            (queue.active, queue.loading)
        };
        button("ai-queue", look.on.text)
            .gap(px(8.))
            .px(px(12.))
            .py(px(6.))
            .rounded(px(8.))
            .border_1()
            .face(12., 500)
            .line_height(px(16.))
            .map(|button| match active {
                true => button
                    .bg(gpui::rgba(0xfb2c3633))
                    .border_color(gpui::rgba(0xfb2c3680))
                    .text_color(color("#ff6467"))
                    .hover(|button| button.bg(gpui::rgba(0xfb2c364d))),
                false => button
                    .bg(look.bubble)
                    .border_color(look.input_border)
                    .hover(|button| button.opacity(0.9)),
            })
            .when(!loading, |button| {
                button.on_click(move |_, _, _| match active {
                    true => queue::stop(),
                    // What goes wrong is shown from the queue's state.
                    false => host::spawn(queue::start(None)),
                })
            })
            .tooltip(tip(if active {
                "Stop AI Queue"
            } else {
                "Start AI Queue (auto-generates playlist)"
            }))
            .child(match (loading, active) {
                (true, _) => spinner(14., Weight::Regular),
                (_, true) => icon(Icon::Stop, 14., Weight::Fill),
                _ => icon(Icon::Queue, 14., Weight::Fill),
            })
            .child(if active { "Stop Queue" } else { "AI Queue" })
    }

    fn queue_box(&self) -> Option<Div> {
        let queue = QUEUE.read();
        if !queue.active || queue.tracks.is_empty() {
            return None;
        }
        let red = color("#dc2626");
        let next = queue.tracks.get(queue.current + 1).map_or_else(
            || "Loading more tracks...".to_string(),
            |track| format!("Next: {} - {}", track.name, track.artists),
        );
        let remaining = queue.tracks.len().saturating_sub(queue.current);
        Some(
            div()
                .mx(px(16.))
                .mb(px(8.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(gpui::rgba(0x7f1d1d26))
                .border_l(px(3.))
                .border_color(color("#7f1d1d"))
                .face(12., 400)
                .line_height(px(16.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .mb(px(4.))
                        .child(icon(Icon::Queue, 12., Weight::Fill).text_color(red))
                        .child(
                            div()
                                .face(12., 500)
                                .text_color(red)
                                .child("AI Queue Active"),
                        )
                        .child(format!("• {remaining} remaining")),
                )
                .child(div().truncate().child(next)),
        )
    }

    fn composer(&mut self, look: &Look, loading: bool, cx: &mut Context<Self>) -> Div {
        let on = look.on;
        let blank = self.input.read(cx).value().trim().is_empty();
        self.input.update(cx, |input, cx| {
            input.set_placeholder_color(on.text.opacity(0.5));
            input.set_disabled(loading, cx);
        });
        let send = button("dj-send", on.text)
            .size(px(40.))
            .rounded(px(12.))
            .bg(on.accent)
            .text_color(gpui::black())
            .map(|send| match loading || blank {
                true => send.opacity(0.5).cursor_not_allowed(),
                false => send
                    .hover(|send| send.opacity(0.9))
                    .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
            })
            .child(match loading {
                true => spinner(20., Weight::Regular),
                false => icon(Icon::PaperPlaneRight, 20., Weight::Fill),
            });
        let suggestions = SUGGESTIONS.iter().enumerate().map(|(index, text)| {
            button(("suggestion", index), on.text)
                .px(px(12.))
                .py(px(6.))
                .rounded_full()
                .border_1()
                .border_color(look.input_border)
                .text_color(on.muted)
                .face(12., 400)
                .line_height(px(16.))
                .when(!loading, |chip| {
                    chip.hover(|chip| chip.bg(white(0.1))).on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.input.update(cx, |input, cx| {
                                input.set_value(*text, cx);
                                input.focus(window, cx);
                            });
                            cx.notify();
                        },
                    ))
                })
                .child(*text)
        });
        div()
            .flex_none()
            .p(px(12.))
            .border_t_1()
            .border_color(look.divider)
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(16.))
                            .py(px(10.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(look.input_border)
                            .bg(look.input)
                            .text_color(on.text)
                            .child(self.input.clone()),
                    )
                    .child(send),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .mt(px(8.))
                    .children(suggestions),
            )
    }
}

/// Three dots hopping one after another, `bounce` in Tailwind's terms.
pub fn dots(size: f32, tone: Hsla, stagger: f32) -> Div {
    div().flex().items_center().children((0..3).map(|index| {
        let dot = div()
            .relative()
            .size(px(size))
            .rounded_full()
            .bg(tone)
            .mr(px(4.));
        dot.with_animation(
            SharedString::from(format!("dot-{index}")),
            Animation::new(Duration::from_secs(1)).repeat(),
            move |dot, at| {
                let at = (at - index as f32 * stagger).rem_euclid(1.);
                // A quarter of its height up at either end, resting in the middle.
                let fall = (2. * at - 1.).abs();
                dot.top(px(-size * 0.25 * fall * fall))
            },
        )
    }))
}

impl Render for Dj {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.look();
        let on = look.on;
        let (configured, messages, loading, error) = {
            let chat = CHAT.read();
            (
                chat.configured,
                chat.messages.clone(),
                chat.loading,
                chat.error.clone(),
            )
        };
        let view = div()
            .size_full()
            .flex()
            .flex_col()
            .p(px(16.))
            .text_color(on.text);
        let configured = match configured {
            None => {
                return view
                    .items_center()
                    .justify_center()
                    .child(spinner(32., Weight::Regular).text_color(on.accent));
            }
            Some(configured) => configured,
        };
        if !configured {
            let head = div()
                .flex()
                .items_center()
                .justify_between()
                .mb(px(16.))
                .child(self.title(&look))
                .children(self.back(&look));
            return view.child(head).child(self.unconfigured(&look));
        }
        let count = messages.len() + usize::from(loading);
        if count != self.seen {
            let near = self.scroll.max_offset().y + self.scroll.offset().y < px(50.);
            // One's own message always comes into view.
            if near || messages.last().is_some_and(|message| message.from_user) {
                self.scroll.scroll_to_bottom();
            }
            self.seen = count;
        }
        let head = div()
            .flex()
            .items_center()
            .justify_between()
            .mb(px(12.))
            .child(self.title(&look))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(self.queue_button(&look))
                    .children(self.back(&look)),
            );
        let waiting = loading.then(|| {
            div()
                .flex()
                .gap(px(12.))
                .child(self.face(false, &look))
                .child(
                    div()
                        .px(px(16.))
                        .py(px(12.))
                        .rounded(px(18.))
                        .rounded_tl(px(4.))
                        .bg(look.bubble)
                        .child(dots(8., on.accent, 0.15)),
                )
        });
        let rows: Vec<Div> = messages
            .iter()
            .map(|message| self.message(message, &look))
            .chain(waiting)
            .collect();
        let fault = |text: String| {
            div()
                .mx(px(16.))
                .mb(px(8.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(gpui::rgba(0xef444433))
                .text_color(color("#ef4444"))
                .face(14., 400)
                .line_height(px(20.))
                .child(text)
        };
        let queue_error = QUEUE.read().error.clone();
        let theme = theme();
        let scroll = self.scroll.clone();
        view.child(head).child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .when(!self.desktop, |panel| {
                    panel
                        .rounded(px(12.))
                        .border_1()
                        .border_color(theme.settings_border)
                        .bg(theme.settings_bg)
                })
                .child(
                    scroll_area("dj-messages", &scroll, window, cx, |area| {
                        area.p(px(16.))
                            .flex()
                            .flex_col()
                            .gap(px(16.))
                            .children(rows.into_iter().map(|row| row.flex_none()))
                    })
                    .flex_1(),
                )
                .children(error.map(fault))
                .children(queue_error.map(|error| fault(format!("Queue Error: {error}"))))
                .children(self.queue_box())
                .child(self.composer(&look, loading, cx)),
        )
    }
}
