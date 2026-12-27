//! The main window once somebody is signed in: navigation at the side, one view
//! in the middle, what is playing at the right and the player underneath.

use crate::autoplay::RADIO;
use crate::backend::spotify_auth;
use crate::model::{Playlist, Profile, Track};
use crate::now::now;
use crate::session::{self, Command, SESSION};
use crate::settings::{self, SETTINGS};
use crate::spotify::client;
use crate::spotify::web_playback::{self, Failure, STATUS};
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::backdrop::{self, Pane};
use crate::ui::boot::Step;
use crate::ui::dj::Dj;
use crate::ui::dress::{self, Dress};
use crate::ui::equalizer::equalizer;
use crate::ui::overlay::{self, Picker, count_of};
use crate::ui::panel::{self, Panel};
use crate::ui::player::{self, Bar, Devices, Playbar, Volume};
use crate::ui::playlist::PlaylistTracks;
use crate::ui::search::{Search, back_button, card};
use crate::ui::settings::SettingsView;
use crate::ui::sticky::sticky;
use crate::ui::theme::{Fill, Gradient, Skin, Surfaces, black, color, theme, white};
use crate::ui::visualizer::Visualizer;
use crate::ui::widgets::{
    Edge, Face, Resize, art, button, columns, error_box, fetch, resize_handle, scroll_area,
    spinner, tip,
};
use crate::ui::{memory, stage, windows};
use crate::updater::{self, Phase, UPDATER};
use crate::{spotify, stats, video};
use chrono::Timelike;
use egpui::motion::{Easing, Tween, animate};
use egpui::text::TrackedText;
use egpui::text_input::{TextInput, TextInputEvent};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, BoxShadow, Context, Div, Entity, EventEmitter, FontWeight, MouseButton,
    NavigationDirection, ScrollHandle, Stateful, Subscription, Window, canvas, deferred, div, px,
    relative,
};
use std::rc::Rc;
use std::sync::Arc;

const SIDEBAR: (f32, f32, f32) = (248., 160., 420.);
/// The floor keeps the transport and seek bar from being clipped.
const PLAYER: (f32, f32, f32) = (92., 88., 160.);
/// Narrower windows get a sidebar of icons.
const NARROW: f32 = 980.;
const FEATURED: [&str; 4] = ["lofi focus", "deep house", "indie pop", "jazz night"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Home,
    Search,
    Playlists,
    Equalizer,
    Dj,
    Settings,
}

/// The user wants to sign in again.
pub struct SignIn(pub Step);

impl EventEmitter<SignIn> for Shell {}

struct Opened {
    playlist: Playlist,
    tracks: Entity<PlaylistTracks>,
    from_home: bool,
}

pub struct Shell {
    view: View,
    opened: Option<Opened>,
    scroll: ScrollHandle,
    side_scroll: ScrollHandle,

    search: Entity<Search>,
    filter: Entity<TextInput>,
    dj: Option<Entity<Dj>>,
    settings: Option<Entity<SettingsView>>,
    panel: Entity<Panel>,
    playbar: Entity<Playbar>,
    visualizer: Entity<Visualizer>,
    volume: Entity<Volume>,
    devices: Entity<Devices>,

    account: Option<Profile>,
    scopes_stale: bool,
    recent: Vec<Track>,
    artists: Vec<String>,
    playlists: Vec<Playlist>,
    all_loaded: bool,
    loading_home: bool,
    loading_playlists: bool,
    starting: Option<String>,

    sidebar_width: f32,
    player_height: f32,
    panel_width: f32,
    panel_open: bool,
    /// Whether the video was in the panel; `None` before the first look.
    side_video: Option<bool>,
    /// How far down in the content an open playlist's title sits.
    _filter: Subscription,
}

pub fn surfaces() -> Surfaces {
    theme().desktop
}

fn stored(length: Option<u32>, (default, min, max): (f32, f32, f32)) -> f32 {
    length
        .filter(|length| *length > 0)
        .map_or(default, |length| (length as f32).clamp(min, max))
}

