//! The mini player: a small window over everything else. Each view has a size
//! of its own, and the window follows it.

use crate::ai::{client, queue};
use crate::library;
use crate::model::{Playlist, Track, best_image};
use crate::now::now;
use crate::session;
use crate::settings::SETTINGS;
use crate::spotify;
use crate::ui::assets::{FONT, Icon, Weight, icon};
use crate::ui::boot::{self, Boot, SignedIn, Step};
use crate::ui::dj::Dj;
use crate::ui::overlay::{self, Choices, count_of, picker_row};
use crate::ui::paint;
use crate::ui::player::{Bar, Playbar, controls, current_volume, volume_icon};
use crate::ui::playlist::PlaylistTracks;
use crate::ui::search::Search;
use crate::ui::settings::SettingsView;
use crate::ui::shell::SignIn;
use crate::ui::theme::{Surfaces, Theme, color, theme, white};
use crate::ui::visualizer::Visualizer;
use crate::ui::widgets::{
    Face, Slider, art, button, checkbox, error_box, fetch, scroll_area, spinner, tabular,
};
use crate::ui::{native, windows};
use gpui::prelude::*;
use gpui::{
    AnyElement, BoxShadow, Context, CursorStyle, Div, Entity, FocusHandle, KeyDownEvent,
    MouseButton, Pixels, Point, ScrollHandle, Subscription, Window, WindowControlArea, div, px,
    relative, size,
};
use std::time::Duration;

/// What the old web view fell back to outside of the song's name and times.
const PLAIN_FONT: &str = "Segoe UI";
const TICK: Duration = Duration::from_millis(200);

pub const FIRST_SIZE: (f32, f32) = (500., 150.);

fn surfaces() -> Surfaces {
    theme().mini
}

struct Layout {
    size: (f32, f32),
    /// Left, top and edge.
    cover: (f32, f32, f32),
    /// Left and top; `None` centres it below the cover.
    title: (Option<f32>, f32),
    longest: (usize, usize),
    /// Left, top and scale.
    controls: Option<(f32, f32, f32)>,
    /// Left and top of the times, width of the bar.
    bar: (f32, f32, f32),
}

const A: Layout = Layout {
    size: FIRST_SIZE,
    cover: (0., 10., 128.),
    title: (Some(165.), 15.),
    longest: (16, 16),
    controls: None,
    bar: (165., 83., 320.),
};
const B: Layout = Layout {
    size: (400., 200.),
    cover: (12., 16., 86.),
    title: (Some(114.), 20.),
    longest: (16, 16),
    controls: Some((128., 102., 1.)),
    bar: (12., 146., 376.),
};
/// Its bar starts beside the title, see [`Mini::beside`].
const C: Layout = Layout {
    size: (400., 200.),
    cover: (12., 16., 96.),
    title: (Some(12.), 132.),
    longest: (20, 20),
    controls: None,
    bar: (0., 36., 0.),
};
const D: Layout = Layout {
    size: (520., 236.),
    cover: (16., 34., 168.),
    title: (Some(204.), -8.),
    longest: (26, 30),
    controls: Some((196., 75., 1.)),
    bar: (204., 180., 300.),
};
const E: Layout = Layout {
    size: (400., 424.),
    cover: (116., 20., 168.),
    title: (None, 176.),
    longest: (24, 28),
    controls: Some((128., 300., 1.)),
    bar: (20., 364., 360.),
};
const F: Layout = Layout {
    size: (620., 118.),
    cover: (16., 13., 52.),
    title: (Some(80.), 0.),
    longest: (28, 32),
    controls: Some((514.7, 16.7, 0.62)),
    bar: (16., 69., 588.),
};

fn layout() -> (&'static Layout, char) {
    match SETTINGS.read().layout.as_str() {
        "LayoutB" => (&B, 'B'),
        "LayoutC" => (&C, 'C'),
        "LayoutD" => (&D, 'D'),
        "LayoutE" => (&E, 'E'),
        "LayoutF" => (&F, 'F'),
        _ => (&A, 'A'),
    }
}

