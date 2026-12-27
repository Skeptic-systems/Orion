//! The right-hand companion to the player: cover or music video, the facts
//! Spotify hands out, and lyrics that follow along when they are timed.

use crate::lyrics::{self, Lyrics};
use crate::model::{Provider, Track};
use crate::now::now;
use crate::spotify::client::{self, AlbumFacts};
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::dress;
use crate::ui::images;
use crate::ui::theme::{Surfaces, theme};
use crate::ui::widgets::{Face, button, fetch, later, scroll_area};
use crate::video;
use gpui::prelude::*;
use gpui::{App, Context, Div, ScrollHandle, SharedString, Task, Window, div, point, px};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A line reads as late when it lights up exactly on its first syllable.
const LEAD_MS: u64 = 300;
/// How long the lyrics stay where the user scrolled them.
const HOLD: Duration = Duration::from_secs(4);
/// Next try after the lyrics service stayed unavailable.
const RETRY: Duration = Duration::from_secs(20);

pub const DEFAULT_WIDTH: f32 = 340.;
pub const WIDTHS: (f32, f32) = (280., 520.);

pub struct Panel {
    /// Plays the music video where the cover would be.
    pub video: bool,
    song: Option<String>,
    album: Option<AlbumFacts>,
    lyrics: Option<Arc<Lyrics>>,
    looking: bool,
    busy: bool,
    retry: Option<Task<()>>,
    scroll: ScrollHandle,
    text_scroll: ScrollHandle,
    active: Option<usize>,
    /// Where the lyrics are gliding to.
    glide: Option<f32>,
    held: Option<Instant>,
    on_close: Rc<dyn Fn(&mut App)>,
}

impl Panel {
    pub fn new(on_close: impl Fn(&mut App) + 'static) -> Self {
        Self {
            video: false,
            song: None,
            album: None,
            lyrics: None,
            looking: false,
            busy: false,
            retry: None,
            scroll: ScrollHandle::new(),
            text_scroll: ScrollHandle::new(),
            active: None,
            glide: None,
            held: None,
            on_close: Rc::new(on_close),
        }
    }

    /// Looks everything up again when another song plays.
    fn follow(&mut self, track: Option<&Track>, cx: &mut Context<Self>) {
        let song = track.map(|track| track.uri.clone());
        if self.song == song {
            return;
        }
        self.song = song.clone();
        (self.album, self.lyrics, self.retry) = (None, None, None);
        (self.active, self.glide, self.held) = (None, None, None);
        (self.busy, self.looking) = (false, track.is_some());
        self.text_scroll = ScrollHandle::new();
        let Some(track) = track else { return };
        // A YouTube track's "album" is the video itself, which Spotify does not know.
        if track.provider == Provider::Spotify {
            let id = track.album.id.clone();
            fetch(
                cx,
                async move { client::album_facts(&id).await },
                move |this, album, _| {
                    if this.song == song {
                        this.album = album;
                    }
                },
            );
        }
        self.look_up(track.clone(), cx);
    }

    fn look_up(&mut self, track: Track, cx: &mut Context<Self>) {
        let artist = track
            .artists
            .first()
            .map(|artist| artist.name.clone())
            .unwrap_or_default();
        let (name, album) = (track.name.clone(), track.album.name.clone());
        let work = lyrics::fetch(name, artist, album, track.duration_ms);
        fetch(cx, work, move |this, found, cx| {
            if this.song.as_ref() != Some(&track.uri) {
                return;
            }
            match found {
                Ok(lyrics) => {
                    this.lyrics = lyrics;
                    (this.busy, this.looking) = (false, false);
                }
                Err(_) => {
                    // The service can stay overloaded for minutes; a song that
                    // has lyrics should still get them, so keep asking.
                    this.busy = true;
                    this.retry = Some(later(cx, RETRY, move |this, cx| this.look_up(track, cx)));
                }
            }
        });
    }