const PANEL: (f32, f32, f32) = (panel::DEFAULT_WIDTH, panel::WIDTHS.0, panel::WIDTHS.1);

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let layout = SETTINGS.read().desktop_layout.clone().unwrap_or_default();
        let scroll = ScrollHandle::new();
        let filter = cx.new(|cx| TextInput::new(window, cx).placeholder("Search your playlists"));
        let on_filter = cx.subscribe(&filter, |_, input, event, cx| {
            if matches!(event, TextInputEvent::Escape) {
                input.update(cx, |input, cx| input.clear(cx));
            }
            cx.notify();
        });
        let this = cx.weak_entity();
        let close_panel = move |cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.show_panel(false, cx));
        };
        let mut this = Self {
            view: View::Home,
            opened: None,
            search: cx.new(|cx| Search::new(surfaces, true, scroll.clone(), window, cx)),
            scroll,
            side_scroll: ScrollHandle::new(),
            filter,
            dj: None,
            settings: None,
            panel: cx.new(|_| Panel::new(close_panel)),
            playbar: cx.new(|_| Playbar::new(Bar::Inline)),
            visualizer: cx.new(|_| Visualizer::new(0.)),
            volume: cx.new(Volume::new),
            devices: cx.new(|_| Devices::new()),
            account: None,
            scopes_stale: false,
            recent: Vec::new(),
            artists: Vec::new(),
            playlists: Vec::new(),
            all_loaded: false,
            loading_home: true,
            loading_playlists: true,
            starting: None,
            sidebar_width: stored(layout.sidebar_width, SIDEBAR),
            player_height: stored(layout.player_height, PLAYER),
            panel_width: stored(layout.now_panel_width, PANEL),
            panel_open: layout.now_panel_open.unwrap_or(false),
            side_video: None,
            _filter: on_filter,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        web_playback::initialize();
        crate::host::spawn(crate::library::load_counts());
        // A grant from before Orion asked for streaming still reads the Web
        // API, so nothing looks broken until playback silently does not start.
        fetch(
            cx,
            spotify_auth::spotify_scopes_up_to_date(),
            |this, known, _| {
                this.scopes_stale = known == Some(false);
            },
        );
        fetch(cx, spotify::profile(), |this, profile, _| match profile {
            Ok(profile) => {
                web_playback::clear_auth_failure();
                this.account = Some(profile);
            }
            Err(error) => log::warn!("the account could not be loaded: {error}"),
        });
        fetch(cx, stats::top_artists(), |this, artists, _| {
            this.artists = artists.into_iter().map(|artist| artist.name).collect();
        });
        let home = async { tokio::join!(client::recently_played(12), spotify::playlists(8, 0)) };
        fetch(cx, home, |this, (recent, playlists), _| {
            this.recent = recent.unwrap_or_default();
            if !this.all_loaded {
                this.playlists = playlists
                    .map(|(playlists, _)| playlists)
                    .unwrap_or_default();
                this.loading_playlists = false;
            }
            this.loading_home = false;
        });
    }

    fn load_playlists(&mut self, cx: &mut Context<Self>) {
        self.all_loaded = true;
        self.loading_playlists = true;
        fetch(cx, spotify::all_playlists(), |this, all, _| {
            this.loading_playlists = false;
            match all {
                Ok(all) => this.playlists = all,
                Err(error) => {
                    log::warn!("the playlists could not be loaded: {error}");
                    this.all_loaded = false;
                }
            }
        });
    }

    pub fn go(&mut self, view: View, cx: &mut Context<Self>) {
        if view == View::Playlists {
            self.opened = None;
            if !self.all_loaded {
                self.load_playlists(cx);
            }
        }
        if self.view != view {
            // The chat starts afresh and the settings on their first page.
            (self.dj, self.settings) = (None, None);
        }
        self.view = view;
        self.to_top();
        cx.notify();
    }

    fn to_top(&self) {
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
    }

    fn open_playlist(&mut self, playlist: Playlist, from_home: bool, cx: &mut Context<Self>) {
        let scroll = self.scroll.clone();
        let shown = playlist.clone();
        let tracks = cx.new(|cx| PlaylistTracks::new(shown, surfaces, false, scroll, cx));
        self.opened = Some(Opened {
            playlist,
            tracks,
            from_home,
        });
        self.view = View::Playlists;
        self.to_top();
        cx.notify();
    }

    fn close_playlist(&mut self, cx: &mut Context<Self>) {
        if let Some(opened) = self.opened.take() {
            self.go(
                if opened.from_home {
                    View::Home
                } else {
                    View::Playlists
                },
                cx,
            );
        }
    }

    fn show_panel(&mut self, open: bool, cx: &mut Context<Self>) {
        self.panel_open = open;
        save_layout(|layout| layout.now_panel_open = Some(open));
        cx.notify();
    }

    fn play(&mut self, track: Track, cx: &mut Context<Self>) {
        self.starting = Some(track.id.clone());
        fetch(
            cx,
            session::run(Command::Track {
                track,
                position_ms: 0,
            }),
            |this, played, _| {
                this.starting = None;
                if let Err(error) = played {
                    log::warn!("playback failed: {error}");
                }
            },
        );
        cx.notify();
    }
}

fn save_layout(change: impl FnOnce(&mut settings::DesktopLayout)) {
    settings::write(|settings| change(settings.desktop_layout.get_or_insert_default()));
}

// Sidebar -------------------------------------------------------------------------------

const NAVIGATION: [(View, &str, Icon); 6] = [
    (View::Home, "Home", Icon::House),
    (View::Search, "Search", Icon::MagnifyingGlass),
    (View::Playlists, "Playlists", Icon::Playlist),
    (View::Equalizer, "Equalizer", Icon::Equalizer),
    (View::Dj, "AI DJ", Icon::Waveform),
    (View::Settings, "Settings", Icon::GearSix),
];

