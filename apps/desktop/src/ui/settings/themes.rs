//! What Orion looks like: themes, the visualizer, music videos, and the
//! editor for themes of one's own.

use super::{
    Look, MONO, RED, SettingsView, edged, explained, field, green, line, small, spread, stack, tiny,
};
use crate::backend::custom_themes::{self, CustomTheme};
use crate::backend::theme_background;
use crate::host::{AppHandle, async_runtime};
use crate::settings::{self, SETTINGS};
use crate::ui::assets::{Icon, Weight, icon};
use crate::ui::theme::{self, ADVANCED, ADVANCED_PREFIX, CUSTOM_PREFIX, Fill, black, color, white};
use crate::ui::widgets::{Face, Slider, button, fetch, spinner, tip};
use crate::ui::{images, paint, skins};
use egpui::text_input::{TextInput, TextInputEvent};
use gpui::prelude::*;
use gpui::{
    App, Context, Div, Entity, Hsla, PathPromptOptions, SharedString, Stateful, Subscription,
    Window, canvas, div, px,
};
use std::path::PathBuf;

const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;

const THEMES: [(&str, &str); 10] = [
    ("catppuccin", "#F5C2E7"),
    ("dark", "#1E1E2E"),
    ("dracula", "#6272A4"),
    ("light", "#FFFFFF"),
    ("bmw", "#C52B30"),
    ("youtube", "#FF0000"),
    ("milka", "#C399FF"),
    ("chatgpt", "#10A37F"),
    (
        "aurora",
        "linear-gradient(135deg, #34D399 0%, #22D3EE 50%, #A78BFA 100%)",
    ),
    (
        "ember",
        "linear-gradient(135deg, #F43F5E 0%, #FB923C 55%, #FBBF24 100%)",
    ),
];

/// "theme" follows the accent colour, "random" wanders through all of them.
const VISUALIZER_COLORS: [(&str, &str); 10] = [
    ("theme", "Theme"),
    ("random", "Random"),
    ("#22D3EE", "Cyan"),
    ("#3B82F6", "Blue"),
    ("#A855F7", "Violet"),
    ("#EC4899", "Pink"),
    ("#EF4444", "Red"),
    ("#F97316", "Orange"),
    ("#F59E0B", "Gold"),
    ("#22C55E", "Green"),
];

const DEFAULT_THEME: &str = r##"{
  "name": "my-custom-theme",
  "panel": {
    "background": "rgba(18, 18, 18, 0.85)",
    "borderRadius": 18,
    "shadow": "0 14px 36px rgba(0, 0, 0, 0.65)"
  },
  "settings": {
    "panelBg": "rgba(30, 30, 30, 0.55)",
    "panelBorder": "rgba(255, 255, 255, 0.10)",
    "text": "#FFFFFF",
    "textMuted": "rgba(200, 200, 200, 0.70)",
    "itemHover": "rgba(255, 255, 255, 0.08)",
    "itemActive": "rgba(255, 255, 255, 0.14)",
    "accent": "#74C7EC"
  },
  "controls": {
    "iconColor": "#E5E5E5",
    "iconColorActive": "#FFFFFF"
  },
  "playbar": {
    "trackBg": "rgba(255, 255, 255, 0.18)",
    "trackFill": "linear-gradient(90deg, #FFFFFF 0%, #CCCCCC 100%)",
    "thumbColor": "#FFFFFF",
    "timeTextColor": "rgba(255, 255, 255, 0.65)"
  },
  "typography": {
    "songTitle": { "color": "#FFFFFF", "weight": 600 },
    "songArtist": { "color": "rgba(255, 255, 255, 0.70)", "weight": 400 }
  },
  "actions": {
    "iconColor": "#FFFFFF",
    "iconBackground": "rgba(255, 255, 255, 0.06)",
    "iconBackgroundHover": "rgba(255, 255, 255, 0.14)"
  },
  "cover": {
    "borderColor": "rgba(255, 255, 255, 0.18)",
    "borderRadius": 12
  }
}"##;

pub(super) fn saved() -> Vec<CustomTheme> {
    custom_themes::load_custom_themes(AppHandle)
}

