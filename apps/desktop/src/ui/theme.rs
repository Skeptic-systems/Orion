//! Orion's themes. They are written in CSS terms, for the mini player floating
//! over the desktop; the main window's opaque surfaces are derived from them.
//! Advanced themes also carry a [`Skin`] that restyles the main window.

use crate::backend::custom_themes;
use crate::host::AppHandle;
use crate::settings::SETTINGS;
use crate::ui::assets::Files;
use gpui::{Background, BoxShadow, Hsla, Rgba, linear_color_stop, linear_gradient, px};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

// Colours -------------------------------------------------------------------

/// A colour as CSS writes it, red, green, blue and alpha from 0 to 1.
pub fn css(text: &str) -> Option<Rgba> {
    let color = csscolorparser::parse(text.trim()).ok()?;
    Some(Rgba {
        r: color.r,
        g: color.g,
        b: color.b,
        a: color.a,
    })
}

/// For the colours written in this program.
pub fn color(text: &str) -> Hsla {
    css(text).map(Hsla::from).unwrap_or_default()
}

pub const fn white(alpha: f32) -> Hsla {
    Hsla {
        h: 0.,
        s: 0.,
        l: 1.,
        a: alpha,
    }
}

pub const fn black(alpha: f32) -> Hsla {
    Hsla {
        h: 0.,
        s: 0.,
        l: 0.,
        a: alpha,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    /// In degrees, clockwise from pointing up, as in CSS.
    pub angle: f32,
    pub stops: Vec<(Rgba, f32)>,
}

impl Gradient {
    /// The colour `at` of the way along, mixed as CSS does: premultiplied.
    pub fn at(&self, at: f32) -> Rgba {
        let Some(first) = self.stops.first() else {
            return Rgba::default();
        };
        let mut before = first;
        for stop in &self.stops {
            if stop.1 >= at {
                let span = stop.1 - before.1;
                let share = if span > 0. {
                    (at - before.1) / span
                } else {
                    1.
                };
                return mix_premultiplied(before.0, stop.0, share.clamp(0., 1.));
            }
            before = stop;
        }
        before.0
    }
}

pub fn mix_premultiplied(from: Rgba, to: Rgba, share: f32) -> Rgba {
    let a = from.a + (to.a - from.a) * share;
    if a <= 0. {
        return Rgba::default();
    }
    let channel = |x: f32, y: f32| (x * from.a * (1. - share) + y * to.a * share) / a;
    Rgba {
        r: channel(from.r, to.r),
        g: channel(from.g, to.g),
        b: channel(from.b, to.b),
        a,
    }
}

/// What a surface is painted with.
#[derive(Clone, Debug, PartialEq)]
pub enum Fill {
    Solid(Hsla),
    Gradient(Arc<Gradient>),
}

impl Fill {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let Some(inner) = text
            .strip_prefix("linear-gradient(")
            .and_then(|rest| rest.strip_suffix(')'))
        else {
            return css(text).map(|color| Fill::Solid(color.into()));
        };
        let mut parts = split_top_level(inner).into_iter().peekable();
        let angle = match parts.peek().copied().and_then(direction) {
            Some(angle) => {
                parts.next();
                angle
            }
            None => 180.,
        };
        let raw: Vec<(Rgba, Option<f32>)> = parts.map(color_stop).collect::<Option<_>>()?;
        Some(Fill::Gradient(Arc::new(Gradient {
            angle,
            stops: place_stops(&raw),
        })))
    }

    /// For GPUI's own painting, which knows gradients of two colours only.
    pub fn background(&self) -> Option<Background> {
        match self {
            Fill::Solid(color) => Some((*color).into()),
            Fill::Gradient(gradient) => match gradient.stops[..] {
                [(from, 0.), (to, 1.)] => Some(linear_gradient(
                    gradient.angle,
                    linear_color_stop(from, 0.),
                    linear_color_stop(to, 1.),
                )),
                _ => None,
            },
        }
    }

    /// One colour standing for all of it.
    pub fn color(&self) -> Hsla {
        match self {
            Fill::Solid(color) => *color,
            Fill::Gradient(gradient) => gradient.at(0.5).into(),
        }
    }
}

impl From<Hsla> for Fill {
    fn from(color: Hsla) -> Self {
        Fill::Solid(color)
    }
}

