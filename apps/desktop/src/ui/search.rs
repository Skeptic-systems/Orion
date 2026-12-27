//! Searching all sources, and browsing the Jellyfin library.

use crate::model::{Provider, Track};
use crate::search::{self as sources, CONNECTIONS, Collection, Cursor};
use crate::session::{self, Command};
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::dress::{self, tabs};
use crate::ui::memory;
use crate::ui::theme::{Surfaces, black};
use crate::ui::tracks::{Handlers, TrackList, provider_color, provider_icon};
use crate::ui::widgets::{
    Face, art, button, columns, empty, error_box, fetch, later, spinner, tip,
};
use egpui::text_input::{TextInput, TextInputEvent};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, Entity, ScrollHandle, SharedString, Subscription, Task, Window, div,
    px,
};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

/// Results whose audio starts loading as soon as a search returns.
const PREFETCH_RESULTS: usize = 5;
const SOURCES: [Provider; 4] = [
    Provider::Spotify,
    Provider::Youtube,
    Provider::Soundcloud,
    Provider::Jellyfin,
];

fn hint(source: Provider) -> SharedString {
    let connected = CONNECTIONS.read();
    match source {
        Provider::Youtube if !connected.youtube => {
            "Searching as a guest. Sign in under Settings → Connections for higher rates."
        }
        Provider::Soundcloud => {
            "Searching as a guest. Sign in under Settings → Connections for Go+ and private tracks."
        }
        Provider::Jellyfin if connected.jellyfin.is_none() => {
            "Connect your Jellyfin server under Settings → Connections"
        }
        source => source.label(),
    }
    .into()
}

fn play(track: Track) {
    session::send(Command::Track {
        track,
        position_ms: 0,
    });
}

fn tab(id: &'static str, index: usize, chosen: bool, on: Surfaces) -> gpui::Stateful<Div> {
    dress::tab(button((id, index), on.text), &on)
        .gap(px(7.))
        .px(px(14.))
        .py(px(7.))
        .face(13., 600)
        .text_color(if chosen { on.text } else { on.muted })
        .when(chosen, |tab| tab.bg(on.text.opacity(0.14)))
}

pub struct Search {
    source: Provider,
    query: String,
    input: Entity<TextInput>,
    tracks: Vec<Track>,
    next: Option<Cursor>,
    loading: bool,
    error: Option<String>,
    /// Counts searches; what an older one still finds is dropped.
    run: usize,
    typing: Option<Task<()>>,
    /// The main window remembers searches, the mini player does not.
    remembers: bool,
    surfaces: fn() -> Surfaces,
    list: Entity<TrackList>,
    library: Entity<Library>,
    _input: Subscription,
}