pub(super) fn editor(
    inputs: &mut Vec<Subscription>,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> Entity<TextInput> {
    let editor = cx.new(|cx| {
        TextInput::new(window, cx)
            .multiline(true)
            .submit_on_enter(false)
            .default_value(DEFAULT_THEME)
            .text_size(px(12.))
            .line_height(px(16.))
            .font_family(MONO)
    });
    inputs.push(cx.subscribe(&editor, |this, _, event, cx| {
        if matches!(event, TextInputEvent::Change) {
            (this.checked, this.saved) = (None, None);
        }
        cx.notify();
    }));
    editor
}

fn put_on(name: String) {
    settings::write(|settings| settings.theme = name);
    theme::apply();
}

/// The hues around a circle, as `conic-gradient` lays them.
fn wheel() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            use image::{Rgba, RgbaImage};
            const EDGE: u32 = 56;
            thread_local! {
                static WHEEL: std::sync::Arc<gpui::RenderImage> = {
                    let hues = Fill::parse(
                        "linear-gradient(90deg, #ff004c, #ffb300, #22c55e, #22d3ee, #3b82f6, \
                         #a855f7, #ff004c)",
                    );
                    let Some(Fill::Gradient(hues)) = hues else { unreachable!() };
                    paint::to_render_image(RgbaImage::from_fn(EDGE, EDGE, |x, y| {
                        let middle = EDGE as f32 / 2.;
                        let (dx, dy) = (x as f32 + 0.5 - middle, y as f32 + 0.5 - middle);
                        let turn = dx.atan2(-dy) / std::f32::consts::TAU;
                        let hue = hues.at(turn.rem_euclid(1.));
                        Rgba([hue.r, hue.g, hue.b, 1.].map(|part| (part * 255.).round() as u8))
                    }))
                };
            }
            WHEEL.with(|wheel| paint::paint_cover(wheel, bounds, 14., window));
        },
    )
    .absolute()
    .size_full()
}

fn slim(id: &'static str) -> Stateful<Div> {
    edged(id, white(0.1))
        .gap(px(4.))
        .px(px(12.))
        .py(px(6.))
        .face(12., 400)
        .line_height(px(16.))
        .hover(|button| button.bg(white(0.1)))
}

impl SettingsView {
    pub(super) fn appearance(
        &mut self,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let current = SETTINGS.read().theme.clone();
        let shown = current
            .strip_prefix(CUSTOM_PREFIX)
            .map(str::to_string)
            .unwrap_or_else(|| {
                let advanced = ADVANCED
                    .iter()
                    .find(|entry| current.strip_prefix(ADVANCED_PREFIX) == Some(entry.id));
                advanced.map_or(current.clone(), |entry| entry.label.to_string())
            });
        let back = |chosen: bool| match chosen {
            true => look.theme.settings_active,
            false => look.theme.settings_bg,
        };
        let built_in = THEMES.map(|(name, swatch)| {
            edged(name, white(0.1))
                .px(px(12.))
                .py(px(8.))
                .gap(px(8.))
                .bg(back(current == name))
                .on_click(move |_, _, _| put_on(name.into()))
                .child(
                    div()
                        .relative()
                        .size(px(16.))
                        .children(Fill::parse(swatch).map(|fill| paint::layer(&fill, 8.)))
                        .child(
                            div()
                                .absolute()
                                .size_full()
                                .rounded_full()
                                .border_1()
                                .border_color(white(0.2)),
                        ),
                )
                .child(name)
        });
        stack(16.)
            .when(!look.desktop, |page| page.child(opacity(look)))
            .child(self.visualizer(look, window, cx))
            .when(look.desktop, |page| page.child(videos(look, window, cx)))
            .child(
                spread()
                    .child(div().face(14., 500).child("Built-in Themes"))
                    .child(small().child(format!("Current: {shown}"))),
            )
            .child(div().grid().grid_cols(2).gap(px(12.)).children(built_in))
            .when(look.desktop, |page| {
                page.child(line(8.))
                    .child(
                        spread()
                            .child(div().face(14., 500).child("Advanced Themes"))
                            .child(small().child("Restyle the whole desktop app")),
                    )
                    .child(advanced(look, &current))
                    .child(self.background(look, cx))
            })
            .when(!self.themes.is_empty(), |page| {
                page.child(line(8.))
                    .child(div().face(14., 500).child("Custom Themes"))
                    .child(stack(8.).children(self.themes.iter().map(|theme| {
                        let name = theme.name.clone();
                        let chosen = current.strip_prefix(CUSTOM_PREFIX) == Some(&name);
                        custom(name, back(chosen), cx)
                    })))
            })
    }

