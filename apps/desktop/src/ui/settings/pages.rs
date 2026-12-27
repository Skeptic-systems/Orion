//! The pages about the mini player, the AI DJ and privacy.

use super::{
    Look, RED, SettingsView, dangerous, edged, explained, line, small, spread, stack, titled,
};
use crate::backend::{self, discord_rpc};
use crate::settings::{self, SETTINGS};
use crate::spotify::web_playback;
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::boot::Step;
use crate::ui::shell::SignIn;
use crate::ui::theme::{self, black, color, shadow, white};
use crate::ui::widgets::{Face, button, fetch, spinner};
use crate::ui::{overlay, skins};
use crate::updater::{self, Manual, UPDATER};
use crate::{library, related};
use gpui::prelude::*;
use gpui::{App, Context, Div, Hsla, WeakEntity, Window, div, px};

pub const LAYOUTS: [&str; 6] = [
    "LayoutA", "LayoutB", "LayoutC", "LayoutD", "LayoutE", "LayoutF",
];

pub(super) fn layout(look: &Look) -> Div {
    let current = SETTINGS.read().layout.clone();
    let name = |layout: &str| layout.replace("Layout", "Layout ");
    stack(16.)
        .child(
            spread()
                .child(div().face(14., 500).child("Layout"))
                .child(small().child(format!("Current: {}", name(&current)))),
        )
        .child(
            div()
                .grid()
                .grid_cols(3)
                .gap(px(12.))
                .children(LAYOUTS.map(|layout| {
                    edged(layout, white(0.1))
                        .px(px(12.))
                        .py(px(8.))
                        .bg(match current == layout {
                            true => look.theme.settings_active,
                            false => look.theme.settings_bg,
                        })
                        .on_click(move |_, _, _| {
                            settings::write(|settings| settings.layout = layout.into())
                        })
                        .child(name(layout))
                })),
        )
}

pub(super) fn ai_dj(look: &Look, window: &mut Window, cx: &mut App) -> Div {
    let border = SETTINGS.read().show_ai_queue_border;
    let red: Hsla = color("#fb2c36");
    let steps = [
        "1. Analyzes your last 30 played tracks and top artists using TOON format (saves ~40% \
         tokens)",
        "2. AI generates 5 tracks that flow well with your listening history",
        "3. Tracks are automatically queued and played",
        "4. When 2 tracks remain, the next batch is fetched automatically",
        "5. User preferences are cached for 10 minutes to minimize API calls",
    ];
    stack(16.)
        .child(titled(Icon::Brain, "AI Queue Settings"))
        .child(small().child(
            "Configure the AI DJ auto-queue feature that generates endless playlists based on \
             your listening history.",
        ))
        .child(
            look.card(false)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    stack(4.)
                        .flex_1()
                        .min_w_0()
                        .child(div().face(14., 500).child("Show Token Warning Border"))
                        .child(small().child(
                            "Display a red border around the app when AI Queue is active to \
                             indicate token usage",
                        )),
                )
                .child(look.switch("queue-border", border, red, window, cx, move |_, _| {
                    settings::write(|settings| settings.show_ai_queue_border = !border)
                })),
        )
        .child(line(8.))
        .child(div().face(14., 500).child("How AI Queue Works"))
        .child(stack(8.).children(steps.map(|step| small().child(step))))
        .child(
            small()
                .p(px(12.))
                .rounded(px(8.))
                .bg(gpui::rgba(0xef44441a))
                .border_l_3()
                .border_color(gpui::rgb(0xef4444))
                .child(gpui::StyledText::new(
                    "Note: AI Queue uses your configured AI provider and will consume tokens. The \
                     red border serves as a visual reminder when active.",
                )
                .with_highlights([(
                    0..5,
                    gpui::HighlightStyle {
                        color: Some(gpui::rgb(RED).into()),
                        font_weight: Some(gpui::FontWeight(500.)),
                        ..Default::default()
                    },
                )])),
        )
}

