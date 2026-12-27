//! The glow along the edges that moves with the music. Nothing here hears the
//! song: Spotify's audio is out of reach, so the motion follows its analysis
//! where Spotify still hands one out, and a rhythm made up from the title if not.

use crate::now::now;
use crate::settings::SETTINGS;
use crate::spotify::client;
use crate::ui::paint::{self, to_render_image};
use crate::ui::theme::{css, theme};
use crate::ui::widgets::fetch;
use gpui::prelude::*;
use gpui::{Context, RenderImage, Rgba, Window, canvas};
use image::RgbaImage;
use serde_json::Value;
use std::cell::RefCell;
use std::f64::consts::PI;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

const SAMPLES: usize = 48;
/// Smooth enough to be computed at half the size.
const SCALE: f64 = 0.5;

fn clamp(value: f64) -> f64 {
    value.clamp(0., 1.)
}

fn lerp(from: f64, to: f64, share: f64) -> f64 {
    from + (to - from) * clamp(share)
}

fn hash(text: &str) -> u32 {
    text.encode_utf16().fold(2_166_136_261, |hash: u32, unit| {
        (hash ^ u32::from(unit)).wrapping_mul(16_777_619)
    })
}

fn unit(seed: f64, salt: f64) -> f64 {
    let x = (seed * 12.9898 + salt * 78.233).sin() * 43758.5453;
    x - x.floor()
}

fn noise(seed: f64, x: f64) -> f64 {
    let (i, f) = (x.floor(), x - x.floor());
    lerp(unit(seed, i), unit(seed, i + 1.), f * f * (3. - 2. * f))
}

// The song ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
struct Section {
    start: f64,
    end: f64,
    intensity: f64,
    bass: f64,
    texture: f64,
    tempo: f64,
    density: f64,
}

#[derive(Clone, Copy, Debug)]
struct Beat {
    time: f64,
    duration: f64,
    strength: f64,
}

#[derive(Clone, Debug)]
struct Profile {
    tempo: f64,
    energy: f64,
    dance: f64,
    acoustic: f64,
    bass: f64,
    range: f64,
    softness: f64,
    duration: f64,
    seed: f64,
    beats: Vec<Beat>,
    sections: Vec<Section>,
}

fn pattern(song: &Profile) -> Vec<Section> {
    let Profile {
        energy,
        dance,
        acoustic,
        seed,
        ..
    } = *song;
    let hook_lift = 0.34 + energy * 0.42 + dance * 0.2;
    let intro = 0.1 + unit(seed, 1.) * 0.1;
    let build = intro + 0.12 + unit(seed, 2.) * 0.1;
    let hook = build + 0.16 + unit(seed, 3.) * 0.11;
    let pause = hook + 0.12 + unit(seed, 4.) * 0.12;
    let last = pause + 0.12 + unit(seed, 5.) * 0.12;
    [
        (0., intro, 0.25, 0.22, 0.26),
        (intro, build, 0.48, 0.45, 0.5),
        (build, hook, hook_lift, 0.92, 0.9),
        (hook, pause, 0.33, 0.22, 0.36),
        (pause, last, hook_lift * 0.86, 0.72, 0.76),
        (last, 1., hook_lift * 1.08, 1., 0.92),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (start, end, lift, bass, texture))| Section {
        start: start * song.duration,
        end: end * song.duration,
        intensity: (lift + energy * 0.28 - acoustic * 0.2).clamp(0.12, 1.),
        bass: (bass * song.bass * (1. - acoustic * 0.25)).clamp(0.06, 1.),
        texture: (texture * (0.35 + energy * 0.45 + dance * 0.25)).clamp(0.08, 1.),
        tempo: song.tempo * (0.96 + unit(seed, index as f64 + 10.) * 0.08),
        density: (0.18 + dance * 0.5 + energy * 0.32 - acoustic * 0.12).clamp(0.08, 1.),
    })
    .collect()
}

