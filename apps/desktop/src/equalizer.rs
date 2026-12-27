//! A ten-band graphic equaliser on Orion's own player: YouTube, SoundCloud and
//! Jellyfin go through it. Spotify cannot, because its SDK decodes under
//! Widevine and hands no samples out.

use crate::settings::{self, Equalizer};
use std::f32::consts::PI;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// ISO octave centres. The ends are shelves, so 31 Hz and 16 kHz keep working.
pub const BANDS: [f32; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
pub const MAX_GAIN_DB: f32 = 12.0;
pub const MAX_PREAMP_DB: f32 = 12.0;
/// One octave apart: this is the Q at which neighbouring bands sum flat.
const BAND_Q: f32 = 1.41;
/// Slewed rather than stepped, so dragging a slider does not click.
const RAMP_SECONDS: f32 = 0.04;
pub const CUSTOM_PRESET: &str = "custom";

pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub preamp: f32,
    pub bands: [f32; 10],
}

const fn preset(id: &'static str, label: &'static str, preamp: f32, bands: [f32; 10]) -> Preset {
    Preset {
        id,
        label,
        preamp,
        bands,
    }
}

/// Preamps are negative wherever bands are boosted: without the headroom a
/// bass-heavy track clips, which is far more audible than the few dB.
pub const PRESETS: [Preset; 10] = [
    preset("flat", "Flat", 0., [0.; 10]),
    preset(
        "bass",
        "Bass boost",
        -3.,
        [6., 5., 4., 2., 0., 0., 0., 0., 0., 0.],
    ),
    preset(
        "basscut",
        "Less bass",
        0.,
        [-6., -5., -4., -2., 0., 0., 0., 0., 0., 0.],
    ),
    preset(
        "treble",
        "Treble boost",
        -3.,
        [0., 0., 0., 0., 0., 1., 2., 4., 5., 6.],
    ),
    preset(
        "loudness",
        "Loudness",
        -4.,
        [6., 5., 2., 0., -2., -1., 1., 3., 5., 6.],
    ),
    preset(
        "vocal",
        "Vocal",
        -1.,
        [-2., -2., -1., 1., 3., 4., 3., 1., 0., -1.],
    ),
    preset(
        "rock",
        "Rock",
        -3.,
        [5., 4., 2., -1., -2., 0., 2., 4., 5., 5.],
    ),
    preset(
        "electronic",
        "Electronic",
        -3.,
        [5., 4., 1., 0., -2., 2., 1., 1., 4., 5.],
    ),
    preset(
        "acoustic",
        "Acoustic",
        -2.,
        [4., 4., 2., 1., 2., 2., 3., 3., 2., 1.],
    ),
    preset(
        "podcast",
        "Speech",
        -1.,
        [-4., -3., 0., 2., 4., 4., 3., 1., -1., -2.],
    ),
];

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub enabled: bool,
    pub preset: String,
    pub preamp: f32,
    pub bands: [f32; 10],
}

impl Default for State {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: "flat".into(),
            preamp: 0.0,
            bands: [0.0; 10],
        }
    }
}

fn limit(value: f32, limit: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-limit, limit)
    } else {
        0.0
    }
}

impl State {
    /// Anything read back from disk, made safe for the filters.
    fn from_saved(saved: &Equalizer) -> Self {
        Self {
            enabled: saved.enabled,
            preset: saved.preset.clone(),
            preamp: limit(saved.preamp, MAX_PREAMP_DB),
            bands: std::array::from_fn(|band| {
                limit(saved.bands.get(band).copied().unwrap_or(0.0), MAX_GAIN_DB)
            }),
        }
    }
}

store!(pub EQUALIZER: State = settings::read()
    .equalizer
    .as_ref()
    .map(State::from_saved)
    .unwrap_or_default());

fn change(edit: impl FnOnce(&mut State)) {
    static LATEST: AtomicU64 = AtomicU64::new(0);
    EQUALIZER.update(edit);
    let turn = LATEST.fetch_add(1, Ordering::SeqCst) + 1;
    // Dragging a slider fires continuously; it is saved once it settles.
    crate::host::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        if LATEST.load(Ordering::SeqCst) == turn {
            let state = EQUALIZER.get();
            settings::write(|settings| {
                settings.equalizer = Some(Equalizer {
                    enabled: state.enabled,
                    preset: state.preset,
                    preamp: state.preamp,
                    bands: state.bands.to_vec(),
                });
            });
        }
    });
}

pub fn set_enabled(enabled: bool) {
    change(|state| state.enabled = enabled);
}

pub fn set_preset(id: &str) {
    if let Some(preset) = PRESETS.iter().find(|preset| preset.id == id) {
        change(|state| {
            state.preset = preset.id.into();
            state.preamp = preset.preamp;
            state.bands = preset.bands;
        });
    }
}

pub fn set_band(band: usize, gain_db: f32) {
    change(|state| {
        state.bands[band] = limit(gain_db, MAX_GAIN_DB);
        // Once a band is dragged it is no longer the preset it came from.
        state.preset = CUSTOM_PRESET.into();
    });
}

pub fn set_preamp(db: f32) {
    change(|state| state.preamp = limit(db, MAX_PREAMP_DB));
}

pub fn reset() {
    change(|state| {
        *state = State {
            enabled: state.enabled,
            ..Default::default()
        }
    });
}