impl Shell {
    fn sidebar(&self, narrow: bool, on: &Surfaces, cx: &mut Context<Self>) -> Stateful<Div> {
        let on = *on;
        let items = NAVIGATION.into_iter().map(|(view, label, mark)| {
            let active = self.view == view;
            let mark = icon(mark, 20., if active { Weight::Fill } else { Weight::Bold });
            let item = button(label, on.text)
                .justify_start()
                .gap(px(14.))
                .min_h(px(42.))
                .px(px(12.))
                .when(narrow, |item| item.justify_center())
                .on_click(cx.listener(move |this, _, _, cx| this.go(view, cx)));
            dress::nav_item(item, mark, (!narrow).then_some(label), active, &on)
        });
        let brand = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .when(narrow, |brand| brand.justify_center())
            .child(dress::brand_mark(&on))
            .when(!narrow, |brand| brand.child(dress::brand_name(&on)));
        let foot = div()
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(8.))
            .mt_auto()
            .pt(px(16.))
            .children(update_button(narrow, &on))
            .child(
                button("mini-player", on.text)
                    .justify_start()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .text_color(on.dim)
                    .face(12., 600)
                    .when(narrow, |item| item.justify_center())
                    .hover(move |item| item.text_color(on.text))
                    .tooltip(tip("Open the floating mini player"))
                    .on_click(|_, _, cx| windows::open_mini(cx))
                    .child(icon(Icon::SidebarSimple, 16., Weight::Regular))
                    .when(!narrow, |item| item.child("Mini player")),
            )
            .child(self.account(narrow, &on));
        div()
            .id("sidebar")
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(24.))
            .h_full()
            .map(|bar| match narrow {
                true => bar.w(px(86.)).px(px(12.)).py(px(18.)),
                false => bar.w(px(self.sidebar_width)).px(px(18.)).py(px(24.)),
            })
            .overflow_y_scroll()
            .track_scroll(&self.side_scroll)
            .child(brand)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(px(8.))
                    .children(items)
                    .dress(&on, |list, skin| match skin {
                        Skin::Editorial => list.gap_0().border_t_2().border_color(dress::ink()),
                        _ => list,
                    }),
            )
            .child(foot)
    }

    fn account(&self, narrow: bool, on: &Surfaces) -> impl IntoElement + use<> {
        let account = self.account.as_ref();
        let name = account.map_or("Not signed in".to_string(), |account| account.name.clone());
        let about = account.map_or("Spotify".to_string(), |account| account.subtitle.clone());
        let picture = account.and_then(|account| account.image_url.as_deref());
        let otherwise = match account {
            Some(account) => div()
                .face(12., 700)
                .child(initials(&account.name))
                .into_any_element(),
            None => icon(Icon::UserCircle, 28., Weight::Bold).into_any_element(),
        };
        div()
            .id("account")
            .tooltip(tip(format!("{name} — {about}")))
            .flex()
            .items_center()
            .gap(px(10.))
            .mt(px(4.))
            .map(|row| match narrow {
                true => row.justify_center().min_h(px(48.)),
                false => row.px(px(12.)).pt(px(8.)).map(|row| match on.skin {
                    Some(Skin::Editorial) => row.border_t_2().border_color(dress::ink()),
                    Some(Skin::LiquidGlass) => row.border_t_1().border_color(white(0.18)),
                    _ => row.border_t_1().border_color(on.border),
                }),
            })
            .child(art(
                picture,
                32.,
                dress::thumb_radius(16., on),
                on.strong,
                otherwise,
            ))
            .when(!narrow, |row| {
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().face(13., 700).child(name))
                        .child(
                            div()
                                .mt(px(3.))
                                .truncate()
                                .face(11., 700)
                                .text_color(on.muted)
                                .child(about),
                        ),
                )
            })
    }
}

fn initials(name: &str) -> String {
    let mut parts = name
        .split_whitespace()
        .filter_map(|part| part.chars().next());
    let first = parts.next().unwrap_or('M');
    parts
        .next()
        .into_iter()
        .fold(first.to_uppercase().to_string(), |all, next| {
            all + &next.to_uppercase().to_string()
        })
}

fn update_button(narrow: bool, on: &Surfaces) -> Option<impl IntoElement + use<>> {
    let on = *on;
    let state = UPDATER.get();
    if state.phase == Phase::Hidden {
        return None;
    }
    let busy = matches!(state.phase, Phase::Downloading | Phase::Installing);
    let failed = state.phase == Phase::Error;
    let title = match state.phase {
        Phase::Installing => "Installing update".to_string(),
        Phase::Downloading => match state.percent {
            Some(percent) => format!("Downloading {percent}%"),
            None => "Downloading".into(),
        },
        Phase::Error => "Retry update".into(),
        _ => format!("Update {}", state.version).trim_end().to_string(),
    };
    let about = match state.phase {
        Phase::Available => "Ready to install".to_string(),
        Phase::Error if state.error.is_empty() => "Update failed".into(),
        Phase::Error => state.error.clone(),
        _ => "Orion will restart".into(),
    };
    let progress = state.percent.filter(|_| state.phase == Phase::Downloading);
    Some(
        button("update", on.text)
            .relative()
            .justify_start()
            .gap(px(10.))
            .overflow_hidden()
            .border_1()
            .border_color(if failed {
                gpui::rgba(0xff335f73).into()
            } else {
                on.border
            })
            .rounded(px(8.))
            .bg(on.strong)
            .text_color(if failed { color("#ff4d6d") } else { on.text })
            .map(|button| match narrow {
                true => button.justify_center().min_h(px(44.)).px(px(12.)),
                false => button.min_h(px(56.)).px(px(11.)).py(px(9.)),
            })
            .map(|button| match busy {
                true => button.cursor_default(),
                false => button
                    .hover(move |button| button.bg(on.hover))
                    .on_click(|_, _, _| updater::install()),
            })
            .dress(&on, |button, skin| match skin {
                Skin::LiquidGlass => button
                    .border_0()
                    .rounded(px(20.))
                    .bg(white(0.14))
                    .shadow(backdrop::rim()),
                Skin::Ambient => button,
                Skin::Editorial => button
                    .border_color(dress::ink())
                    .rounded_none()
                    .bg(gpui::transparent_black()),
                Skin::Neon => button
                    .border_color(color("rgba(34, 228, 255, 0.4)"))
                    .rounded(px(6.)),
            })
            .tooltip(tip(about.clone()))
            .child(icon(
                if failed {
                    Icon::ArrowClockwise
                } else {
                    Icon::DownloadSimple
                },
                18.,
                Weight::Bold,
            ))
            .when(!narrow, |button| {
                button.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().face(13., 700).child(title))
                        .child(
                            div()
                                .mt(px(3.))
                                .truncate()
                                .face(11., 500)
                                .text_color(on.muted)
                                .child(about),
                        ),
                )
            })
            .children(progress.map(|percent| {
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .h(px(3.))
                    .w(relative(percent as f32 / 100.))
                    .bg(on.accent)
            })),
    )
}

// Views ------------------------------------------------------------------------------------

/// The ambient theme's hero: a banner with the song's cover behind it.
fn banner(hero: Div, on: &Surfaces) -> Div {
    let scrim = |from, to| {
        gpui::linear_gradient(
            100.,
            gpui::linear_color_stop(black(from), 0.3),
            gpui::linear_color_stop(black(to), 1.),
        )
    };
    let track = now().track;
    let cover = track.as_ref().and_then(|track| track.cover(640));
    div()
        .relative()
        .mb(px(28.))
        .px(px(28.))
        .py(px(26.))
        .border_1()
        .border_color(white(0.075))
        .rounded(px(14.))
        .overflow_hidden()
        .bg(on.surface)
        .children(cover.map(|url| super::images::banner(url, 14.)))
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(14.))
                .bg(scrim(0.55, 0.1)),
        )
        .child(hero.relative().mb_0())
}