impl Profile {
    fn made_up(key: &str, title: &str, artists: &str, duration_ms: u64) -> Self {
        let seed = f64::from(hash(&format!("{key}:{title}:{artists}")));
        let duration = if duration_ms > 0 {
            duration_ms as f64 / 1000.
        } else {
            210.
        };
        let energy = clamp(0.44 + unit(seed, 21.) * 0.28);
        let dance = clamp(0.38 + unit(seed, 22.) * 0.34);
        let acoustic = clamp(0.2 + unit(seed, 23.) * 0.28);
        let mut song = Self {
            tempo: (84. + unit(seed, 20.) * 58.).clamp(72., 150.),
            energy,
            dance,
            acoustic,
            bass: clamp(0.28 + energy * 0.4 + dance * 0.22 - acoustic * 0.16),
            range: clamp(0.42 + unit(seed, 24.) * 0.32),
            softness: clamp(acoustic * 0.82 + (1. - energy) * 0.28 - dance * 0.16),
            duration: duration.max(60.),
            seed,
            beats: Vec::new(),
            sections: Vec::new(),
        };
        song.sections = pattern(&song);
        song
    }

    /// The same song with what Spotify knows about it. Either answer may be null.
    fn informed(mut self, features: &Value, analysis: &Value) -> Self {
        if features.is_null() && analysis.is_null() {
            return self;
        }
        let track = &analysis["track"];
        self.duration = self.duration.max(track["duration"].as_f64().unwrap_or(0.));
        let tempo = track["tempo"].as_f64().or(features["tempo"].as_f64());
        self.tempo = tempo.unwrap_or(self.tempo).clamp(55., 190.);
        let known = |name: &str, otherwise| clamp(features[name].as_f64().unwrap_or(otherwise));
        let energy = known("energy", self.energy);
        let dance = known("danceability", self.dance);
        let acoustic = known("acousticness", self.acoustic);
        let empty = Vec::new();
        let parts = analysis["sections"].as_array().unwrap_or(&empty);
        let number = |value: &Value, name: &str| value[name].as_f64().unwrap_or(0.);
        let loudness = parts.iter().map(|part| number(part, "loudness"));
        let quietest = loudness.clone().reduce(f64::min).unwrap_or(-24.);
        let span = (loudness.reduce(f64::max).unwrap_or(-6.) - quietest).max(1.);
        (self.energy, self.dance, self.acoustic) = (energy, dance, acoustic);
        self.range = (span / 18. + (1. - acoustic) * 0.18).clamp(0.14, 1.);
        self.bass = (energy * 0.5 + dance * 0.34 + (1. - acoustic) * 0.24 + self.range * 0.12)
            .clamp(0.04, 1.);
        self.softness = clamp(acoustic * 0.85 + (1. - energy) * 0.3 - dance * 0.14);
        self.sections = if parts.is_empty() {
            pattern(&self)
        } else {
            let part = |part: &Value| {
                let lift = clamp((number(part, "loudness") - quietest) / span);
                let sure = clamp(number(part, "tempo_confidence"));
                let start = number(part, "start");
                let tempo = Some(number(part, "tempo")).filter(|tempo| *tempo > 0.);
                Section {
                    start,
                    end: (start + number(part, "duration")).min(self.duration),
                    intensity: (0.12 + lift * 0.48 + energy * 0.32 + dance * 0.12 + sure * 0.1
                        - acoustic * 0.2)
                        .clamp(0.06, 1.),
                    bass: clamp(self.bass * (0.42 + lift * 0.78) * (0.86 + sure * 0.18)),
                    texture: (0.12 + lift * 0.32 + self.range * 0.26 + (1. - acoustic) * 0.22)
                        .clamp(0.08, 1.),
                    tempo: tempo.unwrap_or(self.tempo).clamp(55., 190.),
                    density: (0.12 + dance * 0.48 + sure * 0.24 + lift * 0.18).clamp(0.08, 1.),
                }
            };
            parts.iter().map(part).collect()
        };
        self.beats = analysis["beats"]
            .as_array()
            .unwrap_or(&empty)
            .iter()
            .filter(|beat| number(beat, "confidence") > 0.04)
            .take(1400)
            .map(|beat| Beat {
                time: number(beat, "start"),
                duration: number(beat, "duration").max(0.18),
                strength: clamp(0.3 + number(beat, "confidence") * 0.7),
            })
            .collect();
        self
    }

    fn section(&self, index: Option<usize>) -> Section {
        index
            .and_then(|index| self.sections.get(index))
            .copied()
            .unwrap_or(Section {
                start: 0.,
                end: self.duration.max(1.),
                intensity: self.energy,
                bass: self.bass,
                texture: self.range,
                tempo: self.tempo,
                density: self.dance,
            })
    }
}