/// Second-order filter with the coefficients Web Audio's biquads use.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    memory: [[f32; 2]; 2],
}

impl Biquad {
    fn tune(&mut self, band: usize, gain_db: f32, rate: f32) {
        // A device slower than 32 kHz has no 16 kHz to filter.
        let w = 2.0 * PI * BANDS[band].min(rate * 0.49) / rate;
        let (sin, cos) = w.sin_cos();
        let a = 10f32.powf(gain_db / 40.0);
        let (b, d) = if band == 0 || band == BANDS.len() - 1 {
            // The high shelf is the low one mirrored.
            let m = if band == 0 { 1.0 } else { -1.0 };
            let slope = 2.0 * a.sqrt() * (sin / 2.0 * std::f32::consts::SQRT_2);
            (
                [
                    a * ((a + 1.0) - m * (a - 1.0) * cos + slope),
                    m * 2.0 * a * ((a - 1.0) - m * (a + 1.0) * cos),
                    a * ((a + 1.0) - m * (a - 1.0) * cos - slope),
                ],
                [
                    (a + 1.0) + m * (a - 1.0) * cos + slope,
                    m * -2.0 * ((a - 1.0) + m * (a + 1.0) * cos),
                    (a + 1.0) + m * (a - 1.0) * cos - slope,
                ],
            )
        } else {
            let alpha = sin / (2.0 * BAND_Q);
            (
                [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
                [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
            )
        };
        self.b = b.map(|value| value / d[0]);
        self.a = [d[1] / d[0], d[2] / d[0]];
    }

    fn run(&mut self, channel: usize, input: f32) -> f32 {
        let memory = &mut self.memory[channel];
        let output = self.b[0] * input + memory[0];
        memory[0] = self.b[1] * input - self.a[0] * output + memory[1];
        memory[1] = self.b[2] * input - self.a[1] * output;
        output
    }
}

/// The filter chain as the audio callback runs it, on stereo frames.
pub struct Chain {
    rate: f32,
    filters: [Biquad; 10],
    gains: [f32; 10],
    preamp: f32,
    target: ([f32; 10], f32),
}

impl Chain {
    pub fn new(rate: u32) -> Self {
        let mut chain = Self {
            rate: rate as f32,
            filters: Default::default(),
            gains: [0.0; 10],
            preamp: 1.0,
            target: ([0.0; 10], 1.0),
        };
        for band in 0..BANDS.len() {
            chain.filters[band].tune(band, 0.0, chain.rate);
        }
        chain
    }

    pub fn aim(&mut self, state: &State) {
        self.target = if state.enabled {
            (state.bands, 10f32.powf(state.preamp / 20.0))
        } else {
            ([0.0; 10], 1.0)
        };
    }

    /// Filters interleaved stereo in place.
    pub fn run(&mut self, frames: &mut [f32]) {
        for block in frames.chunks_mut(128) {
            let step = 1.0 - (-(block.len() as f32 / 2.0) / (RAMP_SECONDS * self.rate)).exp();
            for band in 0..BANDS.len() {
                let missing = self.target.0[band] - self.gains[band];
                if missing != 0.0 {
                    let near = missing.abs() < 0.001;
                    self.gains[band] += if near { missing } else { missing * step };
                    self.filters[band].tune(band, self.gains[band], self.rate);
                }
            }
            self.preamp += (self.target.1 - self.preamp) * step;
            for frame in block.chunks_exact_mut(2) {
                for (channel, sample) in frame.iter_mut().enumerate() {
                    for (filter, gain) in self.filters.iter_mut().zip(&self.gains) {
                        if *gain != 0.0 {
                            *sample = filter.run(channel, *sample);
                        }
                    }
                    *sample *= self.preamp;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gain in dB the chain gives a sine, once settled.
    fn response(state: &State, frequency: f32) -> f32 {
        let rate = 48000;
        let mut chain = Chain::new(rate);
        chain.aim(state);
        let mut frames: Vec<f32> = (0..rate * 2)
            .flat_map(|n| [(2.0 * PI * frequency * n as f32 / rate as f32).sin() * 0.1; 2])
            .collect();
        chain.run(&mut frames);
        let peak = frames[rate as usize * 3..]
            .iter()
            .fold(0f32, |peak, s| peak.max(s.abs()));
        20.0 * (peak / 0.1).log10()
    }

    fn only(band: usize, gain: f32) -> State {
        let mut state = State {
            enabled: true,
            ..Default::default()
        };
        state.bands[band] = gain;
        state
    }

    #[test]
    fn a_band_lifts_its_own_frequency_and_leaves_the_far_ones() {
        assert!((response(&only(5, 6.0), 1000.0) - 6.0).abs() < 0.2);
        assert!(response(&only(5, 6.0), 60.0).abs() < 0.2);
    }

    #[test]
    fn the_ends_are_shelves() {
        assert!((response(&only(0, 6.0), 8.0) - 6.0).abs() < 0.6);
        assert!((response(&only(9, 6.0), 21000.0) - 6.0).abs() < 1.0);
        assert!(response(&only(9, 6.0), 500.0).abs() < 0.2);
    }

    #[test]
    fn switched_off_it_changes_nothing() {
        let state = State {
            enabled: false,
            ..only(5, 12.0)
        };
        assert!(response(&state, 1000.0).abs() < 0.05);
    }
}