/// Cut by length, not by width.
fn cut(text: &str, longest: usize) -> String {
    match text.char_indices().nth(longest) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_string(),
    }
}

enum View {
    /// Whether somebody is signed in is not known yet.
    Unknown,
    Boot(Entity<Boot>),
    Player,
    Settings(Entity<SettingsView>),
    Search(Entity<Search>, ScrollHandle),
    Dj(Entity<Dj>),
    Playlists(Entity<Playlists>),
    Add(Entity<Add>),
    Volume(Entity<Level>),
}

/// Where a shortcut or the menu leads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Settings,
    Search,
    Playlists,
    Volume,
    Dj,
}

/// Asks the window to go back to the player.
struct Leave;

pub struct Mini {
    view: View,
    focus: FocusHandle,
    playbar: Entity<Playbar>,
    visualizer: Entity<Visualizer>,
    size: (f32, f32),
    watch: Vec<Subscription>,
}

impl Mini {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        window.on_next_frame(|window, _| {
            native::float(native::handle(window));
            native::move_cursor(native::handle(window));
        });
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let done = this.update_in(cx, |this, window, cx| {
                    // What had the focus may be gone, and the shortcuts with it.
                    if !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                    if now().playing && !native::is_minimized(native::handle(window)) {
                        cx.notify();
                    }
                });
                if done.is_err() {
                    break;
                }
            }
        })
        .detach();
        let known = SETTINGS.read().first_boot_done;
        let work = async move { known && spotify::is_authenticated().await };
        let work = crate::host::async_runtime::spawn(work);
        cx.spawn_in(window, async move |this, cx| {
            let signed_in = work.await.unwrap_or(false);
            let _ = this.update_in(cx, |this, window, cx| match signed_in {
                true => this.leave(window, cx),
                false => this.sign_in(Step::Provider, false, window, cx),
            });
        })
        .detach();
        Self {
            view: View::Unknown,
            focus,
            playbar: cx.new(|_| Playbar::new(Bar::Stacked)),
            visualizer: cx.new(|_| Visualizer::new(12.)),
            size: FIRST_SIZE,
            watch: Vec::new(),
        }
    }

    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view = View::Player;
        self.watch.clear();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn sign_in(&mut self, step: Step, again: bool, window: &mut Window, cx: &mut Context<Self>) {
        let boot = cx.new(|cx| Boot::new(step, again, window, cx));
        self.watch = vec![
            cx.subscribe_in(&boot, window, |this, _, _: &SignedIn, window, cx| {
                boot::finish();
                this.leave(window, cx);
            }),
        ];
        self.view = View::Boot(boot);
        cx.notify();
    }

    fn go(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        let mini = cx.weak_entity();
        let back = move |window: &mut Window, cx: &mut gpui::App| {
            let _ = mini.update(cx, |this, cx| this.leave(window, cx));
        };
        self.watch.clear();
        self.view = match way {
            Way::Settings => {
                let settings = cx.new(|cx| {
                    SettingsView::new(false, ScrollHandle::new(), window, cx).on_leave(back)
                });
                self.watch.push(cx.subscribe_in(
                    &settings,
                    window,
                    |this, _, event: &SignIn, window, cx| this.sign_in(event.0, true, window, cx),
                ));
                View::Settings(settings)
            }
            Way::Search => {
                let scroll = ScrollHandle::new();
                let own = scroll.clone();
                View::Search(
                    cx.new(|cx| Search::new(surfaces, false, own, window, cx)),
                    scroll,
                )
            }
            Way::Playlists => {
                let lists = cx.new(Playlists::new);
                self.follow(&lists, window, cx);
                View::Playlists(lists)
            }
            Way::Volume => {
                let level = cx.new(Level::new);
                self.follow(&level, window, cx);
                View::Volume(level)
            }
            Way::Dj => View::Dj(cx.new(|cx| Dj::new(false, std::rc::Rc::new(back), window, cx))),
        };
        cx.notify();
    }

    fn follow<V: gpui::EventEmitter<Leave>>(
        &mut self,
        view: &Entity<V>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.watch.push(
            cx.subscribe_in(view, window, |this, _, _: &Leave, window, cx| {
                this.leave(window, cx);
            }),
        );
    }

    fn add(&mut self, track: Track, window: &mut Window, cx: &mut Context<Self>) {
        let add = cx.new(|cx| Add::new(track, cx));
        self.watch.clear();
        self.follow(&add, window, cx);
        self.view = View::Add(add);
        cx.notify();
    }

    /// The AI DJ is only there once a provider is set up.
    fn go_to_dj(&self, window: &mut Window, cx: &mut Context<Self>) {
        let work = crate::host::async_runtime::spawn(client::connection());
        cx.spawn_in(window, async move |this, cx| {
            if matches!(work.await, Ok(Some(_))) {
                let _ = this.update_in(cx, |this, window, cx| this.go(Way::Dj, window, cx));
            }
        })
        .detach();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.view, View::Unknown | View::Boot(_)) {
            return;
        }
        let typing = window
            .context_stack()
            .iter()
            .any(|context| context.contains("TextInput"));
        if typing {
            return;
        }
        let key = &event.keystroke;
        let held = key.modifiers;
        if key.key == "escape" && !matches!(self.view, View::Player) {
            self.leave(window, cx);
        } else if held.control && !held.shift && !held.alt {
            match key.key.as_str() {
                "s" => self.go(Way::Search, window, cx),
                "p" => self.go(Way::Playlists, window, cx),
                "e" => self.go(Way::Settings, window, cx),
                "m" => self.go(Way::Volume, window, cx),
                "d" => self.go_to_dj(window, cx),
                _ => return,
            }
        } else {
            return;
        }
        cx.stop_propagation();
    }

    /// The system's own menu: this window is too small to hold one.
    fn menu(&self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let signed_in = !matches!(self.view, View::Unknown | View::Boot(_));
        let work = crate::host::async_runtime::spawn(client::connection());
        cx.spawn_in(window, async move |this, cx| {
            let ai = matches!(work.await, Ok(Some(_)));
            let mut items = vec![
                ("Settings\tCtrl+E", Some(Way::Settings)),
                ("Search\tCtrl+S", Some(Way::Search)),
                ("Playlists\tCtrl+P", Some(Way::Playlists)),
                ("Volume\tCtrl+M", Some(Way::Volume)),
            ];
            if ai {
                items.push(("AI DJ\tCtrl+D", Some(Way::Dj)));
            }
            items.extend([("", None), ("Minimize", None), ("Close Window", None)]);
            let Ok((handle, scale)) =
                cx.update(|window, _| (native::handle(window), window.scale_factor()))
            else {
                return;
            };
            let place = |length: Pixels| (f32::from(length) * scale) as i32;
            let labels: Vec<&str> = items.iter().map(|item| item.0).collect();
            // Runs a message loop of its own, so nothing may be borrowed here.
            let chosen = native::menu(handle, (place(at.x + px(12.)), place(at.y)), &labels);
            let Some((label, way)) = chosen.and_then(|chosen| items.get(chosen)).copied() else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| match (label, way) {
                (_, Some(way)) if signed_in => this.go(way, window, cx),
                ("Minimize", _) => window.minimize_window(),
                ("Close Window", _) => window.remove_window(),
                _ => {}
            });
        })
        .detach();
    }

    fn wanted_size(&self) -> (f32, f32) {
        match self.view {
            View::Unknown | View::Boot(_) => self.size,
            View::Player => layout().0.size,
            View::Settings(_) => (800., 800.),
            View::Search(..) | View::Dj(_) | View::Playlists(_) | View::Add(_) => (400., 600.),
            View::Volume(_) => (300., 280.),
        }
    }

    // The player --------------------------------------------------------------------------

    fn cover(track: Option<&Track>, edge: f32, theme: &Theme) -> Div {
        let frame = div()
            .relative()
            .size(px(edge))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(6.));
        let Some(track) = track else {
            let note = icon(Icon::MusicNote, (edge * 0.4).floor(), Weight::Fill);
            return frame
                .bg(theme.settings_bg)
                .border_1()
                .border_color(theme.cover_border)
                .text_color(theme.controls.opacity(0.5))
                .child(note);
        };
        let line = theme.cover_border;
        let url = best_image(&track.album.images, 640);
        let none = div()
            .text_size(px(12.))
            .text_color(white(0.4))
            .child("No Cover");
        frame
            .child(art(url, edge, 6., color("#262626"), none))
            .when(url.is_some(), |frame| {
                frame.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(line.opacity(0.7)),
                )
            })
    }

    fn title(track: &Track, longest: (usize, usize), theme: &Theme) -> Div {
        let line = |size: f32, height: f32| {
            div()
                .whitespace_nowrap()
                .text_size(px(size))
                .line_height(px(height))
        };
        div()
            .child(
                line(24., 32.)
                    .font_family(FONT)
                    .text_color(theme.title)
                    .child(cut(&track.name, longest.0)),
            )
            .child(
                line(16., 24.)
                    .mt(px(-6.))
                    // The browser sets Segoe UI a pixel higher.
                    .relative()
                    .top(px(-1.))
                    .text_color(theme.artist.opacity(0.8))
                    .child(cut(&track.artist_line(), longest.1)),
            )
    }

    /// The bar beside a title it makes room for.
    fn beside(&self, track: Option<&Track>, theme: &Theme) -> Div {
        let title = track.map(|track| Self::title(track, C.longest, theme));
        div()
            .absolute()
            .left(px(12.))
            .right(px(12.))
            .top_0()
            .bottom_0()
            .flex()
            .child(
                // As wide as the buttons, which stay below the window's edge.
                div()
                    .flex_none()
                    .min_w(px(144.))
                    .pt(px(C.title.1))
                    .children(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .ml(px(-40.))
                    .pt(px(C.bar.1))
                    .child(self.playbar.clone()),
            )
    }

    fn player(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let (place, name) = layout();
        let track = now().track;
        let shown = track.as_ref();
        let panel = if name == 'A' {
            div()
                .absolute()
                .left(px(148.))
                .top(px(10.))
                .w(px(352.))
                .h(px(128.))
                .rounded(px(4.))
                .border_1()
                .border_color(theme.cover_border.opacity(theme.cover_border.a * 0.75))
                .child(paint::layer(&theme.panel, 4.))
        } else {
            div()
                .absolute()
                .inset_0()
                .child(paint::layer(&theme.panel, 0.))
        };
        let (left, top, width) = place.bar;
        let title = shown.filter(|_| name != 'C').map(|track| {
            let title = Self::title(track, place.longest, theme)
                .absolute()
                .top(px(place.title.1));
            match place.title.0 {
                Some(left) => title.left(px(left)),
                None => title.left_0().w_full().flex().flex_col().items_center(),
            }
        });
        let add =
            (name == 'B').then(|| {
                let (rest, lit) = (theme.controls, theme.controls_active);
                button("add-to-playlist", lit)
                    .absolute()
                    .left(px(356.))
                    .top(px(43.))
                    .size(px(32.))
                    .text_color(rest)
                    .aria_label("Add to playlist")
                    .map(|button| match track.clone() {
                        None => button.opacity(0.3).cursor_not_allowed(),
                        Some(track) => button.hover(move |button| button.text_color(lit)).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.add(track.clone(), window, cx);
                            }),
                        ),
                    })
                    .child(icon(Icon::PlusCircle, 24., Weight::Fill))
            });
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(panel.shadow(theme.panel_shadow.clone()))
            .child(
                Self::cover(shown, place.cover.2, theme)
                    .absolute()
                    .left(px(place.cover.0))
                    .top(px(place.cover.1)),
            )
            .children(title)
            .children(add)
            .children(place.controls.map(|(left, top, scale)| {
                controls(72., scale).absolute().left(px(left)).top(px(top))
            }))
            .map(|player| match name {
                'C' => player.child(self.beside(shown, theme)),
                _ => player.child(
                    div()
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(width))
                        .child(self.playbar.clone()),
                ),
            })
    }
}