fn greeting(hour: u32) -> &'static str {
    match hour {
        0..5 => "Good night",
        5..12 => "Good morning",
        12..18 => "Good afternoon",
        _ => "Good evening",
    }
}

/// Lower case and without accents.
fn fold(text: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    text.nfd()
        .filter(|char| !is_combining_mark(*char))
        .collect::<String>()
        .to_lowercase()
}

/// Every word of the query somewhere in the name: "deep mix" finds "Mix: Deep House".
fn matches(name: &str, query: &str) -> bool {
    let name = fold(name);
    fold(query)
        .split_whitespace()
        .all(|word| name.contains(word))
}

/// Their own searches first, then their most played artists; the canned ones
/// only show while there is little personal to offer.
fn quick_searches(history: Vec<String>, artists: &[String]) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let featured = FEATURED.iter().map(|term| term.to_string());
    for term in history
        .into_iter()
        .take(4)
        .chain(artists.iter().cloned())
        .chain(featured)
    {
        if !terms.contains(&term) {
            terms.push(term);
        }
    }
    terms.truncate(6);
    terms
}

fn nothing(text: impl Into<gpui::SharedString>, on: &Surfaces) -> Div {
    div()
        .flex()
        .min_h(px(180.))
        .items_center()
        .justify_center()
        .text_color(on.muted)
        .font_weight(FontWeight(800.))
        .child(text.into())
}

