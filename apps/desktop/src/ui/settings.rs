//! The settings, as a page of the main window and as a view of the mini player.

mod connections;
mod pages;
mod themes;

use crate::ai::client::Vendor;
use crate::backend::custom_themes::CustomTheme;
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::equalizer::equalizer;
use crate::ui::shell::SignIn;
use crate::ui::sticky::sticky;
use crate::ui::theme::{Surfaces, Theme, black, color, theme, white};
use crate::ui::widgets::{Face, Slider, button, scroll_area};
use connections::JellyfinForm;
use egpui::motion::{Easing, Tween, animate, animate_from};
use egpui::text::TrackedText;
use egpui::text_input::TextInput;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, Hsla, ScrollHandle, SharedString,
    Stateful, Subscription, Window, div, px,
};
use std::rc::Rc;
use std::sync::Arc;

const RED: u32 = 0xff6467;
const MONO: &str = if cfg!(windows) { "Consolas" } else { "Menlo" };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Appearance,
    Layout,
    ThemeStudio,
    Connections,
    Equalizer,
    AiDj,
    Privacy,
}

impl Page {
    /// The size of the mini player is picked where it can be seen, and the
    /// main window has the equalizer in its sidebar.
    const ALL: [(Self, &'static str, Icon, bool); 7] = [
        (Self::Appearance, "Appearance", Icon::GearSix, false),
        (Self::Layout, "Mini player", Icon::SquaresFour, true),
        (Self::ThemeStudio, "Theme Studio", Icon::PaintBrush, false),
        (Self::Connections, "Connections", Icon::Link, false),
        (Self::Equalizer, "Equalizer", Icon::Equalizer, true),
        (Self::AiDj, "AI DJ", Icon::Brain, false),
        (Self::Privacy, "Privacy", Icon::ShieldCheck, false),
    ];
}

type Leave = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct SettingsView {
    page: Page,
    desktop: bool,
    /// The main window's page, or the mini player's right pane.
    scroll: ScrollHandle,
    /// How far below the window's edge the list of pages stops.
    pub inset: f32,
    leave: Option<Leave>,

    spotify: bool,
    spotify_busy: bool,
    youtube_busy: bool,
    soundcloud_busy: bool,
    jellyfin: JellyfinForm,
    keys: Vec<(Vendor, Entity<TextInput>)>,
    checking: Option<Vendor>,
    refused: Vec<Vendor>,

    themes: Vec<CustomTheme>,
    editor: Entity<TextInput>,
    checked: Option<Result<(), String>>,
    saved: Option<Result<(), String>>,
    image_busy: bool,
    image_error: Option<String>,
    _inputs: Vec<Subscription>,
}

impl EventEmitter<SignIn> for SettingsView {}

/// What the parts of a page are painted with.
struct Look {
    desktop: bool,
    theme: Arc<Theme>,
    accent: Hsla,
}

impl Look {
    /// A titled section: framed in the mini player, flat in the main window,
    /// where a line parts it from a section right above.
    fn card(&self, follows: bool) -> Div {
        let card = div().w_full().py(px(16.));
        if !self.desktop {
            return card
                .px(px(16.))
                .rounded(px(12.))
                .border_1()
                .border_color(white(0.1))
                .bg(black(0.2));
        }
        let line = if follows {
            self.theme.desktop.border
        } else {
            white(0.)
        };
        card.border_t_1().border_color(line)
    }

    /// The same for an account, edged in its colour when it is connected.
    fn row(&self, follows: bool, edge: Option<Hsla>) -> Div {
        let row = self.card(follows);
        match edge {
            Some(edge) if !self.desktop => row.border_color(edge),
            _ => row,
        }
    }

    fn switch(
        &self,
        id: &'static str,
        on: bool,
        tone: Hsla,
        window: &mut Window,
        cx: &mut App,
        flip: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let slide = Tween::new(0.2, Easing::CSS_EASE);
        let at = animate(window, cx, id, if on { 1. } else { 0. }, slide);
        button(id, self.accent)
            .relative()
            .w(px(40.))
            .h(px(20.))
            .rounded_full()
            .bg(if on { tone } else { white(0.2) })
            .on_click(move |_, window, cx| flip(window, cx))
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(px(2. + 20. * at))
                    .size(px(16.))
                    .rounded_full()
                    .bg(white(1.)),
            )
    }