/// Where the song is, with one made-up event per phrase of eight bars.
#[derive(Default)]
struct Moment {
    section: Section,
    lift: f64,
    bass: f64,
    texture: f64,
    shimmer: f64,
    /// How far into a drum fill, if in one.
    fill: Option<f64>,
    bar: f64,
    end_fade: f64,
}

fn moment(song: &Profile, seconds: f64) -> Moment {
    let duration = song.duration.max(1.);
    let at = seconds.clamp(0., duration - 0.001);
    let index = song
        .sections
        .iter()
        .position(|part| at >= part.start && at < part.end);
    let current = song.section(index);
    let previous = match index {
        Some(index) if index > 0 => song.section(Some(index - 1)),
        _ => current,
    };
    let fade = clamp((at - current.start) / 1.6);
    let mix = |a, b| lerp(a, b, fade);
    // Songs wind down at the end.
    let end = clamp((duration - at) / 14.);
    let end_fade = end * end * (3. - 2. * end);
    // Slow drift keeps the intensity off plateaus between sections.
    let macro_drift = noise(song.seed, at * 0.07) - 0.5;
    let wobble = noise(song.seed + 11., at * 0.31) - 0.5;
    let tempo = mix(previous.tempo, current.tempo);
    let section = Section {
        start: current.start,
        end: current.end,
        intensity: (mix(previous.intensity, current.intensity)
            * (1. + macro_drift * 0.34 + wobble * 0.18)
            * lerp(0.12, 1., end_fade))
        .clamp(0.02, 1.),
        bass: (mix(previous.bass, current.bass)
            * (1. + macro_drift * 0.4)
            * lerp(0.1, 1., end_fade))
        .clamp(0.02, 1.),
        texture: (mix(previous.texture, current.texture)
            * (1. + wobble * 0.5)
            * lerp(0.15, 1., end_fade))
        .clamp(0.02, 1.),
        tempo,
        density: (mix(previous.density, current.density) + macro_drift * 0.15).clamp(0.05, 1.),
    };
    let bar = 60. / tempo.max(55.) * 4.;
    let phrase = (at / (bar * 8.)).floor();
    let inside = at / (bar * 8.) - phrase;
    let weight =
        (0.5 + song.energy * 0.4 + song.dance * 0.25 - song.softness * 0.3).clamp(0.2, 1.1);
    let mut moment = Moment {
        section,
        bar: (at / bar).floor(),
        end_fade,
        ..Default::default()
    };
    match unit(song.seed, 900. + phrase) {
        // The groove carries it.
        ..0.22 => {}
        // The last bar swells into the next phrase.
        ..0.42 => {
            if inside > 0.875 {
                let ramp = (inside - 0.875) / 0.125;
                moment.fill = Some(ramp);
                moment.lift = ramp * 0.3 * weight;
                moment.texture = ramp * 0.55 * weight;
                moment.shimmer = ramp * 0.5;
            }
        }
        // It opens with an impact that bleeds off.
        ..0.6 => {
            let impact = (-inside * 9.).exp() * weight;
            moment.bass = impact * 0.9;
            moment.lift = impact * 0.35;
        }
        // The first half sits back.
        ..0.76 => {
            let depth = (clamp(inside / 0.6) * PI).sin() * 0.3;
            moment.lift = -depth * (0.5 + song.softness * 0.5);
            moment.texture = -depth * 0.4;
        }
        // The texture breathes.
        ..0.9 => {
            let breath = (inside * PI * 3.).sin();
            moment.texture = breath * 0.3 * weight;
            moment.shimmer = clamp(breath) * 0.6 * weight;
        }
        // It climbs all the way.
        _ => {
            moment.lift = inside * 0.28 * weight;
            moment.bass = inside * 0.2 * weight;
            moment.fill = (inside > 0.9).then(|| (inside - 0.9) / 0.1);
        }
    }
    if end_fade < 0.6 {
        moment.lift = moment.lift.min(0.) * end_fade;
        moment.bass *= end_fade;
        moment.texture = moment.texture.min(0.) * end_fade;
        moment.shimmer *= end_fade;
        moment.fill = None;
    }
    moment.shimmer = clamp(moment.shimmer);
    moment
}

