//! The songs of one playlist, in Orion's own order.

use crate::host;
use crate::library::{self, Edit, Entry, LocalPlaylist};
use crate::model::{Playlist, Track};
use crate::session::{self, Command, SESSION};
use crate::shuffle::SHUFFLE;
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::theme::{Surfaces, color};
use crate::ui::tracks::{Handlers, TrackList};
use crate::ui::widgets::{button, empty, error_box, fetch, spinner, tip};
use gpui::prelude::*;
use gpui::{Context, Entity, ScrollHandle, Window, div, px};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

/// How many of a playlist's self-played songs start loading when it opens.
const PREFETCH_ON_OPEN: usize = 3;

/// The edit as it will be stored, shown at once instead of after the disk.
fn apply(entries: &mut Vec<Entry>, action: &Edit) {
    let place = |entries: &[Entry], id: &str| entries.iter().position(|e| e.entry_id == *id);
    match action {
        Edit::Remove { entry_id } => entries.retain(|entry| entry.entry_id != *entry_id),
        Edit::Move {
            entry_id,
            before_id,
        } if before_id.as_ref() != Some(entry_id) => {
            let Some(from) = place(entries, entry_id) else {
                return;
            };
            let moved = entries.remove(from);
            let to = before_id.as_ref().and_then(|id| place(entries, id));
            entries.insert(to.unwrap_or(entries.len()), moved);
        }
        _ => {}
    }
}

pub struct PlaylistTracks {
    pub playlist: Playlist,
    saved: Option<LocalPlaylist>,
    /// The last state the store confirmed. Edits build on it, one after another.
    confirmed: Option<LocalPlaylist>,
    edits: VecDeque<Edit>,
    /// Songs shown while a playlist opened for the first time is still loading.
    preview: Vec<Track>,
    loading: bool,
    error: Option<String>,
    prefetched: bool,
    surfaces: fn() -> Surfaces,
    compact: bool,
    list: Entity<TrackList>,
}

impl PlaylistTracks {
    pub fn new(
        playlist: Playlist,
        surfaces: fn() -> Surfaces,
        compact: bool,
        scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.weak_entity();
        let (played, moved, removed) = (this.clone(), this.clone(), this);
        let list = cx.new(|_| {
            let on = Handlers {
                play: Rc::new(move |index, _, cx| {
                    let _ = played.update(cx, |this, _| this.play(index));
                }),
                reorder: Some(Rc::new(move |from, to, _, cx| {
                    let _ = moved.update(cx, |this, cx| this.reorder(from, to, cx));
                })),
                remove: Some(Rc::new(move |index, _, cx| {
                    let _ = removed.update(cx, |this, cx| this.remove(index, cx));
                })),
                search: None,
            };
            let mut list = TrackList::new(surfaces, scroll, on);
            list.compact = compact;
            list
        });
        let mut this = Self {
            playlist,
            saved: None,
            confirmed: None,
            edits: VecDeque::new(),
            preview: Vec::new(),
            loading: true,
            error: None,
            prefetched: false,
            surfaces,
            compact,
            list,
        };
        this.load(cx);
        this.watch(cx);
        this
    }

    /// Reads the stored copy, then brings it in line with Spotify.
    fn load(&mut self, cx: &mut Context<Self>) {
        let id = self.playlist.id.clone();
        fetch(
            cx,
            async move { library::read(&id).await },
            |this, stored, cx| {
                let stored = match stored {
                    Ok(stored) => stored,
                    Err(error) => {
                        this.error = Some(error);
                        this.loading = false;
                        return this.fill(cx);
                    }
                };
                this.accept(stored.clone(), cx);
                // Nothing stored yet: show the songs page by page as they arrive.
                let show_pages = stored.entries.is_empty();
                let (pages, incoming) = async_channel::unbounded::<Vec<Track>>();
                cx.spawn(async move |this, cx| {
                    while let Ok(page) = incoming.recv().await {
                        let shown = this.update(cx, |this, cx| {
                            if show_pages && this.loading {
                                this.preview.extend(page);
                                this.fill(cx);
                            }
                        });
                        if shown.is_err() {
                            break;
                        }
                    }
                })
                .detach();
                let id = this.playlist.id.clone();
                // Once the view is gone nobody receives, which ends the loading.
                let work = async move {
                    library::refresh(&id, Some(stored), |page| pages.try_send(page).is_ok()).await
                };
                fetch(cx, work, |this, synced, cx| {
                    this.loading = false;
                    this.preview.clear();
                    match synced {
                        Ok(synced) => this.accept(synced, cx),
                        Err(error) => this.error = Some(error),
                    }
                    this.fill(cx);
                });
            },
        );
    }

