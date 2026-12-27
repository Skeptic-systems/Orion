//! The files drawn with: Phosphor's icons, the logo and Orion's fonts, all in
//! the executable.

use gpui::prelude::*;
use gpui::{
    App, AssetSource, Bounds, ElementId, GlobalElementId, Hitbox, InspectorElementId, LayoutId,
    Pixels, Result, SharedString, StyleRefinement, Styled, Svg, TimedTransformation, Window, px,
    svg,
};
use std::borrow::Cow;

pub const FONT: &str = "Circular Spotify Text";

#[derive(rust_embed::RustEmbed)]
#[folder = "assets/"]
#[include = "icons/*.svg"]
#[include = "images/*.png"]
#[include = "fonts/*.otf"]
#[include = "themes/*.json"]
pub struct Files;

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(egpui::Assets::load_egpui(path).or_else(|| Files::get(path).map(|file| file.data)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(Files::iter()
            .filter(|file| file.starts_with(path))
            .map(|file| SharedString::from(file.to_string()))
            .collect())
    }
}

pub fn load_fonts(cx: &mut App) {
    let fonts = Files::iter()
        .filter(|path| path.starts_with("fonts/"))
        .filter_map(|path| Files::get(&path))
        .map(|file| Cow::Owned(tighten(file.data.into_owned())))
        .collect();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        log::error!("the fonts could not be loaded: {error}");
    }
}

/// Takes the line gap out of an OpenType font. DirectWrite adds it above the
/// text, which then sits lower in its line than a browser would put it.
fn tighten(mut font: Vec<u8>) -> Vec<u8> {
    let number = |at: usize| {
        font.get(at..at + 4)
            .map(|bytes| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };
    let tables = font.get(4..6).map_or(0, |count| {
        usize::from(count[0]) << 8 | usize::from(count[1])
    });
    let table = (0..tables)
        .map(|index| 12 + 16 * index)
        .find(|record| font.get(*record..record + 4) == Some(b"OS/2"))
        .and_then(|record| number(record + 8));
    if let Some(gap) =
        table.and_then(|start| font.get_mut(start as usize + 72..start as usize + 74))
    {
        gap.copy_from_slice(&LINE_GAP.to_be_bytes());
    }
    font
}

/// Not quite nothing: GPUI cuts half pixels off where a browser rounds them up.
const LINE_GAP: i16 = 38;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Bold,
    Fill,
    Duotone,
}

macro_rules! icons {
    ($($name:ident = $file:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon { $($name),* }

        impl Icon {
            #[cfg(test)]
            const ALL: &[Icon] = &[$(Icon::$name),*];

            fn file(self) -> &'static str {
                match self { $(Icon::$name => $file),* }
            }
        }
    };
}

icons! {
    ArrowClockwise = "arrow-clockwise",
    ArrowCounterClockwise = "arrow-counter-clockwise",
    ArrowLeft = "arrow-left",
    ArrowLineDown = "arrow-line-down",
    ArrowLineUp = "arrow-line-up",
    ArrowSquareOut = "arrow-square-out",
    ArrowsOutSimple = "arrows-out-simple",
    Article = "article",
    Brain = "brain",
    Check = "check",
    ClockCounterClockwise = "clock-counter-clockwise",
    Copy = "copy",
    DesktopTower = "desktop-tower",
    DeviceMobile = "device-mobile",
    Devices = "devices",
    DiscordLogo = "discord-logo",
    DotsSixVertical = "dots-six-vertical",
    DotsThree = "dots-three",
    Download = "download",
    DownloadSimple = "download-simple",
    Equalizer = "equalizer",
    Eye = "eye",
    FilmStrip = "film-strip",
    FloppyDisk = "floppy-disk",
    GearSix = "gear-six",
    GithubLogo = "github-logo",
    HardDrives = "hard-drives",
    Heart = "heart",
    House = "house",
    ImageSquare = "image-square",
    Info = "info",
    Link = "link",
    ListPlus = "list-plus",
    MagnifyingGlass = "magnifying-glass",
    MicrophoneStage = "microphone-stage",
    Monitor = "monitor",
    MusicNote = "music-note",
    MusicNotes = "music-notes",
    PaintBrush = "paint-brush",
    PaperPlaneRight = "paper-plane-right",
    PauseCircle = "pause-circle",
    Play = "play",
    PlayCircle = "play-circle",
    Playlist = "playlist",
    Plus = "plus",
    PlusCircle = "plus-circle",
    Queue = "queue",
    Robot = "robot",
    ShieldCheck = "shield-check",
    Shuffle = "shuffle",
    SidebarSimple = "sidebar-simple",
    SignOut = "sign-out",
    SkipBack = "skip-back",
    SkipForward = "skip-forward",
    SoundcloudLogo = "soundcloud-logo",
    SpeakerHifi = "speaker-hifi",
    SpeakerHigh = "speaker-high",
    SpeakerLow = "speaker-low",
    SpeakerNone = "speaker-none",
    SpeakerX = "speaker-x",
    SpinnerGap = "spinner-gap",
    SpotifyLogo = "spotify-logo",
    SquaresFour = "squares-four",
    Stop = "stop",
    Television = "television",
    Trash = "trash",
    UploadSimple = "upload-simple",
    User = "user",
    UserCircle = "user-circle",
    Warning = "warning",
    WarningCircle = "warning-circle",
    Waveform = "waveform",
    X = "x",
    YoutubeLogo = "youtube-logo",
}

/// A Phosphor icon in the colour of the text around it, unless given another.
pub fn icon(icon: Icon, size: f32, weight: Weight) -> Glyph {
    Glyph(svg().path(path(icon, weight)).size(px(size)).flex_none())
}

/// GPUI's own picture element is invisible until it is given a colour. This
/// one takes the text's, as `currentColor` does, hovering included.
pub struct Glyph(Svg);

impl Glyph {
    pub fn with_timed_transformation(self, motion: TimedTransformation) -> Self {
        Self(self.0.with_timed_transformation(motion))
    }
}

impl Styled for Glyph {
    fn style(&mut self) -> &mut StyleRefinement {
        self.0.style()
    }
}

impl Element for Glyph {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.0.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Hitbox> {
        self.0.prepaint(id, inspector, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut (),
        hitbox: &mut Option<Hitbox>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.0.style().text.color.is_none() {
            self.0.style().text.color = Some(window.text_style().color);
        }
        self.0
            .paint(id, inspector, bounds, layout, hitbox, window, cx);
    }
}

fn path(icon: Icon, weight: Weight) -> String {
    let weight = match weight {
        Weight::Regular => "regular",
        Weight::Bold => "bold",
        Weight::Fill => "fill",
        Weight::Duotone => "duotone",
    };
    format!("icons/{weight}/{}.svg", icon.file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_there_in_every_weight() {
        for &icon in Icon::ALL {
            for weight in [Weight::Regular, Weight::Bold, Weight::Fill, Weight::Duotone] {
                let path = path(icon, weight);
                assert!(Files::get(&path).is_some(), "{path} is missing");
            }
        }
    }
}