impl Search {
    pub fn new(
        surfaces: fn() -> Surfaces,
        remembers: bool,
        scroll: ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new(window, cx).placeholder("Search"));
        let on_input = cx.subscribe(&input, |this, input, event, cx| match event {
            TextInputEvent::Change => {
                this.query = input.read(cx).value().to_string();
                this.search(cx);
            }
            TextInputEvent::Enter => this.remember(),
            _ => {}
        });
        let this = cx.weak_entity();
        let (played, searched) = (this.clone(), this);
        let list = cx.new(|_| {
            let on = Handlers {
                play: Rc::new(move |index, _, cx| {
                    let _ = played.update(cx, |this, _| {
                        this.remember();
                        if let Some(track) = this.tracks.get(index) {
                            play(track.clone());
                        }
                    });
                }),
                reorder: None,
                remove: None,
                search: Some(Rc::new(move |query, _, cx| {
                    let _ = searched.update(cx, |this, cx| this.set_query(&query, cx));
                })),
            };
            let mut list = TrackList::new(surfaces, scroll.clone(), on);
            list.show_add = true;
            list.compact = !remembers;
            list
        });
        Self {
            source: Provider::Spotify,
            query: String::new(),
            input,
            tracks: Vec::new(),
            next: None,
            loading: false,
            error: None,
            run: 0,
            typing: None,
            remembers,
            surfaces,
            list,
            library: cx.new(|cx| Library::new(surfaces, scroll, cx)),
            _input: on_input,
        }
    }

    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_value(query, cx));
        self.query = query.to_string();
        self.search(cx);
    }

    /// Recorded on Enter and on play rather than at every key, so the list
    /// holds searches the user meant instead of every prefix they typed.
    fn remember(&self) {
        if self.remembers {
            memory::remember_search(&self.query);
        }
    }

    fn show(&mut self, cx: &mut Context<Self>) {
        let tracks = Rc::new(self.tracks.clone());
        self.list.update(cx, |list, cx| {
            list.tracks = tracks;
            cx.notify();
        });
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.run += 1;
        self.tracks.clear();
        self.next = None;
        self.error = None;
        self.loading = false;
        self.show(cx);
        cx.notify();
        self.typing = (!self.query.trim().is_empty()).then(|| {
            later(cx, Duration::from_millis(300), |this, cx| {
                this.load(None, cx)
            })
        });
    }

    fn load(&mut self, from: Option<Cursor>, cx: &mut Context<Self>) {
        self.loading = true;
        let first = from.is_none();
        let (run, source, query) = (self.run, self.source, self.query.trim().to_string());
        let work = async move { sources::page(source, &query, from).await };
        fetch(cx, work, move |this, page, cx| {
            if run != this.run {
                return;
            }
            this.loading = false;
            match page {
                Ok(page) => {
                    if first {
                        // The top hits are the likeliest clicks.
                        session::prefetch(page.tracks.iter().take(PREFETCH_RESULTS));
                    }
                    let known: HashSet<String> =
                        this.tracks.iter().map(|track| track.uri.clone()).collect();
                    let new = page
                        .tracks
                        .into_iter()
                        .filter(|track| !known.contains(&track.uri));
                    this.tracks.extend(new);
                    this.next = page.next;
                    this.show(cx);
                }
                Err(error) => this.error = Some(error),
            }
        });
        cx.notify();
    }

    fn choose(&mut self, source: Provider, cx: &mut Context<Self>) {
        if self.source != source {
            self.source = source;
            self.search(cx);
        }
    }

    fn toolbar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let on = (self.surfaces)();
        let has_server = CONNECTIONS.read().jellyfin.is_some();
        let focused = self.input.read(cx).is_focused(window);
        self.input
            .update(cx, |input, _| input.set_placeholder_color(on.dim));
        let input = self.input.clone();
        let line = |field: gpui::Stateful<Div>| {
            field.border_1().border_color(if focused {
                on.text.opacity(0.32)
            } else {
                black(0.)
            })
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(12.))
            .mb(px(16.))
            .child(
                tabs(&on).children(SOURCES.into_iter().enumerate().map(|(index, source)| {
                    let chosen = self.source == source;
                    let mark = icon(provider_icon(source), 18., Weight::Regular);
                    tab("source", index, chosen, on)
                        .tooltip(tip(hint(source)))
                        // Only Jellyfin can be unavailable: the others search as a guest.
                        .map(|tab| match source == Provider::Jellyfin && !has_server {
                            true => tab.opacity(0.4).cursor_not_allowed(),
                            false => tab.hover(move |tab| tab.text_color(on.text)).on_click(
                                cx.listener(move |this, _, _, cx| this.choose(source, cx)),
                            ),
                        })
                        .child(match chosen {
                            true => mark.text_color(provider_color(source)),
                            false => mark,
                        })
                        .child(source.label())
                })),
            )
            .child(
                dress::field(div().id("search-field"), focused, line, &on)
                    .flex()
                    .items_center()
                    .flex_grow_1()
                    .flex_shrink_1()
                    .flex_basis(px(220.))
                    .min_w_0()
                    .gap(px(10.))
                    .px(px(16.))
                    .py(px(10.))
                    .text_color(if focused { on.text } else { on.muted })
                    .cursor_text()
                    .on_click(move |_, window, cx| {
                        input.update(cx, |input, cx| input.focus(window, cx));
                    })
                    .child(icon(Icon::MagnifyingGlass, 20., Weight::Regular))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(on.text)
                            .child(self.input.clone()),
                    )
                    .when(self.loading, |field| {
                        field.child(spinner(18., Weight::Regular))
                    }),
            )
    }

    fn history(&self, terms: Vec<String>, cx: &mut Context<Self>) -> Div {
        let on = (self.surfaces)();
        let rows = terms.into_iter().enumerate().map(|(index, term)| {
            let group = SharedString::from(format!("history-{index}"));
            let (searched, forgotten) = (term.clone(), term.clone());
            div()
                .group(group.clone())
                .flex()
                .items_center()
                .rounded(px(8.))
                .hover(move |row| row.bg(on.surface))
                .child(
                    button(("history", index), on.text)
                        .flex_1()
                        .min_w_0()
                        .justify_start()
                        .gap(px(12.))
                        .min_h(px(42.))
                        .px(px(12.))
                        .face(14., 600)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_query(&searched, cx)))
                        .child(icon(Icon::ClockCounterClockwise, 16., Weight::Bold))
                        .child(div().truncate().child(term)),
                )
                .child(
                    button(("forget", index), on.text)
                        .w(px(32.))
                        .min_h(px(42.))
                        .text_color(on.muted)
                        .opacity(0.)
                        .group_hover(group, |button| button.opacity(1.))
                        .on_click(move |_, _, cx| {
                            memory::forget_search(&forgotten);
                            cx.refresh_windows();
                        })
                        .child(icon(Icon::X, 14., Weight::Bold)),
                )
        });
        div()
            .child(dress::headed(&on).child(dress::heading("Recent searches", &on)))
            .child(div().flex().flex_col().gap(px(2.)).children(rows))
    }
}