/// How hard the beat hits right now, and how far it is through.
fn pulse(song: &Profile, seconds: f64, moment: &Moment) -> (f64, f64) {
    let section = &moment.section;
    let length = 60. / section.tempo.max(55.);
    let at = seconds.clamp(0., song.duration.max(1.) - 0.001);
    let taper = 0.12 + 0.88 * moment.end_fade;
    if !song.beats.is_empty() {
        let index = song
            .beats
            .partition_point(|beat| beat.time <= at)
            .checked_sub(1);
        let beat = index.map(|index| song.beats[index]);
        let (age, length) = beat.map_or((length, length), |beat| (at - beat.time, beat.duration));
        let accent = 0.75 + unit(song.seed, 300. + index.unwrap_or(0) as f64 % 16.) * 0.5;
        let kick = match beat {
            Some(beat) if age < length * 1.35 => {
                (-age * lerp(5.5, 15., song.bass)).exp() * beat.strength * accent
            }
            _ => 0.,
        };
        let off_age = age - length * 0.5;
        let off = if (0. ..length * 0.65).contains(&off_age) {
            (-off_age * 10.).exp() * song.dance * 0.42
        } else {
            0.
        };
        return (clamp((kick + off) * taper), clamp(age / length.max(0.12)));
    }
    let index = (at / length).floor();
    let in_bar = index % 4.;
    let phase = (at / length).fract();
    // Downbeat and backbeat lead; a cycle of 16 accents keeps the hits uneven.
    let mut strength = if in_bar == 0. {
        1.
    } else if in_bar == 2. {
        0.82
    } else {
        0.6
    };
    strength *= 0.72 + unit(song.seed, 300. + index % 16.) * 0.48;
    if in_bar != 0. && unit(song.seed, 500. + index % 32.) < 0.1 {
        strength *= 0.3;
    }
    let decay = lerp(6., 14., song.bass);
    let mut kick = (-phase * decay).exp() * strength;
    let off = song.dance * (0.15 + unit(song.seed, 700. + (index / 4.).floor() % 8.) * 0.3);
    kick += (-((phase + 0.5) % 1.) * 10.).exp() * off;
    if let Some(ramp) = moment.fill {
        let half = (at / (length / 2.)).fract();
        kick = kick.max((-half * decay * 1.4).exp() * (0.45 + ramp * 0.65));
    }
    (clamp(kick * (0.4 + section.bass * 0.7) * taper), phase)
}

// The picture ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Edge {
    Top,
    Right,
    Bottom,
    Left,
}

impl Edge {
    fn phase(self) -> f64 {
        match self {
            Edge::Top => 0.,
            Edge::Right => 1.7,
            Edge::Bottom => 3.3,
            Edge::Left => 5.1,
        }
    }
}

#[derive(Default)]
struct Levels {
    level: f64,
    bass: f64,
    texture: f64,
}

struct Frame<'a> {
    song: &'a Profile,
    moment: Moment,
    beat_phase: f64,
    levels: &'a Levels,
    seconds: f64,
    /// Runs on whatever the song does.
    time: f64,
}