impl Render for Mini {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        windows::dress(cx);
        let wanted = self.wanted_size();
        if wanted != self.size {
            self.size = wanted;
            window.resize(size(px(wanted.0), px(wanted.1)));
        }
        let theme = theme();
        let on = theme.mini;
        let (opacity, visualizer, border) = {
            let settings = SETTINGS.read();
            (
                f32::from(settings.window_opacity) / 100.,
                settings.show_music_visualizer,
                settings.show_ai_queue_border,
            )
        };
        let content: AnyElement = match &self.view {
            View::Unknown => div().into_any_element(),
            View::Boot(boot) => boot.clone().into_any_element(),
            View::Player => self.player(&theme, cx).into_any_element(),
            View::Settings(settings) => settings.clone().into_any_element(),
            View::Dj(dj) => dj.clone().into_any_element(),
            View::Playlists(lists) => lists.clone().into_any_element(),
            View::Add(add) => add.clone().into_any_element(),
            View::Volume(level) => level.clone().into_any_element(),
            View::Search(search, scroll) => {
                let back = cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                    this.leave(window, cx);
                });
                let (search, scroll) = (search.clone(), scroll.clone());
                page("Search".into(), &theme, &scroll, back, search, window, cx).into_any_element()
            }
        };
        let playing = matches!(self.view, View::Player);
        let glow = |blur: f32, alpha: f32| {
            BoxShadow::new(px(0.), px(0.), color("#7f1d1d").opacity(alpha))
                .blur_radius(px(blur))
                .inset()
        };
        let root = div()
            .relative()
            .size_full()
            .font_family(PLAIN_FONT)
            .text_size(px(16.))
            .line_height(relative(1.5))
            .text_color(white(1.))
            .bg(color("rgba(10, 10, 10, 0.2)"))
            .capture_key_down(|event, window, cx| {
                if overlay::on_key(event, window, cx) {
                    cx.stop_propagation();
                }
            })
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, event: &gpui::MouseUpEvent, window, cx| {
                    if !overlay::is_open(window) {
                        this.menu(event.position, window, cx);
                    }
                }),
            )
            .child(
                div()
                    .size_full()
                    .opacity(opacity)
                    .child(content)
                    .when(playing && visualizer, |view| {
                        view.child(self.visualizer.clone())
                    })
                    .when(queue::is_active() && border, |view| {
                        view.child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded(px(12.))
                                .border(px(1.5))
                                .border_color(color("#7f1d1d"))
                                .shadow(vec![glow(30., 0.4), glow(60., 0.15)]),
                        )
                    }),
            )
            .child(
                div()
                    .id("drag-strip")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(24.))
                    .cursor(CursorStyle::ClosedHand)
                    .window_control_area(WindowControlArea::Drag),
            )
            .children(overlay::layer(&on, 0., window));
        egpui::focus::root(root, &self.focus, cx)
    }
}

