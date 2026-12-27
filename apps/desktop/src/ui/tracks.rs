//! A list of songs, in playlists and in search results.

use crate::model::{Provider, Track, clock};
use crate::session::{self, SESSION};
use crate::spotify::client;
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::dress::{self, Dress};
use crate::ui::overlay::{self, Item, Picker};
use crate::ui::sticky;
use crate::ui::theme::{Skin, Surfaces, black, color, shadow};
use crate::ui::widgets::{Face, art, button, later, tip};
use egpui::motion::{Easing, Tween, animate};
use gpui::prelude::*;
use gpui::{
    App, BoxShadow, ClipboardItem, Context, CursorStyle, DispatchPhase, Div, ElementId, Entity,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollHandle,
    SharedString, Subscription, Task, Window, canvas, div, point, px,
};
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

const ROW: f32 = 60.;
/// Rows drawn past each edge of the view, so fast scrolling never shows a gap.
const OVERSCAN: isize = 10;
/// Pixels the pointer travels before a press becomes a drag; less is a click.
const DRAG_THRESHOLD: f32 = 5.;
/// Band at the view's edges where the list scrolls by itself while dragging.
const EDGE: f32 = 64.;
const MAX_SCROLL_STEP: f32 = 16.;
/// How long a dropped row takes to glide into its slot.
const SETTLE: Duration = Duration::from_millis(160);
/// Dwell on a row before its audio starts loading in the background.
const PREFETCH_DELAY: Duration = Duration::from_millis(80);

pub fn provider_color(provider: Provider) -> gpui::Hsla {
    color(match provider {
        Provider::Spotify => "#1ed760",
        Provider::Youtube => "#ff0033",
        Provider::Soundcloud => "#ff5500",
        Provider::Jellyfin => "#aa5cc3",
    })
}

pub fn provider_icon(provider: Provider) -> Icon {
    match provider {
        Provider::Spotify => Icon::SpotifyLogo,
        Provider::Youtube => Icon::YoutubeLogo,
        Provider::Soundcloud => Icon::SoundcloudLogo,
        // The user's own server rather than a service: a drive reads truer.
        Provider::Jellyfin => Icon::HardDrives,
    }
}

/// The little source mark on a track row.
pub fn badge(provider: Provider, size: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(24.))
        .text_color(provider_color(provider))
        .child(icon(provider_icon(provider), size, Weight::Fill))
}

/// Jellyfin tracks live on the user's own server, which has no page to share.
pub fn track_url(track: &Track) -> Option<String> {
    match track.provider {
        Provider::Spotify => Some(format!("https://open.spotify.com/track/{}", track.id)),
        Provider::Youtube => Some(format!("https://www.youtube.com/watch?v={}", track.id)),
        Provider::Soundcloud => Some(format!("https://soundcloud.com/{}", track.id)),
        Provider::Jellyfin => None,
    }
}

type OnRow = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type OnMove = Rc<dyn Fn(usize, usize, &mut Window, &mut App)>;
type OnSearch = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub struct Handlers {
    pub play: OnRow,
    /// Turns on drag-and-drop reordering.
    pub reorder: Option<OnMove>,
    /// Offered on self-played songs, the only ones Orion itself added.
    pub remove: Option<OnRow>,
    pub search: Option<OnSearch>,
}

enum Hold {
    Pressed,
    Dragging,
    Settling { from: f32, since: Instant },
}

struct Drag {
    index: usize,
    to: usize,
    start: Point<Pixels>,
    pointer: Point<Pixels>,
    /// Where in the row the pointer took hold.
    grab: f32,
    hold: Hold,
    _escape: Option<Subscription>,
}

pub struct TrackList {
    pub tracks: Rc<Vec<Track>>,
    /// Stable row identities, for lists that can hold the same song twice.
    pub keys: Option<Rc<Vec<String>>>,
    pub current: Option<String>,
    pub disabled: bool,
    /// An add-to-playlist button on every row; the menu offers it either way.
    pub show_add: bool,
    /// The mini player's narrower rows.
    pub compact: bool,
    surfaces: fn() -> Surfaces,
    scroll: ScrollHandle,
    /// Where the list starts within the scrolled content, as last laid out.
    origin: Rc<Cell<Option<f32>>>,
    on: Handlers,
    drag: Option<Drag>,
    /// Counts drags, so that each one's slides start out at rest.
    serial: usize,
    dropped: Option<Instant>,
    menu_row: Option<usize>,
    dwell: Option<Task<()>>,
}