    fn visualizer(&self, look: &Look, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let (on, chosen, intensity) = {
            let settings = SETTINGS.read();
            (
                settings.show_music_visualizer,
                settings.music_visualizer_color.clone(),
                settings.music_visualizer_intensity,
            )
        };
        let text = look.theme.settings_text;
        let colors = VISUALIZER_COLORS.map(|(id, label)| {
            let selected = chosen == id;
            button(id, look.accent)
                .relative()
                .size(px(28.))
                .rounded_full()
                .when(selected, |swatch| {
                    swatch.shadow(vec![
                        gpui::BoxShadow::new(px(0.), px(0.), look.accent).spread_radius(px(2.)),
                    ])
                })
                .tooltip(tip(label))
                .aria_label(label)
                .on_click(move |_, _, _| {
                    settings::write(|settings| settings.music_visualizer_color = id.into())
                })
                .map(|swatch| match id {
                    "random" => swatch.child(wheel()),
                    "theme" => swatch.bg(look.accent),
                    id => swatch.bg(color(id)),
                })
                .child(
                    div()
                        .absolute()
                        .size_full()
                        .rounded_full()
                        .border_2()
                        .border_color(if selected { text } else { white(0.2) }),
                )
        });
        let slide = |value: f32, done, _: &mut App| {
            SETTINGS.update(|settings| settings.music_visualizer_intensity = value as _);
            if done {
                settings::save();
            }
        };
        let options = || {
            div()
                .mt(px(16.))
                .pt(px(16.))
                .border_t_1()
                .border_color(white(0.1))
                .child(
                    spread()
                        .mb(px(8.))
                        .child(small().child("Intensity"))
                        .child(small().child(format!("{intensity}%"))),
                )
                .child(
                    between(
                        "20%",
                        look.slider("intensity", f32::from(intensity), (20., 200.), slide)
                            .step(5.),
                        "200%",
                    )
                    .mb(px(16.)),
                )
                .child(small().mb(px(8.)).child("Color"))
                .child(div().flex().flex_wrap().gap(px(8.)).children(colors))
        };
        look.card(false)
            .child(
                spread()
                    .gap(px(16.))
                    .child(explained(
                        Icon::MusicNote,
                        "Music Visualizer",
                        "Show a wave-like glow around the player that reacts to the music and \
                         volume. Only visible in the player while something is playing.",
                    ))
                    .child(
                        look.switch("visualizer", on, look.accent, window, cx, move |_, _| {
                            settings::write(|settings| settings.show_music_visualizer = !on)
                        }),
                    ),
            )
            .when(on, |card| card.child(options()))
    }