impl Frame<'_> {
    fn wave(&self, p: f64, edge: Edge) -> f64 {
        let Frame {
            song,
            moment,
            levels,
            time: t,
            ..
        } = self;
        let section = &moment.section;
        let phase = edge.phase() + (song.seed % 1000.) * 0.002;
        let speed = (section.tempo / 129.).clamp(0.65, 1.45);
        let movement = 0.82 + section.density * 0.38;
        let turn = p * PI * 2.;
        // The weights drift with the song so that the shape keeps changing.
        let w1 = 0.36 + noise(song.seed + 41., self.seconds * 0.18 + edge.phase()) * 0.28;
        let w2 = 0.18 + noise(song.seed + 42., self.seconds * 0.13 + edge.phase()) * 0.24;
        let w3 = 0.1 + levels.texture * 0.18;
        let w4 = moment.shimmer * 0.24;
        let mut sum = (turn * (3. + levels.texture * 0.8) + t * 2.6 * speed * movement + phase)
            .sin()
            * w1
            + (turn * (7. + section.texture * 1.6) - t * 3.7 * speed * movement + phase * 1.3)
                .sin()
                * w2
            + (turn * (13. + song.range * 2.2) + t * 5. * speed * (0.8 + levels.texture * 0.55))
                .sin()
                * w3;
        if w4 > 0.004 {
            sum += (turn * 21. - t * 7.5 * speed + phase * 1.7).sin() * w4;
        }
        sum /= w1 + w2 + w3 + w4;
        // The bass travels along the edge and may turn around with each bar.
        let way = if unit(song.seed, 800. + moment.bar % 16.) < 0.5 {
            1.
        } else {
            -1.
        };
        let lobe =
            (turn * (1.8 + song.dance * 2.4) - way * self.beat_phase * PI * 2. + phase * 0.9).sin();
        let lobe = clamp((lobe + 1.) / 2.).powi(3) * levels.bass * song.bass;
        clamp((sum + 1.) / 2. + lobe * 0.45)
    }

    /// How opaque the glow is, for every pixel of a picture of `width` by `height`.
    fn field(&self, width: usize, height: usize, gain: f64) -> Vec<f32> {
        let Levels {
            level,
            bass,
            texture,
        } = *self.levels;
        let (w, h) = (width as f64 / SCALE, height as f64 / SCALE);
        let least = w.min(h);
        let punch = 0.55 + bass * 2.45 + texture * 0.28;
        let reach =
            (level * (0.72 + self.moment.section.intensity * 0.5) + bass * 0.72).clamp(0.05, 1.55);
        let depth = (least * 0.52).min(least * 0.34 * reach * punch * gain);
        let push = 0.75 + 0.25 * gain;
        let alpha = (0.72 * push)
            .min(0.78)
            .min(0.55 * level * (0.7 + 0.75 * bass) * push);
        let mut field = vec![0f32; width * height];
        // Fades out over the depth, with most of it gone before the middle.
        let fade = |at: f64, middle: f64, share: f64| {
            if at >= 1. {
                0.
            } else if at < middle {
                lerp(1., share, at / middle)
            } else {
                lerp(share, 0., (at - middle) / (1. - middle))
            }
        };
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            let depths: Vec<f64> = (0..=SAMPLES)
                .map(|i| {
                    let p = i as f64 / SAMPLES as f64;
                    // Lower toward the corners, where two edges meet.
                    let s = clamp(p.min(1. - p) / 0.22);
                    let ease = 0.25 + 0.75 * s * s * (3. - 2. * s);
                    (0.12 + 0.88 * self.wave(p, edge)) * depth * ease
                })
                .collect();
            let across = matches!(edge, Edge::Top | Edge::Bottom);
            let (long, short) = if across {
                (width, height)
            } else {
                (height, width)
            };
            for along in 0..long {
                let at = (along as f64 + 0.5) / long as f64 * SAMPLES as f64;
                let from = (at as usize).min(SAMPLES - 1);
                let deep = lerp(depths[from], depths[from + 1], at - from as f64);
                for inward in 0..short {
                    let distance = (inward as f64 + 0.5) / SCALE;
                    let cover = clamp((deep - distance) * SCALE + 0.5);
                    if cover <= 0. {
                        break;
                    }
                    let (x, y) = match edge {
                        Edge::Top => (along, inward),
                        Edge::Bottom => (along, height - 1 - inward),
                        Edge::Left => (inward, along),
                        Edge::Right => (width - 1 - inward, along),
                    };
                    field[y * width + x] +=
                        (alpha * cover * fade(distance / depth, 0.45, 0.34)) as f32;
                }
            }
        }
        // A bloom in each corner joins the edges to one ring.
        for (right, bottom, one, two) in [
            (false, false, (Edge::Top, 0.), (Edge::Left, 0.)),
            (true, false, (Edge::Top, 1.), (Edge::Right, 0.)),
            (true, true, (Edge::Bottom, 1.), (Edge::Right, 1.)),
            (false, true, (Edge::Bottom, 0.), (Edge::Left, 1.)),
        ] {
            let wave = (self.wave(one.1, one.0) + self.wave(two.1, two.0)) / 2.;
            let radius = ((0.45 + 0.65 * wave) * depth * 1.2).max(10.);
            let cells = (radius * SCALE).ceil() as usize;
            for dy in 0..cells.min(height) {
                for dx in 0..cells.min(width) {
                    let away = (dx as f64 + 0.5).hypot(dy as f64 + 0.5) / SCALE / radius;
                    let x = if right { width - 1 - dx } else { dx };
                    let y = if bottom { height - 1 - dy } else { dy };
                    field[y * width + x] += (alpha * 0.85 * fade(away, 0.5, 0.32 / 0.85)) as f32;
                }
            }
        }
        // The light it throws on what is around it.
        let mut halo = field.clone();
        let sigma = (18. + 34. * bass) * level / 2. * SCALE;
        blur(&mut halo, width, height, sigma);
        for (value, halo) in field.iter_mut().zip(halo) {
            *value = (*value + halo * 0.7 * level as f32).min(1.);
        }
        field
    }
}