    /// Brings the active line to the middle, unless the user is reading elsewhere.
    fn glide(&mut self, active: Option<usize>, window: &mut Window) {
        if self.active != active {
            self.active = active;
            if self.held.is_none_or(|at| at.elapsed() > HOLD)
                && let Some(line) = active.and_then(|line| self.text_scroll.bounds_for_item(line))
            {
                let view = self.text_scroll.bounds();
                let max = f32::from(self.text_scroll.max_offset().y);
                let to = f32::from(view.center().y - line.center().y);
                self.glide = Some(to.clamp(-max, 0.));
            }
        }
        if let Some(to) = self.glide {
            let at = f32::from(self.text_scroll.offset().y);
            let next = at + (to - at) * 0.14;
            let there = (to - next).abs() < 0.5;
            self.text_scroll
                .set_offset(point(px(0.), px(if there { to } else { next })));
            if there {
                self.glide = None;
            } else {
                window.request_animation_frame();
            }
        }
    }

    fn lyrics(&mut self, on: &Surfaces, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let hint = |text: &'static str| {
            div()
                .mt(px(8.))
                .face(12., 600)
                .text_color(on.dim)
                .child(text)
        };
        let section = div()
            .flex()
            .flex_col()
            .flex_grow_1()
            .flex_shrink_0()
            .child(dress::caption("Lyrics", 12., on).mb(px(10.)))
            .when(self.busy, |section| {
                section.child(hint("The lyrics service is busy. Trying again…"))
            })
            .when(self.looking && !self.busy, |section| {
                section.child(hint("Looking for lyrics…"))
            });
        let Some(lyrics) = self.lyrics.clone() else {
            return section.when(!self.looking, |section| {
                section.child(hint("No lyrics found for this track."))
            });
        };
        let section = section.when(lyrics.instrumental, |section| {
            section.child(hint("Instrumental."))
        });
        let lines = match (&lyrics.lines, &lyrics.plain) {
            (Some(lines), _) => {
                let active = lyrics::active_line(lines, now().position_ms + LEAD_MS);
                self.glide(active, window);
                lines
                    .iter()
                    .enumerate()
                    .map(|(index, line)| {
                        let text = if line.text.is_empty() {
                            "♪"
                        } else {
                            &line.text
                        };
                        let text = SharedString::from(text.to_string());
                        let lit = active == Some(index);
                        let line = div()
                            .mb(px(10.))
                            .face(14., 700)
                            .line_height(px(19.6))
                            .text_color(if active == Some(index) {
                                on.accent
                            } else {
                                on.dim
                            })
                            .when(active.is_some_and(|active| index < active), |line| {
                                line.opacity(0.45)
                            });
                        dress::lyric(line, text, lit, on)
                    })
                    .collect::<Vec<_>>()
            }
            (None, Some(plain)) => vec![
                div()
                    .face(13., 600)
                    .line_height(px(20.8))
                    .text_color(on.muted)
                    .child(SharedString::from(plain.clone())),
            ],
            _ => return section,
        };
        let scroll = self.text_scroll.clone();
        let hold = cx.listener(|this, _: &gpui::ScrollEvent, _, _| {
            this.held = Some(Instant::now());
            this.glide = None;
        });
        let fade = |down: bool| {
            let (from, to) = (on.surface, on.surface.opacity(0.));
            div()
                .absolute()
                .left_0()
                .right(px(10.))
                .h(px(20.))
                .bg(gpui::linear_gradient(
                    if down { 180. } else { 0. },
                    gpui::linear_color_stop(from, 0.),
                    gpui::linear_color_stop(to, 1.),
                ))
        };
        section.child(
            dress::lyrics_box(div().relative(), on)
                .flex()
                .flex_col()
                .flex_grow_1()
                .flex_basis(px(240.))
                .min_h(px(240.))
                .overflow_hidden()
                .child(
                    div().absolute().inset_0().flex().flex_col().child(
                        scroll_area("lyrics", &scroll, window, cx, |area| {
                            area.px(px(14.)).py(px(20.)).on_scroll(hold).children(lines)
                        })
                        .flex_1(),
                    ),
                )
                .when(on.surface.a >= 1., |view| {
                    view.child(fade(true).top_0()).child(fade(false).bottom_0())
                }),
        )
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let on = theme.desktop;
        let track = now().track;
        self.follow(track.as_ref(), cx);
        let close = self.on_close.clone();
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .mb(px(18.))
            .child(dress::caption("Now playing", 13., &on))
            .child(
                button("close-panel", on.text)
                    .size(px(28.))
                    .rounded_full()
                    .text_color(on.muted)
                    .hover(move |button| button.bg(on.strong).text_color(on.text))
                    .aria_label("Close now playing panel")
                    .on_click(move |_, _, cx| close(cx))
                    .child(icon(Icon::X, 16., Weight::Bold)),
            );
        let height = f32::from(self.scroll.bounds().size.height);
        let body = match &track {
            None => div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.))
                .py(px(40.))
                .text_color(on.dim)
                .face(13., 600)
                .child(icon(Icon::MusicNotes, 28., Weight::Duotone))
                .child("Nothing is playing."),
            Some(track) => div()
                .flex()
                .flex_col()
                .flex_grow_1()
                .flex_shrink_0()
                .gap(px(20.))
                .child(self.cover(track, &on, window, cx))
                .child(self.facts(track, &on))
                .child(self.lyrics(&on, window, cx)),
        };
        let scroll = self.scroll.clone();
        scroll_area("now-panel", &scroll, window, cx, |area| {
            area.child(
                div()
                    .flex()
                    .flex_col()
                    .min_h(px(height))
                    .p(px(20.))
                    .child(head)
                    .child(body),
            )
        })
        .size_full()
        .text_color(on.text)
    }
}