    fn slider(
        &self,
        id: &'static str,
        value: f32,
        range: (f32, f32),
        change: impl Fn(f32, bool, &mut App) + 'static,
    ) -> Slider {
        let colors = (white(0.16), self.accent, self.accent);
        Slider::new(id, value, range, colors, move |value, done, _, cx| {
            change(value, done, cx)
        })
        .thumb_border(white(0.9))
    }
}

fn small() -> Div {
    div().face(12., 400).line_height(px(16.))
}

fn tiny() -> Div {
    div().face(10., 400).line_height(px(15.))
}

fn stack(gap: f32) -> Div {
    div().flex().flex_col().gap(px(gap))
}

fn spread() -> Div {
    div().flex().items_center().justify_between()
}

fn line(margin: f32) -> Div {
    div().h(px(1.)).flex_none().my(px(margin)).bg(white(0.1))
}

/// A heading of the size of the text, with an icon.
fn titled(what: Icon, text: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .face(14., 500)
        .child(icon(what, 18., Weight::Fill))
        .child(text)
}

/// An icon beside a title with an explanation under it.
fn explained(what: Icon, title: &'static str, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(8.))
        .child(icon(what, 18., Weight::Fill))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().face(14., 500).child(title))
                .child(small().mt(px(4.)).child(text.into())),
        )
}

/// A button with a thin edge.
fn edged(id: impl Into<gpui::ElementId>, edge: Hsla) -> Stateful<Div> {
    button(id, white(0.6))
        .rounded(px(8.))
        .border_1()
        .border_color(edge)
}

fn dangerous(id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    edged(id, gpui::rgba(0xfb2c364d).into())
        .text_color(gpui::rgb(RED))
        .hover(|button| button.bg(gpui::rgba(0xfb2c3633)))
}