impl Shell {
    fn home(&self, width: f32, window: &Window, cx: &mut Context<Self>) -> Div {
        let on = surfaces();
        let hour = chrono::Local::now().hour();
        let about = now()
            .track
            .map_or("Pick up where you left off.".to_string(), |track| {
                format!("{} — {}", track.name, track.artist_line())
            });
        let sizes = (f32::from(window.viewport_size().width), width);
        let hero = dress::hero("Spotify", greeting(hour), about, sizes, &on);
        let hero = match on.skin {
            Some(Skin::Ambient) => banner(hero, &on),
            _ => hero,
        };
        let recent = self.recent.iter().enumerate().map(|(index, track)| {
            let chosen = track.clone();
            self.track_card(index, track, &on)
                .on_click(cx.listener(move |this, _, _, cx| this.play(chosen.clone(), cx)))
        });
        let tracks = match self.recent.is_empty() {
            true => nothing("No recent tracks yet", &on),
            false => div()
                .grid()
                .grid_cols(columns(width, 152., 14.))
                .gap(px(14.))
                .children(recent),
        };
        let chips = quick_searches(memory::searches(), &self.artists);
        let chips = chips.into_iter().enumerate().map(|(index, term)| {
            let searched = term.clone();
            let chip = button(("quick-search", index), on.text).on_click(cx.listener(
                move |this, _, _, cx| {
                    memory::remember_search(&searched);
                    this.search
                        .update(cx, |search, cx| search.set_query(&searched, cx));
                    this.go(View::Search, cx);
                },
            ));
            dress::chip(chip, term, &on)
        });
        let playlists =
            self.own_playlists()
                .into_iter()
                .take(5)
                .enumerate()
                .map(|(index, list)| {
                    let opened = list.clone();
                    let cover = crate::model::best_image(&list.images, 80);
                    dress::list_row(button(("home-playlist", index), on.text), &on)
                        .justify_start()
                        .gap(px(10.))
                        .min_h(px(48.))
                        .p(px(6.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_playlist(opened.clone(), true, cx);
                        }))
                        .child(
                            dress::framed(
                                art(
                                    cover,
                                    38.,
                                    dress::thumb_radius(4., &on),
                                    on.strong,
                                    icon(Icon::Playlist, 18., Weight::Regular),
                                ),
                                &on,
                            )
                            .text_color(on.dim),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .face(13., 700)
                                .child(list.name.clone()),
                        )
                });
        let playlists: Vec<_> = playlists.collect();
        let right = ((width - 28.) * 0.7 / 2.3).max(280.);
        let titled = |title: &'static str| dress::headed(&on).child(dress::heading(title, &on));
        div()
            .child(hero)
            .child(
                div()
                    .mb(px(32.))
                    .child(
                        dress::headed(&on)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(dress::heading("Jump back in", &on))
                            .when(self.loading_home, |head| {
                                head.child(spinner(18., Weight::Bold))
                            }),
                    )
                    .child(tracks),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(28.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(titled("Quick search"))
                            .child(div().flex().flex_wrap().gap(px(10.)).children(chips)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(right))
                            .child(titled("Playlists"))
                            .child(match playlists.is_empty() {
                                true => nothing("No playlists found", &on),
                                false => div().flex().flex_col().gap(px(8.)).children(playlists),
                            }),
                    ),
            )
    }

    fn track_card(&self, index: usize, track: &Track, on: &Surfaces) -> Stateful<Div> {
        let on = *on;
        let group = gpui::SharedString::from(format!("recent-{index}"));
        let starting = self.starting.as_ref() == Some(&track.id);
        dress::card(button(("recent", index), on.text).p(px(12.)), &on)
            .group(group.clone())
            .flex_col()
            .items_stretch()
            .justify_start()
            .min_w_0()
            .child(
                dress::cover(div().relative(), group.clone(), &on)
                    .flex()
                    .items_center()
                    .justify_center()
                    .w_full()
                    .aspect_square()
                    .mb(px(12.))
                    .overflow_hidden()
                    .bg(on.strong)
                    .text_color(on.dim)
                    .map(|cover| match track.cover(300) {
                        Some(url) => {
                            cover.child(super::images::picture(url, dress::cover_radius(&on)))
                        }
                        None => cover.child(icon(Icon::MusicNotes, 32., Weight::Regular)),
                    })
                    .child(
                        dress::play_mark(div(), true, &on)
                            .absolute()
                            .right(px(8.))
                            .bottom(px(8.))
                            .flex()
                            .size(px(40.))
                            .items_center()
                            .justify_center()
                            .opacity(0.)
                            .group_hover(group, |mark| mark.opacity(1.))
                            .child(match starting {
                                true => spinner(18., Weight::Bold),
                                false => icon(Icon::Play, 18., Weight::Fill),
                            }),
                    ),
            )
            .child(dress::title(track.name.clone(), &on))
            .child(
                div()
                    .truncate()
                    .face(12., 500)
                    .text_color(on.muted)
                    .child(track.artist_line()),
            )
    }

    fn own_playlists(&self) -> Vec<Playlist> {
        let all = self.playlists.clone();
        match &self.account {
            Some(account) if memory::own_playlists_only() => all
                .into_iter()
                .filter(|playlist| playlist.owner_id == account.id)
                .collect(),
            _ => all,
        }
    }

    fn all_playlists(&self, width: f32, window: &Window, cx: &mut Context<Self>) -> Div {
        let on = surfaces();
        let query = self.filter.read(cx).value().trim().to_string();
        self.filter
            .update(cx, |input, _| input.set_placeholder_color(on.dim));
        let input = self.filter.clone();
        let focused = self.filter.read(cx).is_focused(window);
        let only_own = memory::own_playlists_only();
        let filters = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .mb(px(16.))
            .child(
                dress::field(div().id("playlist-filter"), focused, |field| field, &on)
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(10.))
                    .min_h(px(44.))
                    .px(px(14.))
                    .py(px(8.))
                    .text_color(on.muted)
                    .cursor_text()
                    .on_click(move |_, window, cx| {
                        input.update(cx, |input, cx| input.focus(window, cx));
                    })
                    .child(
                        div()
                            .w(px(22.))
                            .child(icon(Icon::MagnifyingGlass, 18., Weight::Bold)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(on.text)
                            .child(self.filter.clone()),
                    )
                    .when(!query.is_empty(), |field| {
                        field.child(
                            button("clear-filter", on.text)
                                .size(px(28.))
                                .rounded_full()
                                .hover(move |button| button.bg(on.surface).text_color(on.text))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.filter.update(cx, |input, cx| input.clear(cx));
                                    cx.notify();
                                }))
                                .child(icon(Icon::X, 14., Weight::Bold)),
                        )
                    }),
            )
            .child(
                dress::filter(button("own-playlists", on.text), only_own, &on)
                    .h(px(32.))
                    .px(px(14.))
                    .face(13., 700)
                    .tooltip(tip("Only playlists you created"))
                    .on_click(move |_, _, _| memory::set_own_playlists_only(!only_own))
                    .child("By you"),
            );
        let found = self
            .own_playlists()
            .into_iter()
            .filter(|list| matches(&list.name, &query));
        let cards: Vec<_> = found
            .enumerate()
            .map(|(index, list)| {
                let cover = crate::model::best_image(&list.images, 300);
                let about = format!("{} tracks", count_of(&list));
                card(("playlist", index), cover, &list.name, about, &on).on_click(
                    cx.listener(move |this, _, _, cx| this.open_playlist(list.clone(), false, cx)),
                )
            })
            .collect();
        let list = if self.loading_playlists {
            nothing("", &on).child(spinner(22., Weight::Bold))
        } else if cards.is_empty() {
            nothing(
                match query.is_empty() {
                    true => "No playlists found".to_string(),
                    false => format!("No playlists match \"{query}\""),
                },
                &on,
            )
        } else {
            div()
                .grid()
                .grid_cols(columns(width, 152., 14.))
                .gap(px(14.))
                .children(cards)
        };
        div()
            .child(
                dress::headed(&on)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(dress::heading("Playlists", &on))
                    .when(self.loading_playlists, |head| {
                        head.child(spinner(18., Weight::Bold))
                    }),
            )
            .child(filters)
            .child(list)
    }

    /// An open playlist. Its title stays under the window's edge while the
    /// songs scroll.
    fn playlist(&self, opened: &Opened, pad_x: f32, cx: &mut Context<Self>) -> Div {
        const HEIGHT: f32 = 60.;
        let on = surfaces();
        let scroll = self.scroll.clone();
        let title = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(HEIGHT))
            .px(px(pad_x))
            .relative()
            .text_color(on.text)
            .map(|title| match on.skin {
                Some(skin) => title.child(backdrop::sticky(skin)),
                // Only once it is up there, with songs passing underneath.
                None => title.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            if bounds.top() <= scroll.bounds().top() + px(0.5) {
                                window.paint_quad(gpui::fill(bounds, on.bg.opacity(0.94)));
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
            })
            .child(back_button(&on).on_click(cx.listener(|this, _, _, cx| this.close_playlist(cx))))
            .child(dress::heading(opened.playlist.name.clone(), &on));
        div()
            .child(
                div()
                    .h(px(HEIGHT))
                    .mt(px(-12.))
                    .mx(px(-pad_x))
                    .mb(px(4.))
                    .child(sticky(&self.scroll, 0., deferred(title))),
            )
            .child(player::shuffle_button("playlist-shuffle", &on))
            .child(opened.tracks.clone())
    }

    /// Why Orion cannot play audio itself, in one line.
    fn notice(&self, on: &Surfaces, cx: &mut Context<Self>) -> Option<Div> {
        let status = STATUS.get();
        let (text, action): (AnyElement, _) = if self.scopes_stale {
            let text = div()
                .child(
                    div()
                        .font_weight(FontWeight(700.))
                        .child("Reconnect Spotify to play music in Orion."),
                )
                .child(
                    "This account was authorised before Orion could stream, and Spotify keeps \
                     the permissions a login was granted.",
                );
            (text.into_any_element(), Some("Reconnect"))
        } else {
            let auth = status.failure == Failure::Auth;
            if status.failure == Failure::None
                || status.connecting
                || (auth && self.account.is_some())
            {
                return None;
            }
            let reported = |otherwise: &str| {
                status
                    .error
                    .clone()
                    .unwrap_or_else(|| otherwise.to_string())
            };
            let text = match status.failure {
                Failure::PremiumRequired => {
                    "Spotify only allows apps to stream audio for Premium accounts. Orion can \
                     still control your other devices."
                        .to_string()
                }
                Failure::DrmUnavailable => {
                    "This build cannot decrypt Spotify audio, so playback has to run on another \
                     device."
                        .into()
                }
                Failure::Auth => {
                    "Spotify rejected the saved login. Sign in again to restore playback.".into()
                }
                Failure::SdkUnavailable => reported("The Spotify player could not be loaded."),
                Failure::ConnectFailed => reported("Orion could not register as a Spotify device."),
                _ => reported("Spotify reported a playback problem."),
            };
            (text.into_any_element(), auth.then_some("Sign in"))
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .mb(px(18.))
                .px(px(16.))
                .py(px(12.))
                .border_1()
                .border_color(gpui::rgba(0xffb04059))
                .rounded(px(on.radius))
                .bg(gpui::rgba(0xffb0401a))
                .child(icon(Icon::WarningCircle, 18., Weight::Bold))
                .child(div().flex_1().min_w_0().text_size(px(13.)).child(text))
                .children(action.map(|label| {
                    button("reconnect", on.text)
                        .px(px(16.))
                        .py(px(8.))
                        .rounded_full()
                        .bg(on.accent)
                        .text_color(on.contrast)
                        .font_weight(FontWeight(700.))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SignIn(Step::Setup))))
                        .child(label)
                })),
        )
    }

    fn content(
        &mut self,
        width: f32,
        pad: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.view {
            View::Home => self.home(width, window, cx).into_any_element(),
            View::Search => self.search.clone().into_any_element(),
            View::Playlists => match &self.opened {
                Some(opened) => self.playlist(opened, pad.0, cx).into_any_element(),
                None => self.all_playlists(width, window, cx).into_any_element(),
            },
            View::Equalizer => div()
                .min_h(px(420.))
                .child(equalizer(&surfaces(), black(0.)))
                .into_any_element(),
            View::Dj => {
                let view = f32::from(window.viewport_size().height);
                let height = (view - self.player_height - 80.).max(520.);
                let this = cx.weak_entity();
                let dj = self.dj.get_or_insert_with(|| {
                    let settings = Rc::new(move |_: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |this, cx| this.go(View::Settings, cx));
                    });
                    cx.new(|cx| Dj::new(true, settings, window, cx))
                });
                div().h(px(height)).child(dj.clone()).into_any_element()
            }
            View::Settings => {
                let scroll = self.scroll.clone();
                let settings = self.settings.get_or_insert_with(|| {
                    let view = cx.new(|cx| SettingsView::new(true, scroll, window, cx));
                    cx.subscribe(&view, |_, _, event: &SignIn, cx| cx.emit(SignIn(event.0)))
                        .detach();
                    view
                });
                settings.update(cx, |settings, _| settings.inset = pad.1);
                settings.clone().into_any_element()
            }
        }
    }
}