impl TrackList {
    /// `scroll` is the box the list scrolls in.
    pub fn new(surfaces: fn() -> Surfaces, scroll: ScrollHandle, on: Handlers) -> Self {
        Self {
            tracks: Rc::default(),
            keys: None,
            current: None,
            disabled: false,
            show_add: false,
            compact: false,
            surfaces,
            scroll,
            origin: Rc::default(),
            on,
            drag: None,
            serial: 0,
            dropped: None,
            menu_row: None,
            dwell: None,
        }
    }

    fn sortable(&self) -> bool {
        self.on.reorder.is_some() && !self.disabled
    }

    /// The list's top edge in the window.
    fn top(&self) -> f32 {
        self.origin.get().unwrap_or(0.) + sticky::offset(&self.scroll)
    }

    fn visible(&self) -> Range<usize> {
        let count = self.tracks.len();
        if self.origin.get().is_none() {
            return 0..count.min(30);
        }
        let view = self.scroll.bounds();
        let from = f32::from(view.top()) - self.top();
        let to = f32::from(view.bottom()) - self.top();
        let start = ((from / ROW).floor() as isize - OVERSCAN).clamp(0, count as isize);
        let end = ((to / ROW).ceil() as isize + OVERSCAN).clamp(start, count as isize);
        start as usize..end as usize
    }

    fn dragged_top(&self, drag: &Drag) -> f32 {
        let last = self.tracks.len().saturating_sub(1) as f32 * ROW;
        (f32::from(drag.pointer.y) - self.top() - drag.grab).clamp(0., last)
    }

    fn press(&mut self, index: usize, at: Point<Pixels>) {
        if self.drag.is_none() {
            self.drag = Some(Drag {
                index,
                to: index,
                start: at,
                pointer: at,
                grab: f32::from(at.y) - self.top() - index as f32 * ROW,
                hold: Hold::Pressed,
                _escape: None,
            });
        }
    }

    fn follow(&mut self, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.drag else { return };
        if matches!(drag.hold, Hold::Settling { .. }) {
            return;
        }
        drag.pointer = pointer;
        if matches!(drag.hold, Hold::Pressed) {
            let moved = pointer - drag.start;
            if f32::from(moved.x).hypot(f32::from(moved.y)) < DRAG_THRESHOLD {
                return;
            }
            drag.hold = Hold::Dragging;
            let list = cx.weak_entity();
            drag._escape = Some(cx.intercept_keystrokes(move |event, _, cx| {
                if event.keystroke.key == "escape" {
                    let _ = list.update(cx, |list, cx| list.release(false, cx));
                    cx.stop_propagation();
                }
            }));
            self.serial += 1;
        }
        self.aim();
        cx.notify();
    }

    fn aim(&mut self) {
        let Some(drag) = &self.drag else { return };
        let to = (self.dragged_top(drag) / ROW).round() as usize;
        let to = to.min(self.tracks.len().saturating_sub(1));
        if let Some(drag) = &mut self.drag {
            drag.to = to;
        }
    }