// The library views ---------------------------------------------------------------------------

/// A page with its name and a way back, which stay in sight while it scrolls.
fn page(
    name: String,
    theme: &Theme,
    scroll: &ScrollHandle,
    back: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    body: impl IntoElement,
    window: &mut Window,
    cx: &mut gpui::App,
) -> Div {
    let on = theme.mini;
    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .gap(px(14.))
        .px(px(14.))
        .py(px(12.))
        .bg(on.bg.opacity(0.86))
        .child(div().min_w_0().face(16., 600).child(name))
        .child(
            button("back", on.text)
                .size(px(32.))
                .rounded_full()
                .bg(on.surface)
                .hover(move |button| button.bg(on.strong))
                .active(|button| button.opacity(0.8))
                .aria_label("Back")
                .on_click(back)
                .child(icon(Icon::ArrowLeft, 20., Weight::Regular)),
        );
    div()
        .size_full()
        .flex()
        .flex_col()
        .text_color(theme.settings_text)
        .child(header)
        .child(
            scroll_area("mini-page", scroll, window, cx, |area| {
                area.px(px(14.)).pt(px(10.)).pb(px(14.)).child(body)
            })
            .flex_1(),
        )
}

struct Playlists {
    playlists: Vec<Playlist>,
    loading: bool,
    error: Option<String>,
    own_only: bool,
    open: Option<(String, Entity<PlaylistTracks>)>,
    scroll: ScrollHandle,
}