impl SettingsView {
    pub(super) fn privacy(&self, look: &Look, cx: &mut Context<Self>) -> Div {
        let manual = UPDATER.read().manual.clone();
        let checking = manual == Manual::Checking;
        let note = |what: Icon, weight, tone: u32, text: &'static str| {
            small()
                .mt(px(12.))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(gpui::rgb(tone))
                .child(icon(what, 13., weight))
                .child(text)
        };
        let updates = look
            .card(false)
            .child(
                spread()
                    .gap(px(16.))
                    .child(explained(
                        Icon::Download,
                        "Updates",
                        format!(
                            "Aktuelle Version {}. Updates werden signiert und beim Start \
                             automatisch geprüft.",
                            env!("CARGO_PKG_VERSION"),
                        ),
                    ))
                    .child(
                        button("check-updates", look.accent)
                            .gap(px(6.))
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(8.))
                            .bg(look.theme.settings_active)
                            .face(14., 500)
                            .map(|button| match checking {
                                true => button.opacity(0.6).cursor_not_allowed(),
                                false => button.on_click(|_, _, _| updater::check(true)),
                            })
                            .child(match checking {
                                true => spinner(15., Weight::Bold),
                                false => icon(Icon::ArrowClockwise, 15., Weight::Bold),
                            })
                            .child(if checking {
                                "Suche…"
                            } else {
                                "Nach Updates suchen"
                            }),
                    ),
            )
            .children(match manual {
                Manual::UpToDate => Some(note(
                    Icon::Check,
                    Weight::Bold,
                    0x05df72,
                    "Du verwendest bereits die neueste Version.",
                )),
                Manual::Error => Some(note(
                    Icon::Warning,
                    Weight::Fill,
                    RED,
                    "Update-Prüfung fehlgeschlagen. Später erneut versuchen.",
                )),
                _ => None,
            });
        let sent = [
            ("• Display Name", " – Your Spotify username"),
            ("• Currently Playing", " – Track name and artist"),
            (
                "• Recent Tracks",
                " – Last 15 played songs (names and artists)",
            ),
            ("• Top Artists", " – Your most listened artists and genres"),
            ("• Time of Day", " – For contextual recommendations"),
        ];
        let card = if look.desktop { white(0.) } else { black(0.2) };
        let view = cx.weak_entity();
        stack(16.)
            .child(updates)
            .child(line(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon(Icon::GithubLogo, 18., Weight::Fill))
                    .child(
                        button("source", look.accent)
                            .underline()
                            .on_click(|_, _, cx| {
                                cx.open_url("https://github.com/Skeptic-systems/Orion")
                            })
                            .child("View source code"),
                    ),
            )
            .child(
                div()
                    .line_height(px(23.))
                    .child("This app runs locally. No personal data is collected by us."),
            )
            .child(line(4.))
            .child(titled(Icon::Brain, "AI DJ Data Usage"))
            .child(small().child(
                "When using the AI DJ feature, the following data is sent to your configured LLM \
                 provider:",
            ))
            .child(
                stack(6.)
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(card)
                    .border_l_3()
                    .border_color(look.accent)
                    .children(sent.map(|(what, more)| {
                        small()
                            .flex()
                            .child(div().face(12., 500).child(what))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(more.replacen(' ', "\u{a0}", 1)),
                            )
                    })),
            )
            .child(small().child(
                "This data is sent directly to your chosen AI provider (OpenAI, Anthropic, \
                 Google, or Groq). We do not store or process this data ourselves.",
            ))
            .child(line(16.))
            .child(titled(Icon::Trash, "Clear All Data").text_color(gpui::rgb(RED)))
            .child(small().child(
                "Permanently delete all stored data including Spotify tokens, AI API keys, \
                 settings, and custom themes. This action cannot be undone.",
            ))
            .child(
                div().flex().child(
                    dangerous("clear-everything")
                        .gap(px(8.))
                        .px(px(16.))
                        .py(px(10.))
                        .face(14., 500)
                        .on_click(move |_, window, cx| {
                            let view = view.clone();
                            let dialog = cx.new(|_| ClearDialog { view, busy: false });
                            overlay::open_dialog(dialog, window);
                        })
                        .child(icon(Icon::Trash, 16., Weight::Regular))
                        .child("Clear Everything"),
                ),
            )
    }
}

/// Nothing of the account that was signed in may show up for the next one.
pub(super) async fn forget_account() {
    web_playback::disconnect();
    library::forget_account().await;
    related::forget_playlists();
}

struct ClearDialog {
    view: WeakEntity<SettingsView>,
    busy: bool,
}

impl ClearDialog {
    fn clear(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.busy = true;
        let window = window.window_handle().window_id();
        let work = async {
            let cleared = backend::clear_everything().await;
            forget_account().await;
            cleared
        };
        fetch(cx, work, move |this, cleared, cx| {
            this.busy = false;
            settings::reload();
            theme::apply();
            skins::load_background();
            discord_rpc::set_discord_rpc(SETTINGS.read().discord_rpc_enabled);
            match cleared {
                Ok(()) => {
                    let _ = this
                        .view
                        .update(cx, |_, cx| cx.emit(SignIn(Step::Provider)));
                    cx.defer(overlay::close);
                }
                Err(error) => {
                    log::error!("the data could not be cleared: {error}");
                    overlay::toast(error, window, cx);
                }
            }
        });
        cx.notify();
    }
}

impl Render for ClearDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy;
        let choice = |id: &'static str| {
            button(id, white(0.8))
                .flex_1()
                .gap(px(8.))
                .px(px(16.))
                .py(px(10.))
                .rounded(px(8.))
                .when(busy, |button| button.opacity(0.5))
        };
        div()
            .w(px(384.))
            .p(px(24.))
            .rounded(px(16.))
            .bg(gpui::rgba(0x1e1e1ef2))
            .border_1()
            .border_color(white(0.1))
            .shadow(vec![shadow(0., 20., 40., black(0.5))])
            .text_color(white(1.))
            .face(14., 400)
            .line_height(px(20.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .mb(px(16.))
                    .child(
                        div()
                            .p(px(8.))
                            .rounded_full()
                            .bg(gpui::rgba(0xfb2c3633))
                            .text_color(gpui::rgb(RED))
                            .child(icon(Icon::Warning, 24., Weight::Fill)),
                    )
                    .child(
                        div()
                            .face(18., 600)
                            .line_height(px(28.))
                            .child("Clear All Data?"),
                    ),
            )
            .child(div().mb(px(24.)).child(
                "This will permanently delete all your data including Spotify authentication, AI \
                 API keys, settings, and custom themes. You will need to set up the app again.",
            ))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(
                        choice("keep")
                            .border_1()
                            .border_color(white(0.2))
                            .hover(|button| button.bg(white(0.1)))
                            .on_click(move |_, _, cx| {
                                if !busy {
                                    overlay::close(cx);
                                }
                            })
                            .child("Cancel"),
                    )
                    .child(
                        choice("clear")
                            .bg(gpui::rgb(0xfb2c36))
                            .hover(|button| button.bg(gpui::rgb(0xe7000b)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !busy {
                                    this.clear(window, cx);
                                }
                            }))
                            .child(match busy {
                                true => spinner(16., Weight::Regular),
                                false => icon(Icon::Trash, 16., Weight::Regular),
                            })
                            .child(if busy { "Clearing..." } else { "Clear All" }),
                    ),
            )
    }
}
