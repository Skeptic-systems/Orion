//! Orion's two windows and what keeps them up to date.

use crate::backend::{taskbar, titlebar};
use crate::now::now;
use crate::settings::SETTINGS;
use crate::ui::assets::FONT;
use crate::ui::boot::{self, Boot, SignedIn, Step};
use crate::ui::mini::{self, Mini};
use crate::ui::paint::{self, Glow, to_render_image};
use crate::ui::shell::{Shell, SignIn};
use crate::ui::theme::{Fill, color, theme, white};
use crate::ui::{media, native, overlay, stage};
use crate::{shuffle, spotify, updater, video};
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Subscription, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowOptions, canvas, div, px,
    relative, size,
};
use image::RgbaImage;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::Duration;

const TICK: Duration = Duration::from_millis(200);

thread_local! {
    static MAIN: Cell<Option<WindowHandle<Main>>> = const { Cell::new(None) };
    static MINI: Cell<Option<WindowHandle<Mini>>> = const { Cell::new(None) };
}

enum Stage {
    /// Whether somebody is signed in is not known yet.
    Unknown,
    Boot(Entity<Boot>),
    Shell(Entity<Shell>),
}

struct Main {
    stage: Stage,
    focus: FocusHandle,
    watch: Option<Subscription>,
    titlebar: Option<(String, String)>,
    playing: Option<bool>,
    track: Option<String>,
}

pub fn open_main(cx: &mut App) {
    if let Some(window) = MAIN.get()
        && window
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Maximized(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Orion".into()),
            ..Default::default()
        }),
        window_min_size: Some(size(px(960.), px(640.))),
        // Lets the music video behind the window through where it shows.
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("com.modiostudio.minify".into()),
        ..Default::default()
    };
    let window = cx.open_window(options, |window, cx| cx.new(|cx| Main::new(window, cx)));
    cx.spawn(async move |_| match window.await {
        Ok(window) => MAIN.set(Some(window)),
        Err(error) => log::error!("the window could not be opened: {error}"),
    })
    .detach();
}

pub fn open_mini(cx: &mut App) {
    if let Some(window) = MINI.get()
        && window
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let extent = size(px(mini::FIRST_SIZE.0), px(mini::FIRST_SIZE.1));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, extent, cx))),
        titlebar: None,
        is_resizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("com.modiostudio.minify".into()),
        ..Default::default()
    };
    let window = cx.open_window(options, |window, cx| {
        window.set_window_title("Orion Mini Player");
        cx.new(|cx| Mini::new(window, cx))
    });
    cx.spawn(async move |_| match window.await {
        Ok(window) => MINI.set(Some(window)),
        Err(error) => log::error!("the mini player could not be opened: {error}"),
    })
    .detach();
}

/// The egpui parts take their colours from here.
pub fn dress(cx: &mut App) {
    let theme = theme();
    let on = theme.desktop;
    cx.set_global(egpui::Theme {
        bg: on.bg,
        surface: on.surface,
        surface_hover: on.hover,
        surface_raised: on.raised,
        border: on.border,
        text_primary: on.text,
        text_secondary: on.muted,
        text_muted: on.dim,
        text_subtle: on.dim,
        accent: on.accent,
        accent_subtle: on.accent.opacity(0.35),
        accent_ring: on.accent.opacity(0.6),
        indicator_active: on.accent,
        ..egpui::Theme::dark()
    });
}

