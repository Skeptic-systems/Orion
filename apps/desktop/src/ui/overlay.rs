//! What floats over a window: a menu, a dialog, a short message. One window
//! shows one menu or dialog at a time.

use crate::library::{self, LOCAL_COUNTS};
use crate::model::{Playlist, Track};
use crate::spotify;
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::theme::{Surfaces, black, color, shadow};
use crate::ui::widgets::{Face, art, button, error_box, fetch, scroll_area, spinner};
use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, Context, KeyDownEvent, MouseButton, Pixels, Point, ScrollHandle,
    SharedString, Window, WindowId, anchored, deferred, div, point, px,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

type Action = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct Item {
    label: SharedString,
    icon: Option<(Icon, Weight)>,
    hint: Option<SharedString>,
    danger: bool,
    disabled: bool,
    action: Action,
}

impl Item {
    pub fn new(
        label: impl Into<SharedString>,
        icon: Icon,
        action: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            icon: Some((icon, Weight::Regular)),
            hint: None,
            danger: false,
            disabled: false,
            action: Rc::new(action),
        }
    }

    pub fn filled(mut self) -> Self {
        self.icon = self.icon.map(|(icon, _)| (icon, Weight::Fill));
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

enum Shown {
    Menu {
        at: Point<Pixels>,
        sections: Vec<Vec<Item>>,
        chosen: usize,
    },
    Dialog(AnyView),
}

thread_local! {
    static SHOWN: RefCell<Option<(WindowId, Shown)>> = const { RefCell::new(None) };
    static TOAST: RefCell<Option<(WindowId, SharedString, Instant)>> = const { RefCell::new(None) };
}

fn id(window: &Window) -> WindowId {
    window.window_handle().window_id()
}

pub fn open_menu(at: Point<Pixels>, mut sections: Vec<Vec<Item>>, window: &mut Window) {
    sections.retain(|section| !section.is_empty());
    let chosen = sections
        .iter()
        .flatten()
        .position(|item| !item.disabled)
        .unwrap_or(0);
    SHOWN.set(Some((
        id(window),
        Shown::Menu {
            at,
            sections,
            chosen,
        },
    )));
    window.refresh();
}

pub fn open_dialog(view: impl Into<AnyView>, window: &mut Window) {
    SHOWN.set(Some((id(window), Shown::Dialog(view.into()))));
    window.refresh();
}

pub fn close(cx: &mut App) {
    // Dropping a dialog may run code that looks at what is shown.
    let old = SHOWN.take();
    drop(old);
    cx.refresh_windows();
}

pub fn is_open(window: &Window) -> bool {
    SHOWN.with_borrow(|shown| shown.as_ref().is_some_and(|shown| shown.0 == id(window)))
}

pub fn toast(text: impl Into<SharedString>, window: WindowId, cx: &mut App) {
    const TIME: Duration = Duration::from_millis(2200);
    TOAST.set(Some((window, text.into(), Instant::now())));
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(TIME).await;
        cx.update(|cx| {
            let over = |toast: &(WindowId, SharedString, Instant)| toast.2.elapsed() >= TIME;
            if TOAST.with_borrow(|toast| toast.as_ref().is_some_and(over)) {
                TOAST.set(None);
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

/// Tells the user how `work` went.
pub fn report<T: Send + 'static>(
    work: impl Future<Output = Result<T, String>> + Send + 'static,
    done: &'static str,
    window: &Window,
) {
    let window = id(window);
    crate::host::spawn(async move {
        let message = match work.await {
            Ok(_) if done.is_empty() => return,
            Ok(_) => done.to_string(),
            Err(error) => error,
        };
        crate::state::on_ui(move |cx| toast(message, window, cx));
    });
}

/// The keys an open menu or dialog takes for itself. Returns whether it did.
pub fn on_key(event: &KeyDownEvent, window: &mut Window, cx: &mut App) -> bool {
    if !is_open(window) {
        return false;
    }
    let key = event.keystroke.key.as_str();
    if key == "escape" {
        close(cx);
        return true;
    }
    let run = SHOWN.with_borrow_mut(|shown| {
        let Some((
            _,
            Shown::Menu {
                sections, chosen, ..
            },
        )) = shown
        else {
            return None;
        };
        let items: Vec<&Item> = sections.iter().flatten().collect();
        let usable: Vec<usize> = (0..items.len()).filter(|&at| !items[at].disabled).collect();
        let (first, last) = (*usable.first()?, *usable.last()?);
        *chosen = match key {
            "down" => usable
                .iter()
                .copied()
                .find(|at| at > chosen)
                .unwrap_or(first),
            "up" => usable
                .iter()
                .copied()
                .rev()
                .find(|at| at < chosen)
                .unwrap_or(last),
            "home" => first,
            "end" => last,
            "enter" | "space" => return Some(Some(items.get(*chosen)?.action.clone())),
            "tab" => return Some(None),
            _ => return None,
        };
        None
    });
    let menu = SHOWN.with_borrow(|shown| matches!(shown, Some((_, Shown::Menu { .. }))));
    if let Some(action) = run {
        close(cx);
        if let Some(action) = action {
            action(window, cx);
        }
        return true;
    }
    if menu {
        window.refresh();
    }
    menu
}

fn menu(at: Point<Pixels>, sections: &[Vec<Item>], chosen: usize, on: &Surfaces) -> AnyElement {
    let on = *on;
    let mut index = 0;
    let mut list = div()
        .flex()
        .flex_col()
        .min_w(px(220.))
        .max_w(px(320.))
        .p(px(5.))
        .border_1()
        .border_color(on.border)
        .rounded(px(8.))
        .bg(on.raised)
        .shadow(vec![shadow(0., 18., 48., black(0.55))])
        .face(13., 600)
        .occlude();
    for (number, section) in sections.iter().enumerate() {
        if number > 0 {
            list = list.child(
                div()
                    .h(px(1.))
                    .mx(px(6.))
                    .my(px(4.))
                    .flex_none()
                    .bg(on.border),
            );
        }
        for item in section {
            let group = SharedString::from(format!("menu-item-{index}"));
            let picked = index == chosen && !item.disabled;
            let danger = item.danger;
            let lit = if danger { color("#ff5c5c") } else { on.text };
            let mark = if danger { color("#ff5c5c") } else { on.accent };
            let action = item.action.clone();
            list = list.child(
                div()
                    .id(group.clone())
                    .group(group.clone())
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(5.))
                    .text_color(if picked { lit } else { on.muted })
                    .when(picked, |row| row.bg(on.strong))
                    .map(|row| match item.disabled {
                        true => row.opacity(0.4),
                        false => row
                            .cursor_pointer()
                            .hover(move |row| row.bg(on.strong).text_color(lit))
                            .on_click(move |_, window, cx| {
                                close(cx);
                                action(window, cx);
                            }),
                    })
                    .when_some(item.icon, |row, (name, weight)| {
                        row.child(
                            div()
                                .flex()
                                .flex_none()
                                .w(px(16.))
                                .justify_center()
                                .when(picked, |mark_box| mark_box.text_color(mark))
                                .when(!item.disabled, |mark_box| {
                                    mark_box.group_hover(group, move |style| style.text_color(mark))
                                })
                                .child(icon(name, 16., weight)),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(item.label.clone()),
                    )
                    .when_some(item.hint.clone(), |row, hint| {
                        row.child(div().flex_none().text_color(on.dim).child(hint))
                    }),
            );
            index += 1;
        }
    }
    anchored()
        .position(at)
        .snap_to_window_with_margin(px(8.))
        .child(list)
        .into_any_element()
}

/// Everything floating over this window; the last child of its root.
/// `above` is how far up from the bottom edge a message appears.
pub fn layer(on: &Surfaces, above: f32, window: &mut Window) -> Vec<AnyElement> {
    let mut layers = Vec::new();
    let view = window.viewport_size();
    let veil = || {
        div()
            .id("overlay-veil")
            .occlude()
            .w(view.width)
            .h(view.height)
            .on_mouse_down(MouseButton::Left, |_, _, cx| close(cx))
            .on_mouse_down(MouseButton::Right, |_, _, cx| close(cx))
    };
    let place = |child: AnyElement, priority: usize| {
        deferred(anchored().position(point(px(0.), px(0.))).child(child))
            .with_priority(priority)
            .into_any_element()
    };
    SHOWN.with_borrow(|shown| match shown {
        Some((owner, shown)) if *owner == id(window) => match shown {
            Shown::Menu {
                at,
                sections,
                chosen,
            } => {
                layers.push(place(
                    veil().on_scroll(|_, _, cx| close(cx)).into_any_element(),
                    20,
                ));
                layers.push(
                    deferred(menu(*at, sections, *chosen, on))
                        .with_priority(21)
                        .into_any_element(),
                );
            }
            Shown::Dialog(dialog) => layers.push(place(
                veil()
                    .bg(black(0.6))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(dialog.clone()),
                    )
                    .into_any_element(),
                20,
            )),
        },
        _ => {}
    });
    let toast = TOAST.with_borrow(|toast| {
        toast
            .as_ref()
            .filter(|toast| toast.0 == id(window))
            .map(|toast| toast.1.clone())
    });
    if let Some(text) = toast {
        layers.push(place(
            div()
                .w(view.width)
                .h(view.height)
                .flex()
                .items_end()
                .justify_center()
                .pb(px(above + 24.))
                .child(
                    div()
                        .px(px(16.))
                        .py(px(9.))
                        .max_w(view.width - px(32.))
                        .rounded_full()
                        .bg(on.text)
                        .text_color(on.bg)
                        .face(13., 600)
                        .shadow(vec![shadow(0., 8., 24., black(0.4))])
                        .child(text),
                )
                .into_any_element(),
            30,
        ));
    }
    layers
}

// Add to playlist -----------------------------------------------------------------------

/// The user's playlists that can take `track`. A self-played one only lands in
/// Orion's own copy, so any playlist does; Spotify wants write access.
pub struct Choices {
    pub track: Track,
    pub playlists: Vec<Playlist>,
    pub loading: bool,
    pub busy: Option<String>,
    pub error: Option<String>,
}

impl Choices {
    pub fn new(track: Track) -> Self {
        Self {
            track,
            playlists: Vec::new(),
            loading: true,
            busy: None,
            error: None,
        }
    }

    pub fn is_local(&self) -> bool {
        self.track.provider.is_self_played()
    }

    pub fn loaded(&mut self, all: Result<Vec<Playlist>, String>) {
        self.loading = false;
        let local = self.is_local();
        match all {
            Ok(all) => {
                self.playlists = all
                    .into_iter()
                    .filter(|list| local || list.writable)
                    .collect();
            }
            Err(error) => self.error = Some(error),
        }
    }
}

pub fn count_of(playlist: &Playlist) -> usize {
    playlist.track_count + LOCAL_COUNTS.read().get(&playlist.id).copied().unwrap_or(0)
}

pub struct Picker {
    choices: Choices,
    surfaces: Surfaces,
    scroll: ScrollHandle,
}

impl Picker {
    pub fn open(track: Track, surfaces: Surfaces, window: &mut Window, cx: &mut App) {
        let picker = cx.new(|cx| {
            fetch(cx, spotify::all_playlists(), |this: &mut Self, all, _| {
                this.choices.loaded(all)
            });
            Self {
                choices: Choices::new(track),
                surfaces,
                scroll: ScrollHandle::new(),
            }
        });
        open_dialog(picker, window);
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
            |this, result, cx| match result {
                Ok(()) => cx.defer(close),
                Err(error) => {
                    this.choices.error = Some(error);
                    this.choices.busy = None;
                }
            },
        );
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.surfaces;
        let view = window.viewport_size();
        let choices = &self.choices;
        let local = choices.is_local();
        let header = div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(14.))
            .mb(px(16.))
            .child(
                div()
                    .min_w_0()
                    .child(div().face(16., 600).child("Add to playlist"))
                    .child(
                        div()
                            .mt(px(6.))
                            .text_size(px(12.))
                            .text_color(on.muted)
                            .child(choices.track.name.clone()),
                    )
                    .when(local, |copy| {
                        copy.child(
                            div()
                                .mt(px(6.))
                                .text_size(px(12.))
                                .text_color(on.muted)
                                .child("Saved in Orion only, not synced to Spotify"),
                        )
                    }),
            )
            .child(
                button("close-picker", on.text)
                    .size(px(28.))
                    .rounded(px(4.))
                    .on_click(|_, _, cx| close(cx))
                    .child(icon(Icon::X, 20., Weight::Regular)),
            );
        let body = if choices.loading {
            div()
                .child(spinner(24., Weight::Regular))
                .into_any_element()
        } else if choices.playlists.is_empty() {
            div().child("No available playlists").into_any_element()
        } else {
            let rows = choices.playlists.iter().enumerate().map(|(index, list)| {
                let id = list.id.clone();
                let busy = choices.busy.as_deref() == Some(&list.id);
                picker_row(index, list, on)
                    .when(choices.busy.is_some(), |row| row.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| this.add(id.clone(), cx)))
                    .child(if busy {
                        spinner(18., Weight::Regular).into_any_element()
                    } else if local {
                        super::tracks::badge(choices.track.provider, 18.).into_any_element()
                    } else {
                        icon(Icon::Plus, 18., Weight::Regular).into_any_element()
                    })
            });
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(rows)
                .into_any_element()
        };
        let most = (view.height - px(32.)).min(px(600.));
        let error = choices.error.clone();
        let scroll = self.scroll.clone();
        div()
            .w((view.width - px(32.)).min(px(440.)))
            .max_h(most)
            .flex()
            .flex_col()
            .border_1()
            .border_color(on.border)
            .rounded(px(8.))
            .bg(on.raised)
            .text_color(on.text)
            .shadow(vec![shadow(0., 16., 64., black(0.53))])
            .child(
                scroll_area("picker", &scroll, window, cx, |area| {
                    area.max_h(most - px(2.))
                        .p(px(20.))
                        .child(header)
                        .children(error.map(|error| error_box(error, &on)))
                        .child(body)
                })
                .flex()
                .flex_col(),
            )
    }
}

/// A playlist as a row to click: cover and name.
pub fn picker_row(index: usize, list: &Playlist, on: Surfaces) -> gpui::Stateful<gpui::Div> {
    let cover = crate::model::best_image(&list.images, 80);
    button(("playlist-row", index), on.text)
        .justify_start()
        .gap(px(12.))
        .w_full()
        .min_h(px(54.))
        .p(px(7.))
        .rounded(px(4.))
        .text_size(px(13.))
        .hover(move |row| row.bg(on.strong))
        .map(|row| match cover {
            Some(url) => row.child(art(Some(url), 40., 4., on.surface, div())),
            None => row.child(icon(Icon::MusicNotes, 24., Weight::Regular)),
        })
        .child(div().flex_1().min_w_0().child(list.name.clone()))
}