impl gpui::EventEmitter<Leave> for Playlists {}

impl Playlists {
    fn new(cx: &mut Context<Self>) -> Self {
        fetch(cx, spotify::all_playlists(), |this: &mut Self, all, _| {
            this.loading = false;
            match all {
                Ok(all) => this.playlists = all,
                Err(error) => this.error = Some(error),
            }
        });
        Self {
            playlists: Vec::new(),
            loading: true,
            error: None,
            own_only: false,
            open: None,
            scroll: ScrollHandle::new(),
        }
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_none() {
            cx.emit(Leave);
        }
        self.scroll = ScrollHandle::new();
        cx.notify();
    }
}

impl Render for Playlists {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let on = theme.mini;
        let back = cx.listener(|this, _: &gpui::ClickEvent, _, cx| this.back(cx));
        let scroll = self.scroll.clone();
        if let Some((name, tracks)) = &self.open {
            return page(
                name.clone(),
                &theme,
                &scroll,
                back,
                tracks.clone(),
                window,
                cx,
            );
        }
        let own_only = self.own_only;
        let lists = self
            .playlists
            .iter()
            .filter(|list| !own_only || list.writable);
        let rows = lists.enumerate().map(|(index, list)| {
            let list = list.clone();
            picker_row(index, &list, on).on_click(cx.listener(move |this, _, _, cx| {
                this.scroll = ScrollHandle::new();
                let (scroll, list) = (this.scroll.clone(), list.clone());
                let name = list.name.clone();
                let tracks = cx.new(|cx| PlaylistTracks::new(list, surfaces, true, scroll, cx));
                this.open = Some((name, tracks));
                cx.notify();
            }))
        });
        let body = div()
            .child(
                div()
                    .id("own-only")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .mb(px(12.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.own_only = !this.own_only;
                        cx.notify();
                    }))
                    .child(checkbox(own_only))
                    .child("My playlists"),
            )
            .children(self.error.clone().map(|error| error_box(error, &on)))
            .when(self.loading, |body| {
                body.child(spinner(20., Weight::Regular))
            })
            .child(div().flex().flex_col().gap(px(2.)).children(rows));
        page("Playlists".into(), &theme, &scroll, back, body, window, cx)
    }
}