impl Render for Search {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on = (self.surfaces)();
        if self.source == Provider::Jellyfin && CONNECTIONS.read().jellyfin.is_none() {
            self.choose(Provider::Spotify, cx);
        }
        let idle = self.query.trim().is_empty();
        let history = if self.remembers {
            memory::searches()
        } else {
            Vec::new()
        };
        let results: AnyElement = if idle && self.source == Provider::Jellyfin {
            self.library.clone().into_any_element()
        } else if idle && !history.is_empty() {
            self.history(history, cx).into_any_element()
        } else {
            div()
                .child(self.list.clone())
                .when(!self.loading && self.tracks.is_empty(), |results| {
                    results.child(empty(if idle { "Search music" } else { "No results" }, &on))
                })
                .when(self.next.is_some(), |results| {
                    results.child(
                        div().flex().justify_center().my(px(20.)).child(
                            button("more-results", on.text)
                                .text_size(px(13.))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !this.loading {
                                        this.load(this.next.clone(), cx);
                                    }
                                }))
                                .child("Load more"),
                        ),
                    )
                })
                .into_any_element()
        };
        div()
            .min_w_0()
            .text_color(on.text)
            .child(self.toolbar(window, cx))
            .children(self.error.clone().map(|error| error_box(error, &on)))
            .child(results)
    }
}

// The Jellyfin library ------------------------------------------------------------------

/// Albums and playlists as covers, and the songs of whichever one is open.
struct Library {
    albums: bool,
    items: Vec<Collection>,
    open: Option<Collection>,
    tracks: Vec<Track>,
    loading: bool,
    asked: bool,
    error: Option<String>,
    run: usize,
    surfaces: fn() -> Surfaces,
    scroll: ScrollHandle,
    list: Entity<TrackList>,
}

impl Library {
    fn new(surfaces: fn() -> Surfaces, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        let this = cx.weak_entity();
        let list = cx.new(|_| {
            let on = Handlers {
                play: Rc::new(move |index, _, cx| {
                    let _ = this.update(cx, |this: &mut Self, _| {
                        if let Some(track) = this.tracks.get(index) {
                            play(track.clone());
                        }
                    });
                }),
                reorder: None,
                remove: None,
                search: None,
            };
            let mut list = TrackList::new(surfaces, scroll.clone(), on);
            list.show_add = true;
            list
        });
        Self {
            albums: true,
            items: Vec::new(),
            open: None,
            tracks: Vec::new(),
            loading: false,
            asked: false,
            error: None,
            run: 0,
            surfaces,
            scroll,
            list,
        }
    }

    fn load(&mut self, albums: bool, cx: &mut Context<Self>) {
        self.albums = albums;
        self.asked = true;
        self.loading = true;
        self.error = None;
        self.run += 1;
        let run = self.run;
        fetch(cx, sources::collections(albums), move |this, items, _| {
            if run == this.run {
                this.loading = false;
                match items {
                    Ok(items) => this.items = items,
                    Err(error) => this.error = Some(error),
                }
            }
        });
    }

    fn open(&mut self, collection: Collection, cx: &mut Context<Self>) {
        self.open = Some(collection.clone());
        self.fill(Vec::new(), cx);
        self.loading = true;
        self.error = None;
        self.run += 1;
        let run = self.run;
        let work = async move { sources::collection_tracks(&collection).await };
        fetch(cx, work, move |this, tracks, cx| {
            if run == this.run {
                this.loading = false;
                match tracks {
                    Ok(tracks) => this.fill(tracks, cx),
                    Err(error) => this.error = Some(error),
                }
            }
        });
        cx.notify();
    }

    fn fill(&mut self, tracks: Vec<Track>, cx: &mut Context<Self>) {
        self.tracks = tracks.clone();
        self.list
            .update(cx, |list, _| list.tracks = Rc::new(tracks));
    }