// The player bar ------------------------------------------------------------------------------

impl Shell {
    fn player(&self, narrow: bool, on: &Surfaces, cx: &mut Context<Self>) -> Div {
        let on = *on;
        let track = now().track;
        let radio = track
            .as_ref()
            .is_some_and(|track| RADIO.read().contains(&track.id));
        let name = track
            .as_ref()
            .map_or("Nothing playing".into(), |track| track.name.clone());
        let artist = track.as_ref().map_or("Orion".into(), Track::artist_line);
        let cover = track.as_ref().and_then(|track| track.cover(120));
        let left = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                dress::playing_cover(
                    art(
                        cover,
                        56.,
                        dress::playing_radius(&on),
                        on.surface,
                        icon(Icon::MicrophoneStage, 26., Weight::Duotone),
                    ),
                    &on,
                )
                .text_color(on.muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(dress::playing_copy(name, artist, &on))
                    .when(radio, |copy| {
                        copy.child(
                            div().flex().child(
                                div()
                                    .mt(px(4.))
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(on.strong)
                                    .text_color(on.muted)
                                    .face(10., 800)
                                    .child(TrackedText::new("AUTOPLAY", 0.06)),
                            ),
                        )
                    }),
            )
            .children(track.map(|track| {
                button("add-current", on.text)
                    .size(px(32.))
                    .rounded_full()
                    .text_color(on.muted)
                    .hover(move |button| button.text_color(on.text))
                    .tooltip(tip("Add to playlist"))
                    .on_click(move |_, window, cx| {
                        Picker::open(track.clone(), surfaces(), window, cx);
                    })
                    .child(icon(Icon::PlusCircle, 20., Weight::Bold))
            }));
        let center = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .pb(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .justify_end()
                            // Not padding, which would push the buttons off the middle.
                            .child(player::shuffle_button("shuffle", &on).mr(px(8.))),
                    )
                    .child(player::controls(48., 1.))
                    .child(div().flex_1()),
            )
            .child(self.playbar.clone());
        let open = self.panel_open;
        let right = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .child(
                player::action("panel", open, &on)
                    .tooltip(tip("Now playing: video, lyrics and track info"))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_panel(!open, cx)))
                    .child(icon(Icon::Article, 20., Weight::Bold)),
            )
            .child(self.devices.clone())
            .child(self.volume.clone())
            .child(
                player::action("open-mini", false, &on)
                    .tooltip(tip("Open mini player"))
                    .on_click(|_, _, cx| windows::open_mini(cx))
                    .child(icon(Icon::ArrowsOutSimple, 20., Weight::Bold)),
            );
        let share = |cell: Div, grow: f32, least: f32| {
            cell.flex_basis(px(0.))
                .flex_grow(grow)
                .flex_shrink_1()
                .min_w(px(least))
        };
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(px(self.player_height))
            .py(px(8.))
            .children(on.skin.map(|skin| backdrop::pane(skin, Pane::Player)))
            .when(SETTINGS.read().show_music_visualizer, |bar| {
                bar.child(self.visualizer.clone())
            })
            .map(|bar| match narrow {
                true => bar
                    .px(px(16.))
                    .gap(px(14.))
                    .child(share(left, 0.8, 140.))
                    .child(share(center, 1.4, 240.))
                    .child(right.flex_none()),
                false => bar
                    .px(px(24.))
                    .gap(px(24.))
                    .child(share(left, 0.9, 180.))
                    .child(share(center, 1.6, 340.))
                    .child(share(right, 0.9, 120.)),
            })
    }

    fn handles(&self, narrow: bool, on: &Surfaces, window: &Window, cx: &App) -> Vec<AnyElement> {
        let _ = cx;
        let side = |value, (default, min, max): (f32, f32, f32), direction, edge| Resize {
            value,
            min,
            max,
            default,
            direction,
            edge,
        };
        let mut handles = Vec::new();
        let gap = backdrop::gap(on.skin);
        let this = HANDLE.with(|handle| handle.borrow().clone());
        let set = move |change: fn(&mut Shell, f32),
                        keep: fn(&mut settings::DesktopLayout, u32)| {
            let this = this.clone();
            move |length: f32, done: bool, cx: &mut App| {
                if let Some(this) = this.as_ref().and_then(|this| this.upgrade()) {
                    this.update(cx, |this, cx| {
                        change(this, length);
                        cx.notify();
                    });
                }
                if done {
                    save_layout(|layout| keep(layout, length.round() as u32));
                }
            }
        };
        if !narrow {
            handles.push(
                resize_handle(
                    "resize-sidebar",
                    side(self.sidebar_width, SIDEBAR, 1., Edge::Column),
                    on.accent,
                    window,
                    set(
                        |this, width| this.sidebar_width = width,
                        |layout, width| layout.sidebar_width = Some(width),
                    ),
                )
                .top_0()
                .bottom_0()
                .left(px(gap * 1.5 + self.sidebar_width - 7.))
                .w(px(14.))
                .into_any_element(),
            );
        }
        if self.panel_open {
            handles.push(
                resize_handle(
                    "resize-panel",
                    side(self.panel_width, PANEL, -1., Edge::Column),
                    on.accent,
                    window,
                    set(
                        |this, width| this.panel_width = width,
                        |layout, width| layout.now_panel_width = Some(width),
                    ),
                )
                .top(px(gap))
                .bottom(px(gap * 2. + self.player_height))
                .right(px(gap * 1.5 + self.panel_width - 7.))
                .w(px(14.))
                .into_any_element(),
            );
        }
        let left = if narrow { 86. } else { self.sidebar_width };
        handles.push(
            resize_handle(
                "resize-player",
                side(self.player_height, PLAYER, -1., Edge::Row),
                on.accent,
                window,
                set(
                    |this, height| this.player_height = height,
                    |layout, height| layout.player_height = Some(height),
                ),
            )
            .left(px(left + 2. * gap))
            .right(px(gap))
            .bottom(px(gap + self.player_height - 6.))
            .h(px(12.))
            .into_any_element(),
        );
        handles
    }
}