/// The text field all forms here use.
fn field(input: &Entity<TextInput>, background: Hsla) -> Div {
    div()
        .px(px(12.))
        .py(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(white(0.1))
        .bg(background)
        .cursor_text()
        .child(input.clone())
}

impl SettingsView {
    pub fn new(
        desktop: bool,
        scroll: ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut inputs = Vec::new();
        let keys = Vendor::ALL
            .into_iter()
            .map(|vendor| {
                (
                    vendor,
                    connections::key_input(vendor, &mut inputs, window, cx),
                )
            })
            .collect();
        let jellyfin = JellyfinForm::new(&mut inputs, window, cx);
        let editor = themes::editor(&mut inputs, window, cx);
        let mut this = Self {
            page: Page::Appearance,
            desktop,
            scroll,
            inset: 0.,
            leave: None,
            spotify: false,
            spotify_busy: false,
            youtube_busy: false,
            soundcloud_busy: false,
            jellyfin,
            keys,
            checking: None,
            refused: Vec::new(),
            themes: themes::saved(),
            editor,
            checked: None,
            saved: None,
            image_busy: false,
            image_error: None,
            _inputs: inputs,
        };
        this.watch_connections(cx);
        this
    }

    /// For the mini player, whose settings have a way back.
    pub fn on_leave(mut self, leave: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.leave = Some(Rc::new(leave));
        self
    }

    fn open(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        let top = gpui::point(px(0.), px(0.));
        // The main window keeps its place unless the new page is out of sight.
        if !self.desktop || self.scroll.offset().y < px(-60.) {
            self.scroll.set_offset(top);
        }
        cx.notify();
    }

    fn nav(&self, look: &Look, cx: &mut Context<Self>) -> Div {
        let desktop = self.desktop;
        let items = Page::ALL.into_iter().filter(|page| !(desktop && page.3));
        stack(0.)
            .py(px(8.))
            .children(items.map(|(page, label, what, _)| {
                button(label, look.accent)
                    .justify_start()
                    .w_full()
                    .when(page == self.page, |item| {
                        item.bg(look.theme.settings_active)
                    })
                    .map(|item| match desktop {
                        true => item
                            .px(px(14.))
                            .py(px(10.))
                            .gap(px(10.))
                            .rounded(px(6.))
                            .face(14., 700),
                        false => item.px(px(12.)).py(px(8.)).gap(px(8.)).rounded(px(8.)),
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.open(page, cx)))
                    .child(icon(what, 16., Weight::Fill))
                    .child(label)
            }))
    }

    fn page(&mut self, look: &Look, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.page {
            Page::Appearance => self.appearance(look, window, cx).into_any_element(),
            Page::Layout => pages::layout(look).into_any_element(),
            Page::ThemeStudio => self.studio(look, window, cx).into_any_element(),
            Page::Connections => self.connections(look, window, cx).into_any_element(),
            Page::Equalizer => {
                let on = Surfaces {
                    text: look.theme.settings_text,
                    muted: look.theme.settings_muted,
                    accent: look.accent,
                    ..look.theme.mini
                };
                equalizer(&on, black(0.2)).into_any_element()
            }
            Page::AiDj => pages::ai_dj(look, window, cx).into_any_element(),
            Page::Privacy => self.privacy(look, cx).into_any_element(),
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let look = Look {
            desktop: self.desktop,
            accent: theme.settings_accent,
            theme,
        };
        let theme = look.theme.clone();
        let fade = Tween::new(0.25, Easing::CSS_EASE);
        let key = SharedString::from(format!("settings-{:?}", self.page));
        let shown = animate_from(window, cx, key, 0., 1., fade);
        let page = self.page(&look, window, cx);
        let page = div()
            .relative()
            .top(px(5. * (1. - shown)))
            .opacity(shown)
            .child(page);
        let nav = self.nav(&look, cx);
        let root = div()
            .text_color(theme.settings_text)
            .face(14., 400)
            .line_height(px(20.));

        if self.desktop {
            return root
                .child(
                    div()
                        .mb(px(20.))
                        .text_color(theme.settings_header)
                        .face(26., 800)
                        .line_height(px(39.))
                        .child(TrackedText::new("Settings", -0.01)),
                )
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(32.))
                        .child(
                            // Stays in sight while the page scrolls past it.
                            sticky(
                                &self.scroll,
                                self.inset,
                                nav.w(px(224.))
                                    .pr(px(12.))
                                    .border_r_1()
                                    .border_color(theme.desktop.border),
                            )
                            .within_row(),
                        )
                        .child(div().flex_1().min_w_0().px(px(4.)).pb(px(32.)).child(page)),
                );
        }
        let pane = || {
            div()
                .min_h_0()
                .h_full()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.settings_border)
                .bg(theme.settings_bg)
                .overflow_hidden()
        };
        let leave = self.leave.clone();
        let scroll = self.scroll.clone();
        root.size_full()
            .flex()
            .flex_col()
            .p(px(16.))
            .child(
                spread()
                    .mb(px(12.))
                    .text_color(theme.settings_header)
                    .child(div().face(16., 600).line_height(px(24.)).child("Settings"))
                    .children(leave.map(|leave| {
                        button("settings-back", white(0.8))
                            .size(px(32.))
                            .rounded_full()
                            .hover(|button| button.bg(white(0.08)))
                            .aria_label("Back")
                            .on_click(move |_, window, cx| leave(window, cx))
                            .child(icon(Icon::ArrowLeft, 20., Weight::Bold))
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(12.))
                    .child(pane().w(px(160.)).flex_none().child(nav))
                    .child(
                        pane().flex_1().min_w_0().child(
                            scroll_area("settings-page", &scroll, window, cx, |area| {
                                area.p(px(16.)).child(page)
                            })
                            .size_full(),
                        ),
                    ),
            )
    }
}

fn green() -> Hsla {
    color("#22c55e")
}