    fn background(&self, look: &Look, cx: &mut Context<Self>) -> Div {
        let dim = SETTINGS.read().theme_background_dim;
        let image = skins::BACKGROUND.get();
        let busy = self.image_busy;
        look.card(false)
            .child(
                spread()
                    .gap(px(16.))
                    .child(explained(
                        Icon::ImageSquare,
                        "Background image",
                        "Replaces the scenery of every advanced theme with your own picture.",
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(8.))
                            .when(image.is_some(), |buttons| {
                                buttons.child(
                                    button("remove-image", look.accent)
                                        .p(px(8.))
                                        .rounded(px(8.))
                                        .hover(|button| button.bg(gpui::rgba(0xfb2c364d)))
                                        .tooltip(tip("Remove background image"))
                                        .when(busy, |button| button.opacity(0.5))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.remove_image(cx)),
                                        )
                                        .child(icon(Icon::Trash, 16., Weight::Regular)),
                                )
                            })
                            .child(
                                edged("choose-image", white(0.1))
                                    .gap(px(8.))
                                    .px(px(12.))
                                    .py(px(8.))
                                    .hover(|button| button.bg(white(0.1)))
                                    .when(busy, |button| button.opacity(0.5))
                                    .on_click(cx.listener(|this, _, _, cx| this.choose_image(cx)))
                                    .child(match busy {
                                        true => spinner(16., Weight::Bold),
                                        false => icon(Icon::UploadSimple, 16., Weight::Bold),
                                    })
                                    .child(if image.is_some() { "Replace" } else { "Upload" }),
                            ),
                    ),
            )
            .children(
                self.image_error
                    .clone()
                    .map(|error| small().mt(px(12.)).text_color(gpui::rgb(RED)).child(error)),
            )
            .children(image.map(|image| {
                div()
                    .mt(px(16.))
                    .pt(px(16.))
                    .border_t_1()
                    .border_color(white(0.1))
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .w(px(96.))
                            .h(px(54.))
                            .child(
                                canvas(
                                    |_, _, _| (),
                                    move |bounds, _, window, _| {
                                        paint::paint_cover(&image.shown, bounds, 8., window)
                                    },
                                )
                                .absolute()
                                .size_full(),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .size_full()
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(white(0.1)),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                spread()
                                    .mb(px(8.))
                                    .child(small().child("Fade"))
                                    .child(small().child(format!("{dim}%"))),
                            )
                            .child(
                                look.slider(
                                    "background-dim",
                                    f32::from(dim),
                                    (0., 80.),
                                    |value, done, _| {
                                        SETTINGS.update(|settings| {
                                            settings.theme_background_dim = value as _
                                        });
                                        if done {
                                            settings::save();
                                        }
                                    },
                                )
                                .step(5.),
                            ),
                    )
            }))
    }

    fn choose_image(&mut self, cx: &mut Context<Self>) {
        if self.image_busy {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a background image".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.keep_image(path, cx));
        })
        .detach();
    }

    fn keep_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.image_busy = true;
        self.image_error = None;
        let work = async_runtime::spawn_blocking(move || {
            let size = std::fs::metadata(&path)
                .map_err(|error| error.to_string())?
                .len();
            if size > MAX_IMAGE_BYTES as u64 {
                return Err("The image is larger than 25 MB.".to_string());
            }
            let bytes = std::fs::read(&path).map_err(|error| error.to_string())?;
            if images::decode(&bytes, 64).is_none() {
                return Err("Choose an image file.".into());
            }
            theme_background::save_theme_background(AppHandle, &bytes)
        });
        fetch(
            cx,
            async move { work.await.map_err(|error| error.to_string())? },
            |this, kept, _| {
                this.image_busy = false;
                match kept {
                    Ok(()) => {
                        // A new token each time, as the file keeps its name.
                        let token = crate::model::now_ms().to_string();
                        settings::write(|settings| settings.theme_background = Some(token));
                        skins::load_background();
                    }
                    Err(error) => this.image_error = Some(error),
                }
            },
        );
        cx.notify();
    }

    fn remove_image(&mut self, cx: &mut Context<Self>) {
        self.image_error = theme_background::delete_theme_background(AppHandle).err();
        if self.image_error.is_none() {
            settings::write(|settings| settings.theme_background = None);
            skins::load_background();
        }
        cx.notify();
    }

    fn export(&mut self, name: String, cx: &mut Context<Self>) {
        let json = match custom_themes::export_custom_theme(AppHandle, name.clone()) {
            Ok(json) => json,
            Err(error) => return log::error!("the theme could not be exported: {error}"),
        };
        let folder = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let path = cx.prompt_for_new_path(&folder, Some(&format!("{name}.json")));
        cx.spawn(async move |_, _| {
            if let Ok(Ok(Some(path))) = path.await
                && let Err(error) = std::fs::write(path, json)
            {
                log::error!("the theme could not be exported: {error}");
            }
        })
        .detach();
    }

    fn delete(&mut self, name: String, cx: &mut Context<Self>) {
        let current = format!("{CUSTOM_PREFIX}{name}");
        if let Err(error) = custom_themes::delete_custom_theme(AppHandle, name) {
            return log::error!("the theme could not be deleted: {error}");
        }
        self.themes = saved();
        if SETTINGS.read().theme == current {
            put_on("dark".into());
        }
        cx.notify();
    }

    fn save_theme(&mut self, cx: &mut Context<Self>) {
        let json = self.editor.read(cx).value().to_string();
        let checked = theme::validate(&json);
        self.saved = checked.is_ok().then(|| {
            custom_themes::save_custom_theme(AppHandle, json).map(|name| {
                // The one that is on may be the one that was changed.
                if SETTINGS.read().theme == format!("{CUSTOM_PREFIX}{name}") {
                    theme::apply();
                }
            })
        });
        self.checked = Some(checked);
        self.themes = saved();
        cx.notify();
    }

    pub(super) fn studio(
        &mut self,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let view = f32::from(window.viewport_size().height);
        let height = match look.desktop {
            true => {
                let layout = SETTINGS.read().desktop_layout.clone().unwrap_or_default();
                let player = layout
                    .player_height
                    .filter(|height| *height > 0)
                    .unwrap_or(92);
                (view - player as f32 - 240.).max(320.)
            }
            false => (view - 260.).max(200.),
        };
        let status = self.checked.clone().map(|checked| {
            let mark = |what, weight| icon(what, 12., weight);
            let line = small().flex().items_center().gap(px(4.));
            match checked {
                Ok(()) => line
                    .text_color(green())
                    .child(mark(Icon::Check, Weight::Bold))
                    .child("Valid"),
                Err(error) => line
                    .text_color(color("#ef4444"))
                    .child(mark(Icon::Warning, Weight::Fill))
                    .child(error),
            }
        });
        let part = |what| icon(what, 12., Weight::Regular);
        let text = |this: &Self, cx: &Context<Self>| this.editor.read(cx).value().to_string();
        let buttons = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                slim("validate")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.checked = Some(theme::validate(&text(this, cx)));
                        this.saved = None;
                        cx.notify();
                    }))
                    .child(part(Icon::Check))
                    .child("Validate"),
            )
            .child(
                slim("preview")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let shown = theme::preview(&text(this, cx));
                        if shown.is_err() {
                            this.saved = None;
                        }
                        this.checked = Some(shown);
                        cx.notify();
                    }))
                    .child(part(Icon::Eye))
                    .child("Preview"),
            )
            .child(
                slim("save")
                    .border_color(look.theme.settings_text)
                    .on_click(cx.listener(|this, _, _, cx| this.save_theme(cx)))
                    .child(part(Icon::FloppyDisk))
                    .child("Save"),
            );
        let editor = self.editor.clone();
        let focus = editor.clone();
        stack(16.)
            .child(
                spread()
                    .child(div().face(14., 500).child("Theme Editor"))
                    .children(status),
            )
            .child(
                field(&editor, black(0.3))
                    .id("theme-editor")
                    .p(px(12.))
                    .h(px(height))
                    .flex_none()
                    .overflow_y_scroll()
                    .on_click(move |_, window, cx| {
                        focus.update(cx, |editor, cx| editor.focus(window, cx))
                    }),
            )
            .child(
                spread().gap(px(8.)).child(buttons).child(
                    slim("reset")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.editor
                                .update(cx, |editor, cx| editor.set_value(DEFAULT_THEME, cx));
                            (this.checked, this.saved) = (None, None);
                            cx.notify();
                        }))
                        .child(part(Icon::X))
                        .child("Reset"),
                ),
            )
            .children(self.saved.clone().map(|saved| {
                let (tone, text) = match saved {
                    Ok(()) => (green(), "Theme saved successfully!".to_string()),
                    Err(error) => (color("#ef4444"), error),
                };
                small()
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(4.))
                    .bg(tone.opacity(0.2))
                    .text_color(tone)
                    .child(text)
            }))
            .when(!self.themes.is_empty(), |page| {
                page.child(line(4.))
                    .child(small().child("Saved Themes (click to edit):"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .children(self.themes.iter().map(|theme| {
                                let name = theme.name.clone();
                                edged(SharedString::from(format!("edit-{name}")), white(0.1))
                                    .rounded(px(4.))
                                    .px(px(8.))
                                    .py(px(4.))
                                    .face(12., 400)
                                    .line_height(px(16.))
                                    .hover(|button| button.bg(white(0.1)))
                                    .child(name.clone())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        match custom_themes::export_custom_theme(
                                            AppHandle,
                                            name.clone(),
                                        ) {
                                            Ok(json) => {
                                                this.editor.update(cx, |editor, cx| {
                                                    editor.set_value(json, cx)
                                                });
                                                (this.checked, this.saved) = (None, None);
                                                cx.notify();
                                            }
                                            Err(error) => {
                                                log::error!(
                                                    "the theme could not be loaded: {error}"
                                                )
                                            }
                                        }
                                    }))
                            })),
                    )
            })
    }
}