    fn opened(&self, open: &Collection, cx: &mut Context<Self>) -> Div {
        let on = (self.surfaces)();
        let url = (!open.image.is_empty()).then_some(open.image.as_str());
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_w_0()
                    .child(back_button(&on).on_click(cx.listener(|this, _, _, cx| {
                        this.open = None;
                        this.run += 1;
                        this.loading = false;
                        cx.notify();
                    })))
                    .child(match url {
                        Some(url) => art(Some(url), 64., 6., on.surface, div()).into_any_element(),
                        None => icon(Icon::MusicNotes, 26., Weight::Regular).into_any_element(),
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().face(18., 700).child(open.name.clone()))
                            .child(
                                div()
                                    .mt(px(2.))
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(on.muted)
                                    .child(open.about()),
                            ),
                    )
                    .child(
                        dress::play_mark(button("play-collection", on.text), false, &on)
                            .size(px(48.))
                            .map(|start| match self.tracks.first().cloned() {
                                Some(track) => start.on_click(move |_, _, _| play(track.clone())),
                                None => start.opacity(0.5).cursor_default(),
                            })
                            .child(icon(Icon::Play, 18., Weight::Fill)),
                    ),
            )
            .child(self.list.clone())
            .when(!self.loading && self.tracks.is_empty(), |view| {
                view.child(empty("No songs here", &on))
            })
    }

    fn grid(&self, cx: &mut Context<Self>) -> Div {
        let on = (self.surfaces)();
        let width = f32::from(self.scroll.bounds().size.width) - 74.;
        let none = if self.albums {
            "No albums on your server"
        } else {
            "No playlists on your server"
        };
        let options = [(true, "Albums"), (false, "Playlists")];
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .child(tabs(&on).children(options.map(|(albums, label)| {
                        tab("library", albums as usize, self.albums == albums, on)
                            .hover(move |tab| tab.text_color(on.text))
                            .on_click(cx.listener(move |this, _, _, cx| this.load(albums, cx)))
                            .child(label)
                    }))),
            )
            .child(
                div()
                    .grid()
                    .grid_cols(columns(width, 152., 14.))
                    .gap(px(14.))
                    .children(self.items.iter().enumerate().map(|(index, item)| {
                        let chosen = item.clone();
                        let url = (!item.image.is_empty()).then_some(item.image.as_str());
                        card(("collection", index), url, &item.name, item.about(), &on).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.open(chosen.clone(), cx);
                            }),
                        )
                    })),
            )
            .when(!self.loading && self.items.is_empty(), |view| {
                view.child(empty(none, &on))
            })
    }
}

/// A cover with a name and a line about it underneath.
pub fn card(
    id: impl Into<gpui::ElementId>,
    url: Option<&str>,
    name: &str,
    about: String,
    on: &Surfaces,
) -> gpui::Stateful<Div> {
    let on = *on;
    let id = id.into();
    let group = SharedString::from(id.to_string());
    let radius = dress::cover_radius(&on);
    dress::card(button(id, on.text).p(px(12.)), &on)
        .group(group.clone())
        .flex_col()
        .items_stretch()
        .justify_start()
        .min_w_0()
        .child(
            dress::cover(div().relative(), group, &on)
                .flex()
                .items_center()
                .justify_center()
                .w_full()
                .aspect_square()
                .mb(px(12.))
                .overflow_hidden()
                .bg(on.strong)
                .text_color(on.dim)
                .map(|cover| match url {
                    Some(url) => cover.child(super::images::picture(url, radius)),
                    None => cover.child(icon(Icon::Playlist, 42., Weight::Regular)),
                }),
        )
        .child(dress::title(name.to_string(), &on))
        .child(
            div()
                .truncate()
                .face(12., 500)
                .text_color(on.muted)
                .child(about),
        )
}

pub fn back_button(on: &Surfaces) -> gpui::Stateful<Div> {
    let on = *on;
    dress::back_button(button("back", on.text), &on)
        .size(px(36.))
        .rounded_full()
        .text_color(on.text)
        .hover(move |button| button.bg(on.text.opacity(0.18)))
        .active(|button| button.opacity(0.8))
        .tooltip(tip("Back"))
        .child(icon(Icon::ArrowLeft, 18., Weight::Bold))
}

impl Render for Library {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.asked {
            self.load(true, cx);
        }
        let on = (self.surfaces)();
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .min_w_0()
            .children(self.error.clone().map(|error| error_box(error, &on)))
            .child(match self.open.clone() {
                Some(open) => self.opened(&open, cx),
                None => self.grid(cx),
            })
            .when(self.loading, |view| {
                view.child(spinner(22., Weight::Regular))
            })
    }
}