    fn release(&mut self, commit: bool, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        let from = self.dragged_top(drag);
        let Some(drag) = &mut self.drag else { return };
        match drag.hold {
            Hold::Pressed => {
                self.drag = None;
                return;
            }
            Hold::Settling { .. } => return,
            Hold::Dragging => {}
        }
        // The click that follows the drop must not also play the song.
        self.dropped = Some(Instant::now());
        if !commit {
            drag.to = drag.index;
        }
        let (index, to) = (drag.index, drag.to);
        drag.hold = Hold::Settling {
            from,
            since: Instant::now(),
        };
        drag._escape = None;
        let reorder = self.on.reorder.clone().filter(|_| index != to);
        cx.spawn(async move |list, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = list.update(cx, |list, cx| {
                list.drag = None;
                cx.notify();
            });
            if let Some(reorder) = reorder {
                cx.update(|cx| {
                    if let Some(window) = cx.active_window().or(cx.windows().first().copied()) {
                        let _ = window.update(cx, |_, window, cx| reorder(index, to, window, cx));
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// Near the view's edges the list scrolls by itself, a step per frame.
    fn scroll_along(&mut self, window: &mut Window) {
        let Some(Drag {
            hold: Hold::Dragging,
            pointer,
            ..
        }) = &self.drag
        else {
            return;
        };
        window.request_animation_frame();
        let view = self.scroll.bounds();
        let above = f32::from(view.top()) + EDGE - f32::from(pointer.y);
        let below = f32::from(pointer.y) - (f32::from(view.bottom()) - EDGE);
        let step = |into: f32| (into / EDGE * MAX_SCROLL_STEP).min(MAX_SCROLL_STEP);
        let step = if above > 0. {
            -step(above)
        } else if below > 0. {
            step(below)
        } else {
            return;
        };
        let offset = self.scroll.offset();
        let y = (f32::from(offset.y) - step).clamp(-f32::from(self.scroll.max_offset().y), 0.);
        self.scroll.set_offset(point(offset.x, px(y)));
        self.aim();
    }

    fn play(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let just_dropped = self
            .dropped
            .take()
            .is_some_and(|at| at.elapsed() < Duration::from_millis(400));
        if !just_dropped && !self.disabled {
            let play = self.on.play.clone();
            window.defer(cx, move |window, cx| play(index, window, cx));
        }
    }

    fn open_menu(&mut self, index: usize, at: Point<Pixels>, window: &mut Window) {
        let Some(track) = self.tracks.get(index).cloned() else {
            return;
        };
        self.menu_row = Some(index);
        let count = self.tracks.len();
        let spotify = track.provider == Provider::Spotify;
        let surfaces = (self.surfaces)();

        let play = self.on.play.clone();
        let mut playing = vec![
            Item::new("Play", Icon::Play, move |window, cx| {
                play(index, window, cx)
            })
            .filled(),
        ];
        // A playlist Orion plays itself ignores Spotify's queue.
        if spotify && !SESSION.read().local {
            let uri = track.uri.clone();
            playing.push(Item::new("Add to queue", Icon::Queue, move |window, _| {
                let uri = uri.clone();
                let work = async move { client::add_to_queue(&uri).await };
                overlay::report(work, "Added to queue", window);
            }));
        }

        let added = track.clone();
        let mut library = vec![Item::new(
            "Add to playlist…",
            Icon::ListPlus,
            move |window, cx| {
                Picker::open(added.clone(), surfaces, window, cx);
            },
        )];
        if spotify {
            let id = track.id.clone();
            library.push(Item::new(
                "Save to Liked Songs",
                Icon::Heart,
                move |window, _| {
                    let id = id.clone();
                    let work = async move { client::save_track(&id).await };
                    overlay::report(work, "Saved to Liked Songs", window);
                },
            ));
        }

        let mut arranging = Vec::new();
        if let Some(reorder) = self.on.reorder.as_ref().filter(|_| count > 1) {
            let (up, down) = (reorder.clone(), reorder.clone());
            arranging.push(
                Item::new("Move to top", Icon::ArrowLineUp, move |w, cx| {
                    up(index, 0, w, cx)
                })
                .disabled(self.disabled || index == 0),
            );
            arranging.push(
                Item::new("Move to bottom", Icon::ArrowLineDown, move |window, cx| {
                    down(index, count - 1, window, cx)
                })
                .disabled(self.disabled || index == count - 1),
            );
        }
        if let Some(remove) = self
            .on
            .remove
            .clone()
            .filter(|_| track.provider.is_self_played())
        {
            arranging.push(
                Item::new(
                    "Remove from this playlist",
                    Icon::Trash,
                    move |window, cx| remove(index, window, cx),
                )
                .danger()
                .disabled(self.disabled),
            );
        }

        let mut elsewhere = Vec::new();
        if let (Some(search), Some(artist)) = (self.on.search.clone(), track.artists.first()) {
            let name = artist.name.clone();
            elsewhere.push(Item::new(
                format!("Search “{name}”"),
                Icon::MagnifyingGlass,
                move |window, cx| search(name.clone(), window, cx),
            ));
        }
        if let Some(url) = track_url(&track) {
            let page = url.clone();
            elsewhere.push(Item::new(
                format!("Open in {}", track.provider.label()),
                Icon::ArrowSquareOut,
                move |_, cx| cx.open_url(&page),
            ));
            elsewhere.push(Item::new("Copy link", Icon::Copy, move |window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                overlay::toast("Link copied", window.window_handle().window_id(), cx);
            }));
        }
        overlay::open_menu(at, vec![playing, library, arranging, elsewhere], window);
    }

    fn row(&self, index: usize, menu_open: bool, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let on = (self.surfaces)();
        let track = &self.tracks[index];
        let key = self
            .keys
            .as_ref()
            .and_then(|keys| keys.get(index))
            .unwrap_or(&track.uri);
        let is_current = self.current.as_ref() == Some(key);
        let has_menu = menu_open && self.menu_row == Some(index);
        let sorting = self
            .drag
            .as_ref()
            .is_some_and(|drag| !matches!(drag.hold, Hold::Pressed));
        let dragged = sorting && self.drag.as_ref().is_some_and(|drag| drag.index == index);
        let group = SharedString::from(format!("track-{index}"));
        let cover = if self.compact { 34. } else { 44. };
        let loads = track.resolver_ref().is_some();
        let sortable = self.sortable();
        let pressed = track.clone();
        let dwelt = track.clone();
        let shown = |shown: bool, group: &SharedString| {
            let group = group.clone();
            move |item: Div| match shown {
                true => item,
                false => item.opacity(0.).group_hover(group, |item| item.opacity(1.)),
            }
        };
        let small = |id: (&'static str, usize)| {
            button(id, on.text)
                .w(px(28.))
                .h(px(32.))
                .rounded(px(4.))
                .text_color(on.muted)
                .hover(move |button| button.text_color(on.text).bg(on.strong))
                // A press here is not the start of a drag.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        div()
            .id(ElementId::NamedInteger("track".into(), index as u64))
            .group(group.clone())
            .absolute()
            .left_0()
            .right_0()
            .h(px(ROW))
            .flex()
            .items_center()
            .gap(px(if self.compact { 4. } else { 8. }))
            .px(px(6.))
            .rounded(px(match on.skin {
                Some(Skin::LiquidGlass) => 14.,
                _ => dress::thumb_radius(6., &on),
            }))
            .when(has_menu, |row| row.bg(on.surface))
            .when(!sorting, |row| row.hover(move |row| row.bg(on.surface)))
            .when(dragged, |row| {
                row.bg(on.raised).shadow(vec![
                    shadow(0., 12., 32., black(0.5)),
                    BoxShadow::new(px(0.), px(0.), on.border).spread_radius(px(1.)),
                ])
            })
            .when(sortable, |row| {
                let style = if sorting {
                    CursorStyle::ClosedHand
                } else {
                    CursorStyle::OpenHand
                };
                row.cursor(style)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |list, event: &MouseDownEvent, _, _| {
                    // The press starts the load; the click only follows a moment later.
                    if loads {
                        session::prefetch([&pressed]);
                    }
                    if list.sortable() {
                        list.press(index, event.position);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |list, event: &MouseDownEvent, window, cx| {
                    list.open_menu(index, event.position, window);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .when(loads, |row| {
                row.on_hover(cx.listener(move |list, over: &bool, _, cx| {
                    let track = dwelt.clone();
                    list.dwell = over.then(|| {
                        later(cx, PREFETCH_DELAY, move |_, _| session::prefetch([&track]))
                    });
                }))
            })
            .when(sortable, |row| {
                row.child(
                    div()
                        .flex()
                        .flex_none()
                        .w(px(14.))
                        .justify_center()
                        .text_color(if dragged { on.text } else { on.dim })
                        .map(shown(dragged, &group))
                        .child(icon(Icon::DotsSixVertical, 16., Weight::Bold)),
                )
            })
            .child(
                button(("play", index), on.text)
                    .flex_1()
                    .min_w_0()
                    .justify_start()
                    .gap(px(if self.compact { 7. } else { 12. }))
                    .py(px(7.))
                    .when(sortable, |play| {
                        play.cursor(match sorting {
                            true => CursorStyle::ClosedHand,
                            false => CursorStyle::PointingHand,
                        })
                    })
                    .on_click(cx.listener(move |list, _, window, cx| list.play(index, window, cx)))
                    .child(dress::framed(
                        art(
                            track.cover(160),
                            cover,
                            dress::thumb_radius(4., &on),
                            on.surface,
                            icon(Icon::Play, 20., Weight::Regular),
                        ),
                        &on,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .truncate()
                                    .face(13., 600)
                                    .when(is_current, |name| name.text_color(on.accent))
                                    .dress(&on, |name, skin| match skin {
                                        Skin::Editorial => {
                                            name.font_family(dress::SERIF).text_size(px(15.))
                                        }
                                        _ => name,
                                    })
                                    .map(|name| match on.skin {
                                        Some(Skin::Neon) if is_current => name.child(dress::lit(
                                            track.name.clone(),
                                            0.,
                                            10.,
                                            on.accent.opacity(0.7),
                                        )),
                                        _ => name.child(track.name.clone()),
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(on.muted)
                                    .child(track.artist_line()),
                            ),
                    ),
            )
            .child(
                badge(track.provider, 19.)
                    .id(("source", index))
                    .tooltip(tip(track.provider.label())),
            )
            .when(!self.compact, |row| {
                row.child(
                    div()
                        .flex_none()
                        .min_w(px(35.))
                        .text_right()
                        .text_size(px(12.))
                        .text_color(on.muted)
                        .child(clock(track.duration_ms)),
                )
            })
            .when(self.show_add, |row| {
                let track = track.clone();
                row.child(
                    small(("add", index))
                        .tooltip(tip("Add to playlist"))
                        .on_click(move |_, window, cx| {
                            Picker::open(track.clone(), on, window, cx);
                        })
                        .child(icon(Icon::Plus, 18., Weight::Regular)),
                )
            })
            .child(
                div().flex_none().map(shown(has_menu, &group)).child(
                    small(("more", index))
                        .tooltip(tip("More options"))
                        .on_click(
                            cx.listener(move |list, event: &gpui::ClickEvent, window, cx| {
                                list.open_menu(
                                    index,
                                    event.position() + point(px(0.), px(12.)),
                                    window,
                                );
                                cx.notify();
                            }),
                        )
                        .child(icon(Icon::DotsThree, 20., Weight::Bold)),
                ),
            )
    }
}

impl Render for TrackList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.scroll_along(window);
        let menu_open = overlay::is_open(window);
        let visible = self.visible();
        let count = self.tracks.len();
        let lifted = self.drag.as_ref().and_then(|drag| {
            let top = match drag.hold {
                Hold::Pressed => return None,
                Hold::Dragging => self.dragged_top(drag),
                Hold::Settling { from, since } => {
                    window.request_animation_frame();
                    let along = since.elapsed().as_secs_f32() / SETTLE.as_secs_f32();
                    let along = Easing::CubicBezier(0.2, 0., 0., 1.).apply(along.min(1.));
                    from + (drag.to as f32 * ROW - from) * along
                }
            };
            (drag.index < count).then_some((drag.index, drag.to, top))
        });
        let mut rows = Vec::with_capacity(visible.len() + 1);
        for index in visible {
            let shift = match lifted {
                Some((from, ..)) if from == index => continue,
                Some((from, to, _)) => {
                    let shift = if from < index && index <= to {
                        -ROW
                    } else if to <= index && index < from {
                        ROW
                    } else {
                        0.
                    };
                    let key = SharedString::from(format!("slide-{}-{index}", self.serial));
                    let slide = Tween::new(0.2, Easing::CubicBezier(0.2, 0., 0., 1.));
                    animate(window, cx, ElementId::from(key), shift, slide)
                }
                None => 0.,
            };
            rows.push(
                self.row(index, menu_open, cx)
                    .top(px(index as f32 * ROW + shift)),
            );
        }
        if let Some((index, _, top)) = lifted {
            rows.push(self.row(index, menu_open, cx).top(px(top)));
        }

        let (origin, scroll) = (self.origin.clone(), self.scroll.clone());
        let (list, pressed) = (cx.entity(), self.drag.is_some());
        let watch = canvas(
            move |bounds, window, cx| {
                let top = f32::from(bounds.top() - scroll.offset().y);
                if origin.get().is_none_or(|known| (known - top).abs() > 1.) {
                    origin.set(Some(top));
                    window.defer(cx, |window, _| window.refresh());
                }
            },
            move |_, _, window, _| {
                if pressed {
                    follow_pointer(&list, window);
                }
            },
        )
        .absolute()
        .size_full();
        div()
            .relative()
            .w_full()
            .h(px(count as f32 * ROW))
            .child(watch)
            .children(rows)
    }
}

fn follow_pointer(list: &Entity<TrackList>, window: &mut Window) {
    window.on_mouse_event({
        let list = list.clone();
        move |event: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                list.update(cx, |list, cx| match event.pressed_button {
                    Some(MouseButton::Left) => list.follow(event.position, cx),
                    _ => list.release(true, cx),
                });
            }
        }
    });
    let list = list.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
            list.update(cx, |list, cx| list.release(true, cx));
        }
    });
}