/// A slider between what its ends stand for.
fn between(from: &'static str, slider: Slider, to: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(tiny().w(px(36.)).child(from))
        .child(div().flex_1().child(slider))
        .child(tiny().w(px(36.)).text_right().child(to))
}

fn opacity(look: &Look) -> Div {
    let opacity = SETTINGS.read().window_opacity;
    let slide = |value: f32, done, _: &mut App| {
        SETTINGS.update(|settings| settings.window_opacity = value as _);
        if done {
            settings::save();
        }
    };
    look.card(false)
        .child(
            spread()
                .gap(px(16.))
                .child(explained(
                    Icon::Eye,
                    "Window Opacity",
                    "Adjust how transparent the desktop player window appears.",
                ))
                .child(small().child(format!("{opacity}%"))),
        )
        .child(
            between(
                "35%",
                look.slider("opacity", f32::from(opacity), (35., 100.), slide),
                "100%",
            )
            .mt(px(16.)),
        )
}

fn videos(look: &Look, window: &mut Window, cx: &mut Context<SettingsView>) -> Div {
    let (side, behind) = {
        let settings = SETTINGS.read();
        (
            settings.music_video_sidebar,
            settings.music_video_background,
        )
    };
    // One place at a time.
    let set = |side: bool, behind: bool| {
        settings::write(|settings| {
            settings.music_video_sidebar = side;
            settings.music_video_background = behind;
        })
    };
    let place = |title: &'static str, text: &'static str| {
        div()
            .flex_1()
            .min_w_0()
            .child(title)
            .child(small().mt(px(2.)).child(text))
    };
    look.card(false)
        .child(explained(
            Icon::FilmStrip,
            "Music videos",
            "Plays the song's music video, muted and in step with Spotify. Orion finds it on \
             YouTube by itself. One place at a time.",
        ))
        .child(
            spread()
                .mt(px(16.))
                .gap(px(16.))
                .child(place(
                    "In the side panel",
                    "Takes the cover's place in the Now playing panel.",
                ))
                .child(
                    look.switch("video-side", side, look.accent, window, cx, move |_, _| {
                        set(!side, false)
                    }),
                ),
        )
        .child(
            spread()
                .mt(px(12.))
                .gap(px(16.))
                .child(place(
                    "Behind the app",
                    "Plays dimmed behind Home, Search and your playlists.",
                ))
                .child(look.switch(
                    "video-behind",
                    behind,
                    look.accent,
                    window,
                    cx,
                    move |_, _| set(false, !behind),
                )),
        )
}