/// Three passes of a running mean come close to a Gaussian. Outside is empty.
fn blur(field: &mut [f32], width: usize, height: usize, sigma: f64) {
    let reach = (sigma * 1.0).round() as usize;
    if reach == 0 {
        return;
    }
    let span = (2 * reach + 1) as f32;
    let mut line = Vec::new();
    let mut pass = |start: usize, step: usize, count: usize| {
        line.clear();
        line.extend((0..count).map(|i| field[start + i * step]));
        let mut sum: f32 = line.iter().take(reach).sum();
        for i in 0..count {
            sum += line.get(i + reach).copied().unwrap_or(0.);
            field[start + i * step] = sum / span;
            if i >= reach {
                sum -= line[i - reach];
            }
        }
    };
    for _ in 0..3 {
        (0..height).for_each(|y| pass(y * width, 1, width));
        (0..width).for_each(|x| pass(x, width, height));
    }
}

// The view ----------------------------------------------------------------------------------

struct Motion {
    song: Profile,
    levels: Levels,
    last: Instant,
    began: Instant,
    shown: Option<Arc<RenderImage>>,
}

pub struct Visualizer {
    /// Of the corners of the box it fills.
    pub radius: f32,
    track: Option<String>,
    motion: Rc<RefCell<Motion>>,
}

impl Visualizer {
    pub fn new(radius: f32) -> Self {
        let motion = Motion {
            song: Profile::made_up("idle", "", "", 180_000),
            levels: Levels::default(),
            last: Instant::now(),
            began: Instant::now(),
            shown: None,
        };
        Self {
            radius,
            track: None,
            motion: Rc::new(RefCell::new(motion)),
        }
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(track) = now().track else { return };
        if self.track.as_ref() == Some(&track.id) {
            return;
        }
        self.track = Some(track.id.clone());
        let key = format!("{}:{}", track.provider.id(), track.id);
        let song = Profile::made_up(&key, &track.name, &track.artist_line(), track.duration_ms);
        self.motion.borrow_mut().song = song.clone();
        if track.provider.is_self_played() {
            return;
        }
        let id = track.id.clone();
        fetch(
            cx,
            async move { client::audio_character(&id).await },
            move |this, known, _| {
                if this.track.as_ref() == Some(&track.id) {
                    this.motion.borrow_mut().song = song.informed(&known.0, &known.1);
                }
            },
        );
    }
}

/// `t` in seconds, for the colour that wanders.
fn tint(mode: &str, t: f64) -> Rgba {
    match mode {
        "random" => gpui::hsla((t * 14. % 360. / 360.) as f32, 0.85, 0.62, 1.).into(),
        "theme" => theme().settings_accent.into(),
        fixed => css(fixed).unwrap_or(gpui::rgb(0x74c7ec)),
    }
}