thread_local! {
    /// The one shell there is, for its edges.
    static HANDLE: std::cell::RefCell<Option<gpui::WeakEntity<Shell>>> =
        const { std::cell::RefCell::new(None) };
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        HANDLE.set(Some(cx.weak_entity()));
        let theme = theme();
        let on = theme.desktop;
        let view = window.viewport_size();
        let narrow = f32::from(view.width) <= NARROW;

        let (background_video, side_video) = {
            let settings = SETTINGS.read();
            let behind = settings.music_video_background;
            (behind, !behind && settings.music_video_sidebar)
        };
        // Switching the video on should show it, not leave the user hunting
        // for the panel that holds it.
        if side_video && self.side_video == Some(false) && !self.panel_open {
            self.panel_open = true;
            save_layout(|layout| layout.now_panel_open = Some(true));
        }
        self.side_video = Some(side_video);
        let playing = now();
        self.panel.update(cx, |panel, _| {
            panel.video = side_video && playing.track.is_some()
        });

        let (pad_x, pad_top, pad_bottom) = if narrow {
            (20., 22., 22.)
        } else {
            (32., 28., 24.)
        };
        let side = if narrow { 86. } else { self.sidebar_width };
        let panel = if self.panel_open {
            self.panel_width
        } else {
            0.
        };
        let gap = backdrop::gap(on.skin);
        let gaps = gap * if self.panel_open { 4. } else { 3. };
        let width = f32::from(view.width) - side - panel - gaps - 10. - 2. * pad_x;
        let radius = |pane| backdrop::pane_radius(on.skin, pane);
        self.visualizer
            .update(cx, |visualizer, _| visualizer.radius = radius(Pane::Player));

        let behind = (background_video && playing.track.is_some()).then(|| {
            let shown = *video::VISIBLE.read();
            let scrim = Fill::Gradient(Arc::new(Gradient {
                angle: 180.,
                stops: vec![
                    (on.bg.opacity(0.45).into(), 0.),
                    (on.bg.opacity(0.78).into(), 1.),
                ],
            }));
            // It covers the video until there is one, then clears to a scrim.
            let fade = Tween::new(if shown { 0.45 } else { 0. }, Easing::CSS_EASE);
            let cover = animate(window, cx, "video-scrim", if shown { 0. } else { 1. }, fade);
            div()
                .absolute()
                .inset_0()
                .child(stage::slot(true))
                .child(super::paint::layer(&scrim, 0.))
                .when(cover > 0., |stage| {
                    stage.child(div().absolute().inset_0().bg(on.bg).opacity(cover))
                })
                .dress(&on, |stage, skin| {
                    let far = 1. - panel / f32::from(view.width);
                    let low = 1. - self.player_height / f32::from(view.height);
                    let near = side / f32::from(view.width);
                    let corners = [(near, 0.), (far, 0.), (far, low), (near, low)];
                    let tones = corners.map(|at| backdrop::tone_at(skin, at));
                    stage.child(stage::round_off(radius(Pane::Main), tones))
                })
        });
        let error = SESSION.read().error.clone();
        let notice = self.notice(&on, cx);
        let content = self.content(width, (pad_x, pad_top), window, cx);
        let scroll = self.scroll.clone();
        let main = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(behind)
            .children(on.skin.map(|skin| backdrop::pane(skin, Pane::Main)))
            .child(
                // Clear of the pane's round corners, where a box could not clip.
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .bottom_0()
                    .right(px(10.))
                    .child(
                        scroll_area("main", &scroll, window, cx, |area| {
                            area.px(px(pad_x))
                                .pt(px(pad_top))
                                .pb(px(pad_bottom))
                                .children(error.map(|error| error_box(error, &on)))
                                .children(notice)
                                .child(content)
                        })
                        .size_full(),
                    ),
            );
        let side_panel = self.panel_open.then(|| {
            div()
                .relative()
                .flex_none()
                .w(px(self.panel_width))
                .h_full()
                .map(|side| match on.skin {
                    Some(skin) => side.child(backdrop::pane(skin, Pane::Panel)),
                    None => side.child(stage::ground(on.chrome.into())),
                })
                .child(
                    div()
                        .size_full()
                        .when(
                            !matches!(on.skin, Some(skin) if skin != Skin::Editorial),
                            |inner| inner.pl(px(1.)),
                        )
                        .child(self.panel.clone()),
                )
                .when(
                    !matches!(on.skin, Some(skin) if skin != Skin::Editorial),
                    |side| {
                        let line = if on.skin.is_some() {
                            dress::ink()
                        } else {
                            on.border
                        };
                        side.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(px(1.))
                                .bg(line),
                        )
                    },
                )
        });
        let bar = self.player(narrow, &on, cx);
        let handles = self.handles(narrow, &on, window, cx);
        let sidebar = self.sidebar(narrow, &on, cx);
        let sidebar = match on.skin {
            None => sidebar.bg(on.chrome).border_r_1().border_color(on.border),
            // A double rule down the fold.
            Some(Skin::Editorial) => {
                sidebar.shadow(vec![BoxShadow::new(px(-1.), px(0.), dress::ink()).inset()])
            }
            Some(_) => sidebar,
        };
        let bar = match on.skin {
            None => bar.bg(on.chrome).border_t_1().border_color(on.border),
            // The rule takes its room from the bar.
            Some(Skin::Editorial) => bar.pt(px(12.)).child(dress::rule(true)),
            Some(_) => bar,
        };
        div()
            .relative()
            .size_full()
            .flex()
            .gap(px(gap))
            .p(px(gap))
            .text_color(on.text)
            .dress(&on, |root, skin| match skin {
                Skin::LiquidGlass => root.font_family(dress::GLASS),
                _ => root,
            })
            .on_mouse_up(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, _, cx| this.close_playlist(cx)),
            )
            .map(|root| match on.skin {
                Some(skin) => root.child(backdrop::backdrop(skin)),
                None => root.child(stage::ground(on.bg.into())),
            })
            .child(
                div()
                    .relative()
                    .flex_none()
                    .h_full()
                    .children(on.skin.map(|skin| backdrop::pane(skin, Pane::Side)))
                    .child(sidebar)
                    .when(on.skin == Some(Skin::Editorial), |side| {
                        let line = dress::ink().opacity(0.35);
                        side.child(
                            div()
                                .absolute()
                                .right(px(1.))
                                .top_0()
                                .bottom_0()
                                .w(px(5.))
                                .bg(line),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap(px(gap))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .gap(px(gap))
                            .child(main)
                            .children(side_panel),
                    )
                    .child(bar),
            )
            .children(handles)
            .children(overlay::layer(&on, gap + self.player_height, window))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlists_are_found_by_words_in_any_order() {
        assert!(matches("Mix: Deep House", "deep mix"));
        assert!(matches("Café Été", "cafe ete"));
        assert!(!matches("Deep House", "deep techno"));
        assert!(matches("Anything", "  "));
    }

    #[test]
    fn quick_searches_are_unique_and_few() {
        let own = vec![
            "a".to_string(),
            "b".into(),
            "a".into(),
            "c".into(),
            "d".into(),
        ];
        let terms = quick_searches(own, &["b".to_string(), "e".into()]);
        assert_eq!(terms, ["a", "b", "c", "e", "lofi focus", "deep house"]);
        assert_eq!(quick_searches(Vec::new(), &[]).len(), 4);
    }

    #[test]
    fn initials_and_greetings() {
        assert_eq!(initials("ada lovelace byron"), "AL");
        assert_eq!(initials(""), "M");
        assert_eq!(greeting(4), "Good night");
        assert_eq!(greeting(12), "Good afternoon");
    }
}