fn advanced(look: &Look, current: &str) -> Div {
    div()
        .grid()
        .grid_cols(2)
        .gap(px(12.))
        .children(ADVANCED.iter().map(|entry| {
            let value = format!("{ADVANCED_PREFIX}{}", entry.id);
            let selected = current == value;
            div()
                .id(entry.id)
                .tab_index(0)
                .cursor_pointer()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(8.))
                .rounded(px(12.))
                .border_1()
                .border_color(if selected { look.accent } else { white(0.1) })
                .bg(if selected {
                    look.theme.settings_active
                } else {
                    look.theme.settings_bg
                })
                .on_click(move |_, _, _| put_on(value.clone()))
                .child(skins::preview(entry.skin))
                .child(
                    spread()
                        .gap(px(8.))
                        .px(px(4.))
                        .child(div().face(14., 500).child(entry.label))
                        .when(selected, |row| {
                            row.child(icon(Icon::Check, 14., Weight::Bold).text_color(look.accent))
                        }),
                )
                .child(small().px(px(4.)).pb(px(4.)).child(entry.description))
        }))
}

fn custom(name: String, back: Hsla, cx: &mut Context<SettingsView>) -> Div {
    let id = |what: &str| SharedString::from(format!("{what}-{name}"));
    let tool = |id: SharedString, label: &'static str, what: Icon, tone: Hsla| {
        button(id, white(0.6))
            .p(px(4.))
            .rounded(px(4.))
            .hover(move |button| button.bg(tone))
            .tooltip(tip(label))
            .child(icon(what, 14., Weight::Regular))
    };
    let (wear, export, delete) = (name.clone(), name.clone(), name.clone());
    spread()
        .px(px(12.))
        .py(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(white(0.1))
        .bg(back)
        .child(
            button(id("wear"), white(0.6))
                .flex_1()
                .justify_start()
                .gap(px(8.))
                .hover(|button| button.opacity(0.8))
                .on_click(move |_, _, _| put_on(format!("{CUSTOM_PREFIX}{wear}")))
                .child(icon(Icon::PaintBrush, 14., Weight::Fill))
                .child(name.clone()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    tool(id("export"), "Export", Icon::Download, white(0.1)).on_click(
                        cx.listener(move |this, _, _, cx| this.export(export.clone(), cx)),
                    ),
                )
                .child(
                    tool(
                        id("delete"),
                        "Delete",
                        Icon::Trash,
                        gpui::rgba(0xfb2c364d).into(),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.delete(delete.clone(), cx))),
                ),
        )
}