impl Main {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this
                    .update_in(cx, |this, window, cx| this.tick(window, cx))
                    .is_err()
                {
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
                true => this.enter(window, cx),
                false => this.sign_in(Step::Provider, false, window, cx),
            });
        })
        .detach();
        Self {
            stage: Stage::Unknown,
            focus,
            watch: None,
            titlebar: None,
            playing: None,
            track: None,
        }
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shell = cx.new(|cx| Shell::new(window, cx));
        self.watch =
            Some(
                cx.subscribe_in(&shell, window, |this, _, event: &SignIn, window, cx| {
                    this.sign_in(event.0, true, window, cx);
                }),
            );
        self.stage = Stage::Shell(shell);
        // Once per start, however often somebody signs in.
        thread_local!(static CHECKED: Cell<bool> = const { Cell::new(false) });
        if !CHECKED.replace(true) {
            updater::check(false);
        }
        cx.notify();
    }

    fn sign_in(&mut self, step: Step, again: bool, window: &mut Window, cx: &mut Context<Self>) {
        let boot = cx.new(|cx| Boot::new(step, again, window, cx));
        self.watch = Some(
            cx.subscribe_in(&boot, window, |this, _, _: &SignedIn, window, cx| {
                boot::finish();
                this.enter(window, cx);
            }),
        );
        self.stage = Stage::Boot(boot);
        cx.notify();
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // What had the focus may be gone; without one, no key arrives.
        if !self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        let handle = native::handle(window);
        let hidden = native::is_minimized(handle);
        stage::set_seen(!hidden);
        media::follow(handle);
        let now = now();
        // Where the song is by now: the last report may be seconds old, and the
        // video would keep jumping back to it.
        video::set_song(now.track.as_ref(), now.position_ms, now.playing);
        if self.playing != Some(now.playing) {
            self.playing = Some(now.playing);
            if let Err(error) = taskbar::set_taskbar_playing(handle, now.playing) {
                log::warn!("the taskbar buttons could not be set: {error}");
            }
        }
        let track = now.track.as_ref().map(|track| track.id.clone());
        if self.track != track {
            self.track = track;
            crate::host::spawn(shuffle::refresh());
        }
        if now.playing && !hidden {
            cx.notify();
        }
    }
}

/// The dark, faintly lit wall behind signing in.
fn wall() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, _, window, cx| {
            type Drawn = Option<((u32, u32), Arc<gpui::RenderImage>)>;
            thread_local!(static WALL: RefCell<Drawn> = const { RefCell::new(None) });
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            // Smooth enough to be drawn at a quarter of the size.
            let key = (
                (w / 4.).ceil().max(1.) as u32,
                (h / 4.).ceil().max(1.) as u32,
            );
            let image = WALL.with_borrow_mut(|wall| match wall {
                Some((size, image)) if *size == key => image.clone(),
                _ => {
                    let mut image = RgbaImage::new(key.0, key.1);
                    let ground = "linear-gradient(135deg, #111111 0%, #18120f 46%, #090909 100%)";
                    if let Some(Fill::Gradient(ground)) = Fill::parse(ground) {
                        paint::paint_gradient(&mut image, &ground);
                    }
                    for (at, reach, tone) in [
                        ((0.82, 0.06), 384., "rgba(255, 31, 86, 0.13)"),
                        ((0.24, 0.), 448., "rgba(29, 185, 84, 0.16)"),
                    ] {
                        let radius = (reach / w, reach / h);
                        Glow {
                            radius,
                            at,
                            color: color(tone),
                            end: 1.,
                        }
                        .paint(&mut image);
                    }
                    let image = to_render_image(image);
                    if let Some((_, old)) = wall.replace((key, image.clone())) {
                        cx.drop_image(old, Some(window));
                    }
                    image
                }
            });
            paint::paint_cover(&image, bounds, 0., window);
        },
    )
    .absolute()
    .size_full()
}

impl Render for Main {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        dress(cx);
        let theme = theme();
        if self.titlebar.as_ref() != Some(&theme.titlebar) {
            let (back, text) = &theme.titlebar;
            let handle = native::handle(window);
            if let Err(error) = titlebar::set_titlebar_color(handle, back, Some(text)) {
                log::warn!("the title bar could not be coloured: {error}");
            }
            self.titlebar = Some(theme.titlebar.clone());
        }
        let root = div()
            .relative()
            .size_full()
            .font_family(FONT)
            .text_size(px(16.))
            .line_height(relative(1.5))
            .text_color(white(1.))
            .capture_key_down(|event, window, cx| {
                if overlay::on_key(event, window, cx) {
                    cx.stop_propagation();
                }
            })
            .child(stage::begin())
            .map(|root| match &self.stage {
                Stage::Unknown => root.bg(theme.desktop.bg),
                Stage::Boot(boot) => root.child(wall()).child(boot.clone()),
                Stage::Shell(shell) => root.child(shell.clone()),
            })
            .child(stage::end());
        egpui::focus::root(root, &self.focus, cx)
    }
}