/// Picks the playlist a song goes to.
struct Add {
    choices: Choices,
    scroll: ScrollHandle,
}

impl gpui::EventEmitter<Leave> for Add {}

impl Add {
    fn new(track: Track, cx: &mut Context<Self>) -> Self {
        fetch(cx, spotify::all_playlists(), |this: &mut Self, all, _| {
            this.choices.loaded(all)
        });
        Self {
            choices: Choices::new(track),
            scroll: ScrollHandle::new(),
        }
    }

    fn add(&mut self, id: String, cx: &mut Context<Self>) {
        if self.choices.busy.is_some() {
            return;
        }
        self.choices.busy = Some(id.clone());
        self.choices.error = None;
        let track = self.choices.track.clone();
        fetch(
            cx,
            async move { library::add_track(&track, &id).await },
            |this, added, cx| match added {
                Ok(()) => cx.emit(Leave),
                Err(error) => {
                    this.choices.error = Some(error);
                    this.choices.busy = None;
                }
            },
        );
        cx.notify();
    }

    fn row(
        &self,
        index: usize,
        list: &Playlist,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = list.id.clone();
        let busy = self.choices.busy.as_deref() == Some(&list.id);
        let note = icon(Icon::MusicNotes, 16., Weight::Fill);
        let text =
            |size: f32, height: f32| div().truncate().text_size(px(size)).line_height(px(height));
        button(("add-to", index), theme.settings_accent)
            .justify_start()
            .w_full()
            .gap(px(12.))
            .px(px(12.))
            .py(px(8.))
            .when(busy, |row| row.opacity(0.7).cursor_default())
            .on_click(cx.listener(move |this, _, _, cx| this.add(id.clone(), cx)))
            .child(art(
                best_image(&list.images, 88),
                44.,
                6.,
                theme.settings_active,
                note,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        text(14., 20.)
                            .font_weight(gpui::FontWeight(500.))
                            .text_color(theme.settings_text)
                            .child(list.name.clone()),
                    )
                    .child(
                        text(12., 16.)
                            .text_color(theme.settings_muted)
                            .child(format!("{} tracks", count_of(list))),
                    ),
            )
            .child(
                div()
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(match busy {
                        true => spinner(18., Weight::Bold)
                            .text_color(theme.settings_accent)
                            .into_any_element(),
                        false => div()
                            .opacity(0.5)
                            .child(icon(Icon::Plus, 18., Weight::Bold))
                            .into_any_element(),
                    }),
            )
            .into_any_element()
    }
}