    /// The event only says that a playlist changed; the newer copy is read back.
    fn watch(&self, cx: &mut Context<Self>) {
        let (changed, changes) = async_channel::unbounded();
        let id = self.playlist.id.clone();
        host::listen_while("local-playlist-changed", move |change| {
            if change["playlistId"].as_str() == Some(&id) {
                return changed
                    .try_send(change["revision"].as_u64().unwrap_or(u64::MAX))
                    .is_ok();
            }
            !changed.is_closed()
        });
        cx.spawn(async move |this, cx| {
            while let Ok(revision) = changes.recv().await {
                let gone = this.update(cx, |this, cx| {
                    let known = this
                        .confirmed
                        .as_ref()
                        .is_some_and(|k| k.revision >= revision);
                    if !known && this.edits.is_empty() {
                        let id = this.playlist.id.clone();
                        fetch(
                            cx,
                            async move { library::read(&id).await },
                            |this, stored, cx| {
                                if let Ok(stored) = stored {
                                    this.accept(stored, cx);
                                }
                            },
                        );
                    }
                });
                if gone.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn accept(&mut self, next: LocalPlaylist, cx: &mut Context<Self>) {
        let stale = self.confirmed.as_ref().is_some_and(|known| {
            known.account_id != next.account_id || known.revision > next.revision
        });
        if next.playlist_id != self.playlist.id || stale {
            return;
        }
        // While edits are on their way the order the user made stays on screen.
        if self.edits.is_empty() {
            self.saved = Some(next.clone());
        }
        self.confirmed = Some(next);
        self.fill(cx);
    }

    fn fill(&mut self, cx: &mut Context<Self>) {
        let entries = self
            .saved
            .as_ref()
            .map(|saved| saved.entries.as_slice())
            .unwrap_or(&[]);
        let previewing = entries.is_empty() && !self.preview.is_empty();
        let (tracks, keys): (Vec<Track>, Vec<String>) = if previewing {
            let key = |(index, track): (usize, &Track)| {
                let key = track.playlist_key.clone();
                (
                    track.clone(),
                    key.unwrap_or_else(|| format!("{}#{index}", track.uri)),
                )
            };
            self.preview.iter().enumerate().map(key).unzip()
        } else {
            entries
                .iter()
                .map(|entry| (entry.track.clone(), entry.entry_id.clone()))
                .unzip()
        };
        if !previewing && !tracks.is_empty() && !self.prefetched {
            self.prefetched = true;
            let own = tracks.iter().filter(|track| track.resolver_ref().is_some());
            session::prefetch(own.take(PREFETCH_ON_OPEN));
        }
        let disabled = previewing || entries.is_empty();
        self.list.update(cx, |list, cx| {
            list.tracks = Rc::new(tracks);
            list.keys = Some(Rc::new(keys));
            list.disabled = disabled;
            cx.notify();
        });
        cx.notify();
    }

    fn edit(&mut self, action: Edit, cx: &mut Context<Self>) {
        if self.confirmed.is_none() {
            return;
        }
        if let Some(saved) = &mut self.saved {
            apply(&mut saved.entries, &action);
            saved.customized = true;
        }
        self.error = None;
        self.edits.push_back(action);
        if self.edits.len() == 1 {
            self.store_next(cx);
        }
        self.fill(cx);
    }

    fn store_next(&mut self, cx: &mut Context<Self>) {
        let (Some(action), Some(base)) = (self.edits.front().cloned(), self.confirmed.clone())
        else {
            return;
        };
        let work = async move {
            match library::edit(&base, action).await {
                Ok(next) => (Some(next), None),
                Err(error) => (library::read(&base.playlist_id).await.ok(), Some(error)),
            }
        };
        fetch(cx, work, |this, (next, error), cx| {
            this.edits.pop_front();
            if next.is_some() {
                this.confirmed = next;
            }
            if error.is_some() {
                this.error = error;
            }
            match this.edits.is_empty() {
                true => this.saved = this.confirmed.clone(),
                false => this.store_next(cx),
            }
            this.fill(cx);
        });
    }

    fn reorder(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let Some(saved) = &self.saved else { return };
        let Some(entry) = saved.entries.get(from).filter(|_| from != to) else {
            return;
        };
        let before = saved.entries.get(if to > from { to + 1 } else { to });
        let before_id = before.map(|entry| entry.entry_id.clone());
        self.edit(
            Edit::Move {
                entry_id: entry.entry_id.clone(),
                before_id,
            },
            cx,
        );
    }

    fn remove(&mut self, index: usize, cx: &mut Context<Self>) {
        let entry = self
            .saved
            .as_ref()
            .and_then(|saved| saved.entries.get(index));
        if let Some(entry_id) = entry.map(|entry| entry.entry_id.clone()) {
            self.edit(Edit::Remove { entry_id }, cx);
        }
    }

    fn play(&self, index: usize) {
        let Some(saved) = &self.saved else { return };
        let Some(entry) = saved.entries.get(index) else {
            return;
        };
        session::send(Command::Playlist {
            entry_id: entry.entry_id.clone(),
            playlist: Arc::new(saved.clone()),
            shuffle: SHUFFLE.read().on,
        });
    }

    /// From the top, or from a random song with shuffle on.
    fn play_all(&self) {
        let count = self.saved.as_ref().map_or(0, |saved| saved.entries.len());
        if count > 0 {
            let shuffled = SHUFFLE.read().on;
            self.play(if shuffled {
                rand::random_range(0..count)
            } else {
                0
            });
        }
    }
}

impl Render for PlaylistTracks {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on = (self.surfaces)();
        let stored = self.saved.as_ref().map_or(0, |saved| saved.entries.len());
        let customized = self.saved.as_ref().is_some_and(|saved| saved.customized);
        let current = {
            let session = SESSION.read();
            let here = |list: &&library::SharedPlaylist| list.playlist_id == self.playlist.id;
            session
                .playlist
                .as_ref()
                .filter(here)
                .and(session.entry_id.clone())
        };
        let no_tracks = self.list.update(cx, |list, _| {
            list.current = current;
            list.tracks.is_empty()
        });
        let count = if stored > 0 {
            stored
        } else {
            self.playlist.track_count
        };
        div()
            .min_w_0()
            .text_color(on.text)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .mt(px(if self.compact { 2. } else { 12. }))
                    .mb(px(12.))
                    .text_size(px(13.))
                    .child(
                        button("play-playlist", on.text)
                            .size(px(36.))
                            .rounded_full()
                            .bg(on.accent)
                            .text_color(color("#101010"))
                            .map(|play| match stored {
                                0 => play.opacity(0.4).cursor_default(),
                                _ => play.on_click(cx.listener(|this, _, _, _| this.play_all())),
                            })
                            .tooltip(tip("Play playlist"))
                            .child(icon(Icon::Play, 20., Weight::Fill)),
                    )
                    .child(format!("{count} tracks"))
                    .when(customized, |bar| {
                        bar.child(
                            div()
                                .text_size(px(11.))
                                .text_color(on.muted)
                                .child("Local order"),
                        )
                    })
                    .when(self.loading, |bar| bar.child(spinner(18., Weight::Regular))),
            )
            .children(self.error.clone().map(|error| error_box(error, &on)))
            .child(self.list.clone())
            .when(!self.loading && no_tracks, |view| {
                view.child(empty("No tracks in this playlist", &on))
            })
    }
}