impl Panel {
    fn cover(&self, track: &Track, on: &Surfaces, window: &mut Window, cx: &mut App) -> Div {
        let url = track.cover(640);
        let radius = dress::panel_radius(on);
        let frame = div()
            .relative()
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(radius))
            .overflow_hidden()
            .text_color(on.dim);
        let frame = dress::panel_cover(frame, on);
        let missing = || icon(Icon::MusicNotes, 40., Weight::Duotone);
        if !self.video {
            let frame = frame.aspect_square().bg(on.surface).map(|frame| match url {
                Some(url) => frame.child(images::picture(url, radius)),
                None => frame.child(missing()),
            });
            return dress::framed(frame, on);
        }
        // The cover stays on top for the moments the video has nothing to
        // show: loading, an ad, the end. It fades out, but is back at once.
        let shown = *video::VISIBLE.read();
        let fade = egpui::motion::Tween::new(
            if shown { 0.45 } else { 0. },
            egpui::motion::Easing::CSS_EASE,
        );
        let target = if shown { 0. } else { 1. };
        let opacity = egpui::motion::animate(window, cx, "video-cover", target, fade);
        frame
            .aspect_ratio(16. / 9.)
            .child(super::stage::slot(false))
            .when(opacity > 0., |frame| {
                frame.child(
                    div()
                        .absolute()
                        .inset_0()
                        .overflow_hidden()
                        .opacity(opacity)
                        .bg(gpui::black())
                        .map(|cover| match url {
                            Some(url) => cover.child(images::shade(url)).child(
                                div().absolute().inset_0().flex().justify_center().child(
                                    div()
                                        .relative()
                                        .h_full()
                                        .aspect_square()
                                        .child(images::picture(url, 0.)),
                                ),
                            ),
                            None => cover
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(missing()),
                        }),
                )
            })
            .child(super::stage::round_off(radius, [on.chrome; 4]))
    }

    fn facts(&self, track: &Track, on: &Surfaces) -> Div {
        let album = self.album.as_ref();
        let year = album
            .and_then(|album| album.release_date.as_deref())
            .and_then(|date| date.split('-').next())
            .map(str::to_string);
        let rows = [
            ("Album", Some(track.album.name.clone())),
            ("Released", year),
            (
                "Tracks",
                album
                    .and_then(|album| album.total_tracks)
                    .filter(|count| *count > 0)
                    .map(|count| count.to_string()),
            ),
            ("Label", album.and_then(|album| album.label.clone())),
        ];
        let rows = rows
            .into_iter()
            .filter_map(|(name, value)| Some((name, value?)));
        dress::panel_facts(div().flex_none(), on)
            .child(dress::panel_title(track.name.clone(), on))
            .child(
                div()
                    .mt(px(4.))
                    .mb(px(14.))
                    .face(13., 600)
                    .text_color(on.muted)
                    .child(track.artist_line()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .children(rows.map(|(name, value)| {
                        div()
                            .flex()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(74.))
                                    .font_weight(gpui::FontWeight(700.))
                                    .text_color(on.dim)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_weight(gpui::FontWeight(600.))
                                    .child(value),
                            )
                    })),
            )
    }
}