impl Render for Add {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let choices = &self.choices;
        let local = choices.is_local();
        let name = choices.track.name.clone();
        let middle = |child: AnyElement| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.settings_muted)
                .child(child)
                .into_any_element()
        };
        let body: AnyElement = if choices.loading {
            middle(spinner(24., Weight::Bold).into_any_element())
        } else if choices.playlists.is_empty() {
            middle("No playlists found".into_any_element())
        } else {
            let rows: Vec<AnyElement> = choices
                .playlists
                .iter()
                .enumerate()
                .map(|(index, list)| self.row(index, list, &theme, cx))
                .collect();
            let scroll = self.scroll.clone();
            scroll_area("add-to-playlist", &scroll, window, cx, |area| {
                area.py(px(8.)).children(rows)
            })
            .size_full()
            .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .p(px(16.))
            .text_color(theme.settings_text)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mb(px(12.))
                    .text_color(theme.settings_header)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .face(16., 600)
                                    .line_height(px(24.))
                                    .child("Add to Playlist"),
                            )
                            .child(
                                div()
                                    .mt(px(2.))
                                    .truncate()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(theme.settings_muted)
                                    .child(match local {
                                        true => format!("{name} · saved in Orion only"),
                                        false => name,
                                    }),
                            ),
                    )
                    .child(
                        button("add-back", white(0.8))
                            .mt(px(12.))
                            .size(px(32.))
                            .rounded_full()
                            .hover(|button| button.bg(white(0.08)))
                            .aria_label("Back")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Leave)))
                            .child(icon(Icon::ArrowLeft, 20., Weight::Bold)),
                    ),
            )
            .children(choices.error.clone().map(|error| {
                div()
                    .mb(px(12.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(gpui::rgba(0xfb2c361a))
                    .text_color(gpui::rgb(0xff6467))
                    .text_size(px(12.))
                    .child(error)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.settings_border)
                    .bg(theme.settings_bg)
                    .overflow_hidden()
                    .text_size(px(14.))
                    .child(body),
            )
    }
}

/// The volume and the device it belongs to.
struct Level {
    /// `None` while it is being asked for.
    level: Option<f32>,
    device: Option<String>,
}

impl gpui::EventEmitter<Leave> for Level {}

impl Level {
    fn new(cx: &mut Context<Self>) -> Self {
        fetch(
            cx,
            current_volume(),
            |this: &mut Self, (level, device), _| {
                this.level = Some(level);
                this.device = device.map(|device| device.name);
            },
        );
        Self {
            level: None,
            device: None,
        }
    }

    fn set(&mut self, level: f32, cx: &mut Context<Self>) {
        self.level = Some(level);
        session::set_volume(level);
        cx.notify();
    }
}

impl Render for Level {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let card = div()
            .rounded(px(12.))
            .border_1()
            .border_color(theme.settings_border)
            .bg(theme.settings_bg)
            .p(px(12.));
        let card = match self.level {
            None => card
                .flex()
                .justify_center()
                .py(px(44.))
                .text_size(px(14.))
                .text_color(theme.settings_muted)
                .child("Loading..."),
            Some(level) => {
                let this = cx.entity();
                let tones = (
                    theme.settings_border,
                    theme.settings_accent,
                    theme.settings_text,
                );
                let slider = Slider::new(
                    "mini-volume",
                    level,
                    (0., 100.),
                    tones,
                    move |level, _, _, cx| {
                        this.update(cx, |this, cx| this.set(level.round(), cx));
                    },
                )
                .sizes(8., 16.);
                let presets = [0., 25., 50., 75., 100.].map(|preset: f32| {
                    let chosen = level == preset;
                    button(("preset", preset as usize), theme.settings_accent)
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .text_size(px(10.))
                        .line_height(px(15.))
                        // The chosen one is outlined in the text's colour.
                        .border_color(if chosen {
                            theme.settings_text
                        } else {
                            white(0.1)
                        })
                        .bg(if chosen {
                            theme.settings_active
                        } else {
                            theme.settings_bg
                        })
                        .on_click(cx.listener(move |this, _, _, cx| this.set(preset, cx)))
                        .child(match preset {
                            0. => "Mute".to_string(),
                            _ => format!("{preset}%"),
                        })
                });
                card.flex()
                    .flex_col()
                    .gap(px(16.))
                    .children(self.device.clone().map(|device| {
                        div()
                            .flex()
                            .justify_center()
                            .text_size(px(10.))
                            .line_height(px(14.3))
                            .text_color(theme.settings_muted)
                            .child(device)
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(12.))
                            .child(
                                icon(volume_icon(level, 33., 66.), 32., Weight::Fill)
                                    .text_color(theme.settings_accent),
                            )
                            .child(
                                tabular(div())
                                    .w(px(56.))
                                    .flex()
                                    .justify_center()
                                    .whitespace_nowrap()
                                    .face(24., 700)
                                    .line_height(px(32.))
                                    .child(format!("{level}%")),
                            ),
                    )
                    .child(div().h(px(24.)).flex().items_center().child(slider))
                    .child(div().flex().justify_center().gap(px(6.)).children(presets))
            }
        };
        div()
            .size_full()
            .p(px(12.))
            .text_color(theme.settings_text)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mb(px(8.))
                    .text_color(theme.settings_header)
                    .child(div().face(14., 600).line_height(px(20.)).child("Volume"))
                    .child(
                        button("volume-back", white(0.8))
                            .size(px(28.))
                            .rounded_full()
                            .hover(|button| button.bg(white(0.08)))
                            .aria_label("Back")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Leave)))
                            .child(icon(Icon::ArrowLeft, 18., Weight::Bold)),
                    ),
            )
            .child(card)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_names_are_cut_by_length() {
        assert_eq!(super::cut("Midnight", 8), "Midnight");
        assert_eq!(super::cut("Mïdnight Harbor", 4), "Mïdn...");
    }
}