/// Splits at the commas that are not inside parentheses.
fn split_top_level(text: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut start) = (Vec::new(), 0i32, 0);
    for (at, char) in text.char_indices() {
        match char {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(text[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts
}

/// Splits at the spaces that are not inside parentheses.
fn words(text: &str) -> Vec<&str> {
    let (mut words, mut depth, mut start) = (Vec::new(), 0i32, None);
    for (at, char) in text.char_indices() {
        match char {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if char.is_whitespace() && depth == 0 {
            if let Some(start) = start.take() {
                words.push(&text[start..at]);
            }
        } else {
            start.get_or_insert(at);
        }
    }
    words.extend(start.map(|start| &text[start..]));
    words
}

fn direction(text: &str) -> Option<f32> {
    if let Some(degrees) = text.strip_suffix("deg") {
        return degrees.trim().parse().ok();
    }
    Some(match text.strip_prefix("to ")?.trim() {
        "top" => 0.,
        "top right" | "right top" => 45.,
        "right" => 90.,
        "bottom right" | "right bottom" => 135.,
        "bottom" => 180.,
        "bottom left" | "left bottom" => 225.,
        "left" => 270.,
        "top left" | "left top" => 315.,
        _ => return None,
    })
}

fn color_stop(text: &str) -> Option<(Rgba, Option<f32>)> {
    let words = words(text);
    let (last, color) = words.split_last()?;
    match last
        .strip_suffix('%')
        .and_then(|percent| percent.parse::<f32>().ok())
    {
        Some(percent) => Some((css(&color.join(" "))?, Some(percent / 100.))),
        None => Some((css(text)?, None)),
    }
}

/// Stops without a place are spread evenly between their neighbours.
fn place_stops(raw: &[(Rgba, Option<f32>)]) -> Vec<(Rgba, f32)> {
    let last = raw.len().saturating_sub(1);
    let place = |at: usize| match (at, raw[at].1) {
        (_, Some(place)) => Some(place),
        (0, None) => Some(0.),
        (at, None) if at == last => Some(1.),
        _ => None,
    };
    (0..raw.len())
        .map(|at| {
            let place = place(at).unwrap_or_else(|| {
                let (before, from) = (0..at)
                    .rev()
                    .find_map(|i| Some((i, place(i)?)))
                    .unwrap_or((0, 0.));
                let (after, to) = (at..raw.len())
                    .find_map(|i| Some((i, place(i)?)))
                    .unwrap_or((last, 1.));
                from + (to - from) * (at - before) as f32 / (after - before) as f32
            });
            (raw[at].0, place)
        })
        .collect()
}

fn shadows(text: &str) -> Vec<BoxShadow> {
    split_top_level(text)
        .into_iter()
        .filter_map(|shadow| {
            let (mut inset, mut lengths, mut color) = (false, Vec::new(), None);
            for word in words(shadow) {
                if word == "inset" {
                    inset = true;
                } else if let Ok(length) = word.trim_end_matches("px").parse::<f32>() {
                    lengths.push(length);
                } else {
                    color = css(word);
                }
            }
            let length = |at: usize| px(lengths.get(at).copied().unwrap_or(0.));
            (lengths.len() >= 2).then(|| BoxShadow {
                inset,
                ..BoxShadow::new(length(0), length(1), color.unwrap_or_default().into())
                    .blur_radius(length(2))
                    .spread_radius(length(3))
            })
        })
        .collect()
}

pub fn shadow(x: f32, y: f32, blur: f32, color: Hsla) -> BoxShadow {
    BoxShadow::new(px(x), px(y), color).blur_radius(px(blur))
}

// The main window's surfaces --------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skin {
    LiquidGlass,
    Ambient,
    Editorial,
    Neon,
}

pub struct Advanced {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub skin: Skin,
}

/// Stored in `settings.theme` as this prefix plus the id.
pub const ADVANCED_PREFIX: &str = "advanced:";
pub const CUSTOM_PREFIX: &str = "custom:";

pub const ADVANCED: [Advanced; 4] = [
    Advanced {
        id: "liquid-glass",
        label: "Liquid Glass",
        description: "Floating panes of frosted glass over a vivid wallpaper.",
        skin: Skin::LiquidGlass,
    },
    Advanced {
        id: "ambient",
        label: "Ambient",
        description: "Dark cards lit by the colours of the song that is playing.",
        skin: Skin::Ambient,
    },
    Advanced {
        id: "editorial",
        label: "Editorial",
        description: "Warm paper, ink rules and serif type, like a music magazine.",
        skin: Skin::Editorial,
    },
    Advanced {
        id: "neon",
        label: "Neon Drive",
        description: "A synthwave night with a glowing horizon grid.",
        skin: Skin::Neon,
    },
];

pub const BUILT_IN: [&str; 10] = [
    "dark",
    "light",
    "dracula",
    "catppuccin",
    "milka",
    "bmw",
    "youtube",
    "chatgpt",
    "aurora",
    "ember",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surfaces {
    pub bg: Hsla,
    pub raised: Hsla,
    pub surface: Hsla,
    pub strong: Hsla,
    pub hover: Hsla,
    pub border: Hsla,
    pub chrome: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub dim: Hsla,
    pub accent: Hsla,
    pub contrast: Hsla,
    pub radius: f32,
    /// Restyles the parts drawn on these surfaces.
    pub skin: Option<Skin>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub skin: Option<Skin>,

    pub panel: Fill,
    pub panel_radius: f32,
    pub panel_shadow: Vec<BoxShadow>,
    pub controls: Hsla,
    pub controls_active: Hsla,
    pub bar: Fill,
    pub bar_fill: Fill,
    pub bar_thumb: Fill,
    pub bar_time: Hsla,
    pub title: Hsla,
    pub artist: Hsla,
    pub actions: Hsla,
    pub actions_bg: Hsla,
    pub actions_bg_hover: Hsla,
    pub cover_border: Hsla,
    pub cover_radius: f32,

    pub settings_bg: Hsla,
    pub settings_border: Hsla,
    pub settings_text: Hsla,
    pub settings_muted: Hsla,
    pub settings_header: Hsla,
    pub settings_hover: Hsla,
    pub settings_active: Hsla,
    pub settings_accent: Hsla,

    /// The main window, with the skin's own colours if there is one.
    pub desktop: Surfaces,
    /// The same for the mini player, which wears no skin.
    pub mini: Surfaces,
    /// The window's caption and its text, as `#rrggbb`.
    pub titlebar: (String, String),
}

type Rgb = [f32; 3];
const FALLBACK_BASE: Rgb = [16., 16., 16.];

/// Lays a colour over `base`. Gradients and keywords fall back to it.
fn flatten(text: Option<&str>, base: Rgb) -> Rgb {
    let known = |text: &&str| {
        ["#", "rgb", "hsl"]
            .iter()
            .any(|start| text.starts_with(start))
    };
    let Some(over) = text.filter(known).and_then(css) else {
        return base;
    };
    let channel = |over: f32, base: f32, alpha: f32| {
        (over * 255. * alpha + base * (1. - alpha))
            .round()
            .clamp(0., 255.)
    };
    [
        channel(over.r, base[0], over.a),
        channel(over.g, base[1], over.a),
        channel(over.b, base[2], over.a),
    ]
}

fn mix(from: Rgb, to: Rgb, share: f32) -> Rgb {
    std::array::from_fn(|i| {
        (from[i] + (to[i] - from[i]) * share)
            .round()
            .clamp(0., 255.)
    })
}

fn solid([r, g, b]: Rgb) -> Hsla {
    Rgba {
        r: r / 255.,
        g: g / 255.,
        b: b / 255.,
        a: 1.,
    }
    .into()
}

fn hex([r, g, b]: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", r as u8, g as u8, b as u8)
}

fn luminance(color: Rgb) -> f32 {
    let [r, g, b] = color.map(|value| {
        let srgb = value / 255.;
        if srgb <= 0.03928 {
            srgb / 12.92
        } else {
            ((srgb + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The window has nothing behind it, so the theme's translucent panel is
/// flattened and tinted into a few elevations: toward white on dark themes and
/// toward black on light ones.
fn derive(theme: &Value, panel: &str, radius: f32) -> (Surfaces, (String, String)) {
    let base = flatten(Some(panel), FALLBACK_BASE);
    let light = luminance(base) > 0.45;
    let (lift, sink) = if light {
        ([0.; 3], [255.; 3])
    } else {
        ([255.; 3], [0.; 3])
    };
    let own = |key: &str| theme["settings"][key].as_str();
    let pick = |key: &str, on_light: &str, on_dark: &str| {
        own(key)
            .and_then(css)
            .map_or_else(|| color(if light { on_light } else { on_dark }), Hsla::from)
    };
    let accent = own("accent").unwrap_or("#1ed760");
    let accent_rgb = flatten(Some(accent), base);
    let text = own("text").unwrap_or(if light { "#101010" } else { "#f7f5ef" });
    let surfaces = Surfaces {
        bg: solid(mix(base, sink, 0.35)),
        raised: solid(base),
        surface: solid(mix(base, lift, 0.06)),
        strong: solid(mix(base, lift, 0.12)),
        hover: solid(mix(base, lift, 0.16)),
        border: own("panelBorder")
            .and_then(css)
            .map_or_else(|| solid(mix(base, lift, 0.18)), Hsla::from),
        chrome: solid(mix(base, sink, 0.18)),
        text: pick("text", "#101010", "#f7f5ef"),
        muted: pick("textMuted", "rgba(16,16,16,0.66)", "rgba(247,245,239,0.66)"),
        dim: color(if light {
            "rgba(16,16,16,0.4)"
        } else {
            "rgba(247,245,239,0.4)"
        }),
        accent: color(accent),
        contrast: color(if luminance(accent_rgb) > 0.5 {
            "#0b0b0b"
        } else {
            "#ffffff"
        }),
        radius,
        skin: None,
    };
    let titlebar = (hex(mix(base, sink, 0.18)), hex(flatten(Some(text), base)));
    (surfaces, titlebar)
}

/// The colours a skin gives the main window in place of the derived ones.
fn skinned(skin: Skin, radius: f32) -> Surfaces {
    let [
        bg,
        raised,
        surface,
        strong,
        hover,
        border,
        chrome,
        text,
        muted,
        dim,
        accent,
        contrast,
    ] = match skin {
        Skin::LiquidGlass => [
            "#1d2150",
            "rgba(44, 48, 96, 0.94)",
            "rgba(255, 255, 255, 0.1)",
            "rgba(255, 255, 255, 0.16)",
            "rgba(255, 255, 255, 0.26)",
            "rgba(255, 255, 255, 0.24)",
            "rgba(255, 255, 255, 0.08)",
            "#ffffff",
            "rgba(255, 255, 255, 0.76)",
            "rgba(255, 255, 255, 0.52)",
            "#6cd4ff",
            "#06243a",
        ],
        Skin::Ambient => [
            "#0b0b0d",
            "#1c1c1f",
            "rgba(255, 255, 255, 0.06)",
            "rgba(255, 255, 255, 0.1)",
            "rgba(255, 255, 255, 0.16)",
            "rgba(255, 255, 255, 0.09)",
            "rgba(16, 16, 18, 0.66)",
            "#ffffff",
            "rgba(255, 255, 255, 0.64)",
            "rgba(255, 255, 255, 0.42)",
            "#1ed760",
            "#000000",
        ],
        Skin::Editorial => [
            "#f2ece1",
            "#fbf7ef",
            "rgba(28, 25, 21, 0.05)",
            "rgba(28, 25, 21, 0.08)",
            "rgba(28, 25, 21, 0.13)",
            "rgba(28, 25, 21, 0.22)",
            "transparent",
            "#1c1915",
            "rgba(28, 25, 21, 0.66)",
            "rgba(28, 25, 21, 0.44)",
            "#d2412a",
            "#fbf7ef",
        ],
        Skin::Neon => [
            "#0c0519",
            "#190b31",
            "rgba(157, 120, 255, 0.07)",
            "rgba(157, 120, 255, 0.13)",
            "rgba(255, 63, 200, 0.18)",
            "rgba(255, 63, 200, 0.3)",
            "rgba(12, 5, 26, 0.82)",
            "#f8efff",
            "rgba(214, 196, 255, 0.74)",
            "rgba(214, 196, 255, 0.46)",
            "#ff3fc8",
            "#ffffff",
        ],
    }
    .map(color);
    Surfaces {
        bg,
        raised,
        surface,
        strong,
        hover,
        border,
        chrome,
        text,
        muted,
        dim,
        accent,
        contrast,
        radius,
        skin: Some(skin),
    }
}

impl Theme {
    fn from_json(theme: &Value, skin: Option<Skin>) -> Self {
        let text =
            |group: &str, key: &str| theme[group][key].as_str().filter(|text| !text.is_empty());
        let fill = |group: &str, key: &str, otherwise: &str| {
            text(group, key)
                .and_then(Fill::parse)
                .or_else(|| Fill::parse(otherwise))
                .unwrap_or(Fill::Solid(Hsla::default()))
        };
        let solid = |group: &str, key: &str, otherwise: &str| fill(group, key, otherwise).color();
        let typed = |key: &str, otherwise: &str| {
            theme["typography"][key]["color"]
                .as_str()
                .and_then(css)
                .map_or_else(|| color(otherwise), Hsla::from)
        };
        let number = |group: &str, key: &str| theme[group][key].as_f64().map(|value| value as f32);
        let panel = text("panel", "background")
            .or_else(|| text("settings", "panelBg"))
            .unwrap_or("#000000");
        let radius = number("panel", "borderRadius");
        let (mini, titlebar) = derive(theme, panel, radius.unwrap_or(14.));
        let settings_text = solid("settings", "text", "#ffffff");
        Self {
            skin,
            panel: Fill::parse(panel).unwrap_or(Fill::Solid(black(1.))),
            panel_radius: radius.unwrap_or(18.),
            panel_shadow: shadows(
                text("panel", "shadow").unwrap_or("0 14px 40px rgba(0,0,0,0.55)"),
            ),
            controls: solid("controls", "iconColor", "#ffffff"),
            controls_active: solid("controls", "iconColorActive", "#ffffff"),
            bar: fill("playbar", "trackBg", "rgba(255,255,255,0.16)"),
            bar_fill: fill(
                "playbar",
                "trackFill",
                "linear-gradient(90deg, #74C7EC 0%, #89B4FA 100%)",
            ),
            bar_thumb: fill("playbar", "thumbColor", "#ffffff"),
            bar_time: solid("playbar", "timeTextColor", "#b0b0b0"),
            title: typed("songTitle", "#ffffff"),
            artist: typed("songArtist", "#b0b0b0"),
            actions: solid("actions", "iconColor", "#ffffff"),
            actions_bg: solid("actions", "iconBackground", "rgba(255,255,255,0.04)"),
            actions_bg_hover: solid("actions", "iconBackgroundHover", "rgba(255,255,255,0.10)"),
            cover_border: solid("cover", "borderColor", "rgba(255,255,255,0.20)"),
            cover_radius: number("cover", "borderRadius").unwrap_or(12.),
            settings_bg: solid("settings", "panelBg", "#000000"),
            settings_border: solid("settings", "panelBorder", "#ffffff1a"),
            settings_text,
            settings_muted: solid("settings", "textMuted", "#e0e0e0"),
            settings_header: text("settings", "headerText")
                .and_then(css)
                .map_or(settings_text, Hsla::from),
            settings_hover: solid("settings", "itemHover", "#ffffff14"),
            settings_active: solid("settings", "itemActive", "#ffffff24"),
            settings_accent: solid("settings", "accent", "#74C7EC"),
            desktop: skin.map_or_else(|| mini.clone(), |skin| skinned(skin, mini.radius)),
            mini,
            titlebar,
        }
    }
}

// The theme in use -------------------------------------------------------------

static THEMES: LazyLock<HashMap<String, Arc<Theme>>> = LazyLock::new(|| {
    let read = |path: String| -> Value {
        Files::get(&path)
            .and_then(|file| serde_json::from_slice(&file.data).ok())
            .unwrap_or_default()
    };
    let plain = BUILT_IN.iter().map(|name| {
        let theme = Theme::from_json(&read(format!("themes/{name}.json")), None);
        (name.to_string(), Arc::new(theme))
    });
    let advanced = ADVANCED.iter().map(|entry| {
        let json = read(format!("themes/advanced/{}.json", entry.id));
        let theme = Theme::from_json(&json, Some(entry.skin));
        (format!("{ADVANCED_PREFIX}{}", entry.id), Arc::new(theme))
    });
    plain.chain(advanced).collect()
});

store!(CURRENT: Arc<Theme> = THEMES["dark"].clone());

pub fn theme() -> Arc<Theme> {
    CURRENT.read().clone()
}

pub fn built_in(name: &str) -> Option<Arc<Theme>> {
    THEMES.get(name).cloned()
}

/// Puts on the theme the settings name; one that is gone becomes the dark one.
pub fn apply() {
    let name = SETTINGS.read().theme.clone();
    let custom = name.strip_prefix(CUSTOM_PREFIX).and_then(|wanted| {
        let theme = custom_themes::load_custom_themes(AppHandle)
            .into_iter()
            .find(|theme| theme.name == wanted)?;
        Some(Arc::new(Theme::from_json(
            &serde_json::to_value(theme).ok()?,
            None,
        )))
    });
    CURRENT.set(
        custom
            .or_else(|| built_in(&name))
            .unwrap_or_else(|| THEMES["dark"].clone()),
    );
}

/// Shows a theme without saving it, for the editor's preview.
pub fn preview(json: &str) -> Result<(), String> {
    validate(json)?;
    let theme: Value = serde_json::from_str(json).map_err(|error| error.to_string())?;
    CURRENT.set(Arc::new(Theme::from_json(&theme, None)));
    Ok(())
}

pub fn validate(json: &str) -> Result<(), String> {
    let theme: Value = serde_json::from_str(json).map_err(|error| error.to_string())?;
    if theme["name"]
        .as_str()
        .is_none_or(|name| name.trim().is_empty())
    {
        return Err("Theme must have a non-empty 'name' field".into());
    }
    for key in [
        "panel",
        "settings",
        "controls",
        "playbar",
        "typography",
        "actions",
        "cover",
    ] {
        if !theme[key].is_null() && !theme[key].is_object() {
            return Err(format!("'{key}' must be an object"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_shipped_themes_are_read() {
        for name in THEMES.keys() {
            let theme = &THEMES[name];
            assert!(!theme.panel_shadow.is_empty(), "{name}");
            assert!(theme.settings_text.a > 0.9, "{name}");
        }
        assert_eq!(THEMES.len(), 14);
    }

    #[test]
    fn the_dark_theme_is_flattened_onto_the_base() {
        // 18 × 0.85 + 16 × 0.15 = 17.7
        assert_eq!(
            flatten(Some("rgba(18, 18, 18, 0.85)"), FALLBACK_BASE),
            [18.; 3]
        );
        assert_eq!(THEMES["dark"].titlebar.0, "#0f0f0f");
        assert_eq!(
            flatten(Some("linear-gradient(red, blue)"), FALLBACK_BASE),
            FALLBACK_BASE
        );
    }

    #[test]
    fn gradients_keep_their_stops() {
        let fill = Fill::parse("linear-gradient(to top, #000, #fff 50%, #000)").unwrap();
        let Fill::Gradient(gradient) = fill else {
            panic!()
        };
        assert_eq!(gradient.angle, 0.);
        let places: Vec<f32> = gradient.stops.iter().map(|stop| stop.1).collect();
        assert_eq!(places, [0., 0.5, 1.]);
        assert!((gradient.at(0.25).r - 0.5).abs() < 0.01);
        let hsl = Fill::parse("linear-gradient(30deg, hsl(231deg 15% 18%) 0%, red 100%)");
        assert!(matches!(hsl, Some(Fill::Gradient(_))));
    }

    #[test]
    fn shadows_are_read_like_css() {
        let all = shadows("inset 0 1px 0 rgba(255, 255, 255, 0.45), 0 0 0 1px red");
        assert_eq!(all.len(), 2);
        assert!(all[0].inset && all[0].offset.y == px(1.));
        assert_eq!(all[1].spread_radius, px(1.));
    }

    #[test]
    fn faulty_themes_are_refused() {
        assert!(validate("{").is_err());
        assert!(validate(r#"{"name": " "}"#).is_err());
        assert!(validate(r#"{"name": "a", "panel": 3}"#).is_err());
        assert!(validate(r#"{"name": "a", "panel": {}}"#).is_ok());
    }
}