impl Motion {
    fn step(&mut self, width: usize, height: usize) -> Option<RgbaImage> {
        let dt = self.last.elapsed().as_secs_f64().min(0.05);
        self.last = Instant::now();
        let time = self.began.elapsed().as_secs_f64();
        let now = now();
        let seconds = now.position_ms as f64 / 1000.;
        let (volume, gain, mode) = {
            let settings = SETTINGS.read();
            (
                f64::from(settings.spotify_volume.unwrap_or(60)) / 100.,
                (f64::from(settings.music_visualizer_intensity) / 100.).clamp(0.2, 2.),
                settings.music_visualizer_color.clone(),
            )
        };
        let song = &self.song;
        let moment = moment(song, seconds);
        let (kick, beat_phase) = pulse(song, seconds, &moment);
        let section = moment.section;
        let playing = if now.playing { 1. } else { 0. };
        let level = playing
            * clamp(
                0.16 + volume * 0.38 + (section.intensity + moment.lift) * 0.62 + kick * 0.18
                    - song.acoustic * 0.06,
            );
        let bass = playing
            * clamp(
                (kick * 1.65 + section.bass * 0.28 + moment.bass)
                    * section.bass
                    * (0.66 + volume * 0.82)
                    * (0.6 + song.bass * 0.9),
            );
        let texture = playing
            * clamp(
                (section.texture * 0.34 + kick * section.density * 0.66 + moment.texture * 0.5)
                    * (0.3 + song.range * 0.82),
            );
        // Quick to rise, so that a beat lands on its frame; slow to fall.
        let levels = &mut self.levels;
        let speed = if level > levels.level { 20. } else { 4.2 };
        levels.level += (level - levels.level) * (dt * speed).min(1.);
        levels.bass = bass.max(levels.bass * (-dt * lerp(5., 9., song.bass)).exp());
        levels.texture = texture.max(levels.texture * (-dt * 7.).exp());
        if levels.level <= 0.006 {
            return None;
        }
        let frame = Frame {
            song,
            moment,
            beat_phase,
            levels,
            seconds,
            time,
        };
        let field = frame.field(width, height, gain);
        let color = tint(&mode, time);
        let [r, g, b] = [color.r, color.g, color.b].map(|part| (part * 255.).round() as u8);
        let pixels = field
            .into_iter()
            .flat_map(|alpha| [r, g, b, (alpha * 255.).round() as u8])
            .collect();
        RgbaImage::from_raw(width as u32, height as u32, pixels)
    }
}

impl Render for Visualizer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow(cx);
        let motion = self.motion.clone();
        if now().playing || motion.borrow().levels.level > 0.006 {
            window.request_animation_frame();
        }
        let radius = self.radius;
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let cells = |length: gpui::Pixels| {
                    (f64::from(f32::from(length)) * SCALE).round().max(1.) as usize
                };
                let mut motion = motion.borrow_mut();
                let image = motion.step(cells(bounds.size.width), cells(bounds.size.height));
                let image = image.map(to_render_image);
                if let Some(image) = &image {
                    paint::paint_cover(image, bounds, radius, window);
                }
                if let Some(old) = std::mem::replace(&mut motion.shown, image) {
                    cx.drop_image(old, Some(window));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn song() -> Profile {
        Profile::made_up("spotify:abc", "Song", "Someone", 200_000)
    }

    #[test]
    fn the_same_song_always_moves_the_same() {
        assert_eq!(song().seed, song().seed);
        assert_eq!(hash("a"), 0xe40c_292c);
        assert_eq!(song().sections.len(), 6);
        assert_eq!(song().sections[5].end, 200.);
    }

    #[test]
    fn the_end_of_a_song_is_calm() {
        let song = song();
        assert!(moment(&song, 199.9).section.intensity < moment(&song, 100.).section.intensity);
        assert!(moment(&song, 1e9).end_fade < 0.01);
    }

    #[test]
    fn spotify_s_analysis_sets_the_beats() {
        let known = song().informed(
            &Value::Null,
            &json!({ "track": { "tempo": 100, "duration": 180 },
                "sections": [{ "start": 0, "duration": 180, "loudness": -8, "tempo": 100,
                    "tempo_confidence": 1 }],
                "beats": [{ "start": 10, "duration": 0.6, "confidence": 1 }] }),
        );
        assert_eq!(
            (known.tempo, known.beats.len(), known.sections.len()),
            (100., 1, 1)
        );
        let hit = |at| pulse(&known, at, &moment(&known, at)).0;
        assert!(hit(10.01) > hit(10.25));
        assert_eq!(hit(30.), 0.);
    }

    #[test]
    fn the_glow_hugs_the_edges() {
        let song = song();
        let levels = Levels {
            level: 0.8,
            bass: 0.4,
            texture: 0.3,
        };
        let frame = Frame {
            moment: moment(&song, 60.),
            song: &song,
            beat_phase: 0.2,
            levels: &levels,
            seconds: 60.,
            time: 3.,
        };
        let field = frame.field(250, 75, 1.);
        assert!(field[125] > field[37 * 250 + 125]);
        assert!(field.iter().all(|alpha| (0. ..=1.).contains(alpha)));
    }
}
