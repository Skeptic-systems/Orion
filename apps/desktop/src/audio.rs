//! Orion's own player, for everything it streams itself: an HTTP stream is
//! decoded on a thread of its own, resampled to what the device wants and
//! handed to the device through a ring buffer, equalised on the way out.

use crate::equalizer::{Chain, EQUALIZER};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use symphonia::core::codecs::audio::AudioDecoder;
use symphonia::core::errors::Error as DecodeError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::units::Time;
use tokio::sync::{mpsc, oneshot};

/// Samples in the ring: ten seconds of stereo at 48 kHz, so a short network
/// stall is not heard.
const RING: usize = 48_000 * 2 * 10;
/// An open output keeps the computer from sleeping, so a paused one is closed.
const CLOSE_AFTER: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum Event {
    Ended,
    /// The stream broke off after it had started playing.
    Failed(String),
}

struct Feed {
    producer: rtrb::Producer<f32>,
    /// Counts loads; a decoder whose number is no longer current stops.
    run: u64,
    seek: Option<u64>,
    /// Samples ever written to the ring.
    written: u64,
}

struct Engine {
    feed: Mutex<Feed>,
    consumer: Mutex<rtrb::Consumer<f32>>,
    /// Samples ever taken from the ring.
    consumed: AtomicU64,
    /// Everything before this sample is stale and skipped.
    start: AtomicU64,
    /// The song's position at `start`.
    start_ms: AtomicU64,
    playing: AtomicBool,
    volume: AtomicU32,
    rate: AtomicU32,
    /// The device failed and has to be opened again.
    broken: AtomicBool,
    events: mpsc::UnboundedSender<Event>,
    receiver: Mutex<Option<mpsc::UnboundedReceiver<Event>>>,
    output: std::sync::mpsc::Sender<()>,
}

static ENGINE: LazyLock<Arc<Engine>> = LazyLock::new(|| {
    let (producer, consumer) = rtrb::RingBuffer::new(RING);
    let (events, receiver) = mpsc::unbounded_channel();
    let (output, wake) = std::sync::mpsc::channel();
    let engine = Arc::new(Engine {
        feed: Mutex::new(Feed {
            producer,
            run: 0,
            seek: None,
            written: 0,
        }),
        consumer: Mutex::new(consumer),
        consumed: AtomicU64::new(0),
        start: AtomicU64::new(0),
        start_ms: AtomicU64::new(0),
        playing: AtomicBool::new(false),
        volume: AtomicU32::new(0.3f32.to_bits()),
        rate: AtomicU32::new(48_000),
        broken: AtomicBool::new(false),
        events,
        receiver: Mutex::new(Some(receiver)),
        output,
    });
    let shared = engine.clone();
    let _ = std::thread::Builder::new()
        .name("audio-output".into())
        .spawn(move || run_output(&shared, &wake));
    engine
});

impl Engine {
    fn feed(&self) -> MutexGuard<'_, Feed> {
        self.feed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Drops what is buffered; the next sample written is at `position_ms`.
    fn restart_at(&self, feed: &Feed, position_ms: u64) {
        self.start.store(feed.written, Ordering::Release);
        self.start_ms.store(position_ms, Ordering::Release);
    }
}

/// The player's events. There is one listener; later calls get nothing.
pub fn events() -> Option<mpsc::UnboundedReceiver<Event>> {
    ENGINE.receiver.lock().ok()?.take()
}

/// Loads a stream and starts it. Resolves once there is sound to play.
pub async fn play(url: String, position_ms: u64) -> Result<(), String> {
    let engine = ENGINE.clone();
    let run = {
        let mut feed = engine.feed();
        feed.run += 1;
        feed.seek = None;
        engine.restart_at(&feed, position_ms);
        feed.run
    };
    engine.playing.store(true, Ordering::Release);
    let _ = engine.output.send(());
    let (started, answer) = oneshot::channel();
    std::thread::Builder::new()
        .name("audio-decoder".into())
        .spawn(move || {
            let mut started = Some(started);
            let result = decode(&engine, run, &url, position_ms, &mut started);
            // A failure nobody waits for any more concerns a song given up on.
            match (result, started) {
                (Err(error), Some(started)) => {
                    let _ = started.send(Err(error));
                }
                (Err(error), None) if engine.feed().run == run => {
                    let _ = engine.events.send(Event::Failed(error));
                }
                _ => {}
            }
        })
        .map_err(|error| error.to_string())?;
    // Dropped without an answer means a newer song took over.
    answer.await.unwrap_or(Ok(()))
}

pub fn stop() {
    let engine = &*ENGINE;
    engine.playing.store(false, Ordering::Release);
    let mut feed = engine.feed();
    feed.run += 1;
    feed.seek = None;
    engine.restart_at(&feed, 0);
}

pub fn pause() {
    ENGINE.playing.store(false, Ordering::Release);
}

pub fn resume() {
    ENGINE.playing.store(true, Ordering::Release);
    let _ = ENGINE.output.send(());
}

pub fn seek(position_ms: u64) {
    let mut feed = ENGINE.feed();
    feed.seek = Some(position_ms);
    ENGINE.restart_at(&feed, position_ms);
}

pub fn is_playing() -> bool {
    ENGINE.playing.load(Ordering::Acquire)
}

pub fn position_ms() -> u64 {
    let engine = &*ENGINE;
    let played = engine
        .consumed
        .load(Ordering::Acquire)
        .saturating_sub(engine.start.load(Ordering::Acquire));
    let rate = u64::from(engine.rate.load(Ordering::Acquire)).max(1);
    engine.start_ms.load(Ordering::Acquire) + played / 2 * 1000 / rate
}

/// `level` is 0 to 1.
pub fn set_volume(level: f32) {
    ENGINE
        .volume
        .store(level.clamp(0.0, 1.0).to_bits(), Ordering::Release);
}

// The device ---------------------------------------------------------------

fn run_output(engine: &Arc<Engine>, wake: &std::sync::mpsc::Receiver<()>) {
    let mut stream: Option<cpal::Stream> = None;
    let mut idle_since = Instant::now();
    loop {
        match wake.recv_timeout(Duration::from_millis(500)) {
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if engine.broken.swap(false, Ordering::AcqRel) {
            stream = None;
        }
        if engine.playing.load(Ordering::Acquire) {
            idle_since = Instant::now();
            if stream.is_none() {
                match open_output(engine) {
                    Ok(opened) => stream = Some(opened),
                    Err(error) => log::warn!("no audio output: {error}"),
                }
            }
        } else if idle_since.elapsed() > CLOSE_AFTER {
            stream = None;
        }
    }
}

fn open_output(engine: &Arc<Engine>) -> Result<cpal::Stream, String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("no output device")?;
    let config = device.default_output_config().map_err(|e| e.to_string())?;
    let format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    let position = position_ms();
    let rate = config.sample_rate;
    if engine.rate.swap(rate, Ordering::AcqRel) != rate {
        // What is buffered was made for another rate.
        seek(position);
    }
    let stream = match format {
        cpal::SampleFormat::F32 => build::<f32>(engine, &device, config),
        cpal::SampleFormat::I16 => build::<i16>(engine, &device, config),
        cpal::SampleFormat::I32 => build::<i32>(engine, &device, config),
        cpal::SampleFormat::U16 => build::<u16>(engine, &device, config),
        other => return Err(format!("unsupported sample format {other}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn build<T: cpal::SizedSample + cpal::FromSample<f32>>(
    engine: &Arc<Engine>,
    device: &cpal::Device,
    config: cpal::StreamConfig,
) -> Result<cpal::Stream, cpal::Error> {
    let channels = config.channels as usize;
    let rate = config.sample_rate;
    let mut chain = Chain::new(rate);
    let mut mixed: Vec<f32> = Vec::with_capacity(16_384);
    let mut level = 0.0f32;
    // Five milliseconds: no click on pause, resume and volume changes.
    let glide = 1.0 - (-1.0 / (0.005 * rate as f32)).exp();
    let (shared, failed) = (engine.clone(), engine.clone());
    device.build_output_stream(
        config,
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            let frames = out.len() / channels.max(1);
            mixed.clear();
            mixed.resize(frames * 2, 0.0);
            let playing = shared.playing.load(Ordering::Acquire);
            // Paused, it plays on until the level has glided down.
            if playing || level > 0.001 {
                take(&shared, &mut mixed);
            }
            if let Ok(state) = EQUALIZER.try_read() {
                chain.aim(&state);
            }
            chain.run(&mut mixed);
            let volume = f32::from_bits(shared.volume.load(Ordering::Acquire));
            let target = if playing { volume } else { 0.0 };
            for (out, frame) in out.chunks_mut(channels.max(1)).zip(mixed.chunks_exact(2)) {
                level += (target - level) * glide;
                let (left, right) = (frame[0] * level, frame[1] * level);
                if let [only] = out {
                    *only = T::from_sample((left + right) * 0.5);
                    continue;
                }
                for (channel, sample) in out.iter_mut().enumerate() {
                    *sample = T::from_sample(match channel {
                        0 => left.clamp(-1.0, 1.0),
                        1 => right.clamp(-1.0, 1.0),
                        _ => 0.0,
                    });
                }
            }
        },
        move |error: cpal::Error| {
            use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
            // The first three are news, not failures: the stream plays on.
            if !matches!(error.kind(), DeviceChanged | RealtimeDenied | Xrun) {
                log::warn!("audio output failed: {error}");
                failed.broken.store(true, Ordering::Release);
                let _ = failed.output.send(());
            }
        },
        None,
    )
}

/// Moves samples from the ring to `into`; what is missing stays silent.
fn take(engine: &Engine, into: &mut [f32]) {
    let Ok(mut consumer) = engine.consumer.try_lock() else {
        return;
    };
    let mut consumed = engine.consumed.load(Ordering::Acquire);
    let stale = engine
        .start
        .load(Ordering::Acquire)
        .saturating_sub(consumed) as usize;
    if stale > 0 {
        let skip = stale.min(consumer.slots());
        if let Ok(chunk) = consumer.read_chunk(skip) {
            chunk.commit_all();
            consumed += skip as u64;
        }
    }
    let count = consumer.slots().min(into.len()) & !1;
    if let Ok(chunk) = consumer.read_chunk(count) {
        let (first, second) = chunk.as_slices();
        into[..first.len()].copy_from_slice(first);
        into[first.len()..count].copy_from_slice(second);
        chunk.commit_all();
        consumed += count as u64;
    }
    engine.consumed.store(consumed, Ordering::Release);
}

// Decoding -----------------------------------------------------------------

struct Source {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    /// Seconds per timestamp unit.
    unit: f64,
    playlist: Option<Arc<Playlist>>,
}

fn open(url: &str) -> Result<Source, String> {
    if is_playlist(url) {
        return Playlist::open(url).and_then(|playlist| playlist.from_part(0));
    }
    let stream = HttpStream::open(url)?;
    let mut hint = Hint::new();
    if let Some(kind) = &stream.content_type {
        hint.mime_type(kind);
    }
    open_media(Box::new(stream), &hint, None)
}

fn open_media(
    stream: Box<dyn MediaSource>,
    hint: &Hint,
    playlist: Option<Arc<Playlist>>,
) -> Result<Source, String> {
    let stream = MediaSourceStream::new(stream, Default::default());
    let format = symphonia::default::get_probe()
        .probe(hint, stream, Default::default(), Default::default())
        .map_err(|error| format!("This audio format cannot be played: {error}"))?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or("The stream has no audio")?;
    let codec = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or("The stream's audio format is unknown")?;
    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(codec, &Default::default())
        .map_err(|error| format!("This audio format cannot be played: {error}"))?;
    let unit = track.time_base.map_or(0.0, |base| {
        f64::from(base.numer.get()) / f64::from(base.denom.get())
    });
    Ok(Source {
        track: track.id,
        unit,
        playlist,
        decoder,
        format,
    })
}

impl Source {
    /// Returns how many seconds before `position_ms` the next packet starts.
    fn seek(&mut self, position_ms: u64) -> Result<f64, String> {
        if let Some(playlist) = &self.playlist {
            let position = position_ms as f64 / 1000.0;
            let (part, start) = playlist.at(position);
            *self = playlist.from_part(part)?;
            return Ok(position - start);
        }
        let to = SeekTo::Time {
            time: Time::from_millis_u64(position_ms),
            track_id: Some(self.track),
        };
        let at = self
            .format
            .seek(SeekMode::Accurate, to)
            .map_err(|error| error.to_string())?;
        self.decoder.reset();
        Ok((at.required_ts.get() - at.actual_ts.get()).max(0) as f64 * self.unit)
    }
}

fn decode(
    engine: &Engine,
    run: u64,
    url: &str,
    position_ms: u64,
    started: &mut Option<oneshot::Sender<Result<(), String>>>,
) -> Result<(), String> {
    let mut source = open(url)?;
    let mut target = (position_ms > 0).then_some(position_ms);
    let mut skip_seconds = 0.0f64;
    let mut resampler: Option<Resampler> = None;
    let (mut raw, mut stereo, mut ready) = (Vec::<f32>::new(), Vec::new(), Vec::new());
    loop {
        if let Some(position) = target.take() {
            skip_seconds = match source.seek(position) {
                Ok(seconds) => seconds,
                // A stream without ranges, a transcode for one, can only be
                // played from the start again up to where it should go on.
                Err(_) => {
                    source = open(url)?;
                    position as f64 / 1000.0
                }
            };
            resampler = None;
        }
        let packet = match source.format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => {
                if let Some(started) = started.take() {
                    let _ = started.send(Ok(()));
                }
                match drain(engine, run) {
                    Drained::Seek(position) => {
                        target = Some(position);
                        continue;
                    }
                    Drained::Replaced => return Ok(()),
                    Drained::Ended => {
                        let _ = engine.events.send(Event::Ended);
                        return Ok(());
                    }
                }
            }
            Err(DecodeError::ResetRequired) => {
                source.decoder.reset();
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };
        if packet.track_id != source.track {
            continue;
        }
        let (rate, channels) = match source.decoder.decode(&packet) {
            Ok(buffer) => {
                buffer.copy_to_vec_interleaved(&mut raw);
                (buffer.spec().rate(), buffer.spec().channels().count())
            }
            Err(DecodeError::DecodeError(_)) => continue,
            Err(error) => return Err(error.to_string()),
        };
        to_stereo(&raw, channels, &mut stereo);
        let skip = ((skip_seconds * f64::from(rate)) as usize).min(stereo.len() / 2);
        skip_seconds = (skip_seconds - skip as f64 / f64::from(rate)).max(0.0);
        if skip * 2 == stereo.len() {
            continue;
        }
        let wanted = engine.rate.load(Ordering::Acquire);
        if resampler
            .as_ref()
            .is_none_or(|r| r.from != rate || r.to != wanted)
        {
            resampler = Some(Resampler::new(rate, wanted));
        }
        ready.clear();
        if let Some(resampler) = &mut resampler {
            resampler.run(&stereo[skip * 2..], &mut ready);
        }
        match push(engine, run, &ready, started) {
            Pushed::All => {}
            Pushed::Seek(position) => target = Some(position),
            Pushed::Replaced => return Ok(()),
        }
    }
}

enum Pushed {
    All,
    Seek(u64),
    Replaced,
}

fn push(
    engine: &Engine,
    run: u64,
    mut samples: &[f32],
    started: &mut Option<oneshot::Sender<Result<(), String>>>,
) -> Pushed {
    while !samples.is_empty() {
        {
            let mut feed = engine.feed();
            if feed.run != run {
                return Pushed::Replaced;
            }
            if let Some(position) = feed.seek.take() {
                return Pushed::Seek(position);
            }
            let count = feed.producer.slots().min(samples.len()) & !1;
            if let Ok(chunk) = feed.producer.write_chunk_uninit(count) {
                chunk.fill_from_iter(samples[..count].iter().copied());
                feed.written += count as u64;
                samples = &samples[count..];
            }
        }
        if let Some(started) = started.take() {
            let _ = started.send(Ok(()));
        }
        if !samples.is_empty() {
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    Pushed::All
}

enum Drained {
    Ended,
    Seek(u64),
    Replaced,
}

/// Waits until everything decoded has been heard.
fn drain(engine: &Engine, run: u64) -> Drained {
    loop {
        {
            let mut feed = engine.feed();
            if feed.run != run {
                return Drained::Replaced;
            }
            if let Some(position) = feed.seek.take() {
                return Drained::Seek(position);
            }
            if engine.consumed.load(Ordering::Acquire) >= feed.written {
                return Drained::Ended;
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn to_stereo(raw: &[f32], channels: usize, stereo: &mut Vec<f32>) {
    stereo.clear();
    match channels {
        0 => {}
        1 => stereo.extend(raw.iter().flat_map(|sample| [*sample; 2])),
        2 => stereo.extend_from_slice(raw),
        // Centre and surrounds are folded in, the way browsers do it.
        _ => stereo.extend(raw.chunks_exact(channels).flat_map(|frame| {
            const FOLD: f32 = std::f32::consts::FRAC_1_SQRT_2;
            let centre = frame[2] * FOLD;
            let surround = |at: usize| frame.get(at).copied().unwrap_or(0.0) * FOLD;
            [
                frame[0] + centre + surround(4),
                frame[1] + centre + surround(5),
            ]
        })),
    }
}

/// Windowed-sinc resampler for interleaved stereo.
struct Resampler {
    from: u32,
    to: u32,
    /// Output steps before the filter phases repeat, and input frames in them.
    phases: usize,
    advance: usize,
    phase: usize,
    kernel: Vec<f32>,
    history: Vec<f32>,
}

const TAPS: usize = 48;

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        let (from, to) = (from.max(1), to.max(1));
        let mut divisor = (from, to);
        while divisor.1 != 0 {
            divisor = (divisor.1, divisor.0 % divisor.1);
        }
        let (phases, advance) = ((to / divisor.0) as usize, (from / divisor.0) as usize);
        let cutoff = (f64::from(to) / f64::from(from)).min(1.0) * 0.95;
        let mut kernel = Vec::with_capacity(phases * TAPS);
        for phase in 0..phases {
            let row: Vec<f64> = (0..TAPS)
                .map(|tap| {
                    let x = tap as f64 - (TAPS / 2 - 1) as f64 - phase as f64 / phases as f64;
                    let sinc = if x == 0.0 {
                        1.0
                    } else {
                        let angle = std::f64::consts::PI * x * cutoff;
                        angle.sin() / angle
                    };
                    let turn = std::f64::consts::PI * x / (TAPS / 2) as f64;
                    let window = if x.abs() >= (TAPS / 2) as f64 {
                        0.0
                    } else {
                        0.42 + 0.5 * turn.cos() + 0.08 * (2.0 * turn).cos()
                    };
                    sinc * window
                })
                .collect();
            let sum: f64 = row.iter().sum();
            kernel.extend(row.iter().map(|weight| (weight / sum) as f32));
        }
        Self {
            from,
            to,
            phases,
            advance,
            phase: 0,
            kernel,
            history: vec![0.0; (TAPS / 2 - 1) * 2],
        }
    }

    fn run(&mut self, input: &[f32], output: &mut Vec<f32>) {
        if self.from == self.to {
            output.extend_from_slice(input);
            return;
        }
        self.history.extend_from_slice(input);
        let mut at = 0;
        while (at + TAPS) * 2 <= self.history.len() {
            let weights = &self.kernel[self.phase * TAPS..][..TAPS];
            let (mut left, mut right) = (0.0, 0.0);
            for (frame, weight) in self.history[at * 2..(at + TAPS) * 2]
                .chunks_exact(2)
                .zip(weights)
            {
                left += frame[0] * weight;
                right += frame[1] * weight;
            }
            output.extend([left, right]);
            self.phase += self.advance;
            at += self.phase / self.phases;
            self.phase %= self.phases;
        }
        self.history.drain(..(at * 2).min(self.history.len()));
    }
}

// The network --------------------------------------------------------------

/// A remote file, read as it plays and picked up again where a connection
/// broke off.
/// A song cut into parts of a few seconds (HLS), each with its own address.
struct Playlist {
    client: reqwest::blocking::Client,
    /// What every part needs in front of it.
    header: Option<String>,
    /// Address and length in seconds.
    parts: Vec<(String, f64)>,
}

pub fn is_playlist(url: &str) -> bool {
    url.split(['?', '#'])
        .next()
        .is_some_and(|path| path.ends_with(".m3u8"))
}

impl Playlist {
    fn open(url: &str) -> Result<Arc<Self>, String> {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| error.to_string())?;
        let text = fetch(&client, url).map_err(|error| error.to_string())?;
        let (header, parts) = Self::parse(url, &String::from_utf8_lossy(&text));
        if parts.is_empty() {
            return Err("The stream has no audio".into());
        }
        Ok(Arc::new(Self {
            client,
            header,
            parts,
        }))
    }

    fn parse(url: &str, text: &str) -> (Option<String>, Vec<(String, f64)>) {
        let base = url::Url::parse(url).ok();
        let full = |address: &str| {
            base.as_ref()
                .and_then(|base| base.join(address).ok())
                .map_or_else(|| address.to_string(), String::from)
        };
        let (mut header, mut parts, mut length) = (None, Vec::new(), 0.0);
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            if let Some(info) = line.strip_prefix("#EXTINF:") {
                length = info
                    .split(',')
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0.0);
            } else if let Some(map) = line.strip_prefix("#EXT-X-MAP:") {
                header = map
                    .split_once("URI=\"")
                    .and_then(|(_, rest)| rest.split('"').next())
                    .map(full);
            } else if !line.starts_with('#') {
                parts.push((full(line), length));
            }
        }
        (header, parts)
    }

    /// The part playing at `position` and when it starts, in seconds.
    fn at(&self, position: f64) -> (usize, f64) {
        let mut start = 0.0;
        for (index, (_, length)) in self.parts.iter().enumerate() {
            if position < start + length || index + 1 == self.parts.len() {
                return (index, start);
            }
            start += length;
        }
        (0, 0.0)
    }

    fn from_part(self: &Arc<Self>, part: usize) -> Result<Source, String> {
        let stream = PartStream {
            playlist: self.clone(),
            next: part,
            header: self.header.clone(),
            held: io::Cursor::default(),
        };
        open_media(Box::new(stream), &Hint::new(), Some(self.clone()))
    }
}

fn fetch(client: &reqwest::blocking::Client, url: &str) -> io::Result<Vec<u8>> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let answer = client
            .get(url)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::bytes);
        match answer {
            Ok(bytes) => return Ok(bytes.into()),
            // The address is signed.
            Err(error) if attempt >= READ_ATTEMPTS => {
                return Err(io::Error::other(error.without_url()));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(250 * u64::from(attempt))),
        }
    }
}

/// The parts of a playlist, one after the other.
struct PartStream {
    playlist: Arc<Playlist>,
    next: usize,
    header: Option<String>,
    held: io::Cursor<Vec<u8>>,
}

impl Read for PartStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let count = self.held.read(buffer)?;
            if count > 0 || buffer.is_empty() {
                return Ok(count);
            }
            let url = match self.header.take() {
                Some(header) => header,
                None => {
                    let Some((url, _)) = self.playlist.parts.get(self.next) else {
                        return Ok(0);
                    };
                    self.next += 1;
                    url.clone()
                }
            };
            self.held = io::Cursor::new(fetch(&self.playlist.client, &url)?);
        }
    }
}

impl Seek for PartStream {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

impl MediaSource for PartStream {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

struct HttpStream {
    client: reqwest::blocking::Client,
    url: String,
    body: Option<reqwest::blocking::Response>,
    position: u64,
    length: Option<u64>,
    seekable: bool,
    content_type: Option<String>,
}

const READ_ATTEMPTS: u32 = 4;
/// Reading over a short gap is quicker than asking anew.
const READ_THROUGH: u64 = 256 * 1024;

impl HttpStream {
    fn open(url: &str) -> Result<Self, String> {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(None)
            .build()
            .map_err(|error| error.to_string())?;
        let mut stream = Self {
            client,
            url: url.into(),
            body: None,
            position: 0,
            length: None,
            seekable: false,
            content_type: None,
        };
        stream.connect().map_err(|error| error.to_string())?;
        Ok(stream)
    }

    fn connect(&mut self) -> io::Result<()> {
        let response = self
            .client
            .get(&self.url)
            .header("range", format!("bytes={}-", self.position))
            .send()
            // The address can carry an access token.
            .map_err(|error| io::Error::other(error.without_url()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(io::Error::other(format!(
                "The audio stream answered {status}"
            )));
        }
        self.seekable = status == reqwest::StatusCode::PARTIAL_CONTENT;
        if !self.seekable && self.position > 0 {
            return Err(io::Error::other("The audio stream cannot continue midway"));
        }
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
        };
        self.length = header("content-range")
            .and_then(|range| range.rsplit_once('/')?.1.parse().ok())
            .or_else(|| header("content-length")?.parse().ok());
        self.content_type =
            header("content-type").map(|kind| kind.split(';').next().unwrap_or_default().into());
        self.body = Some(response);
        Ok(())
    }
}

impl Read for HttpStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() || self.length.is_some_and(|length| self.position >= length) {
            return Ok(0);
        }
        let mut attempt = 0;
        loop {
            attempt += 1;
            let result = match &mut self.body {
                Some(body) => body.read(buffer),
                None => match self.connect() {
                    Ok(()) => continue,
                    Err(error) => Err(error),
                },
            };
            match result {
                // Closed early: with a known length that is a lost connection.
                Ok(0) if self.length.is_some() => self.body = None,
                Ok(count) => {
                    self.position += count as u64;
                    return Ok(count);
                }
                Err(error) if attempt >= READ_ATTEMPTS => return Err(error),
                Err(_) => self.body = None,
            }
            if attempt >= READ_ATTEMPTS {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            std::thread::sleep(Duration::from_millis(250 * u64::from(attempt)));
        }
    }
}

impl Seek for HttpStream {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
            SeekFrom::End(offset) => self
                .length
                .ok_or(io::ErrorKind::Unsupported)?
                .checked_add_signed(offset),
        }
        .ok_or(io::ErrorKind::InvalidInput)?;
        if target > self.position && target - self.position <= READ_THROUGH {
            let gap = target - self.position;
            io::copy(&mut self.by_ref().take(gap), &mut io::sink())?;
        }
        if target != self.position {
            self.body = None;
            self.position = target;
        }
        Ok(target)
    }
}

impl MediaSource for HttpStream {
    fn is_seekable(&self) -> bool {
        self.seekable && self.length.is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.length
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampling_keeps_pitch_and_level() {
        let tone = |rate: u32, frames: usize| -> Vec<f32> {
            (0..frames)
                .flat_map(|n| {
                    [(n as f32 * 1000.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5; 2]
                })
                .collect()
        };
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (22_050, 48_000)] {
            let mut resampler = Resampler::new(from, to);
            let mut output = Vec::new();
            // In uneven pieces, the way packets arrive.
            for piece in tone(from, from as usize).chunks(2046) {
                resampler.run(piece, &mut output);
            }
            let frames = output.len() / 2;
            assert!(
                frames.abs_diff(to as usize) < 100,
                "{from}->{to}: {frames} frames"
            );
            let expected = tone(to, frames);
            let worst = (1000..frames - 1000)
                .map(|n| (output[n * 2] - expected[n * 2]).abs())
                .fold(0f32, f32::max);
            assert!(worst < 0.005, "{from}->{to}: off by {worst}");
        }
    }

    #[test]
    fn a_playlist_knows_its_parts() {
        let text = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4?a=1\"\n#EXTINF:10.0,\nd0.m4s\n\
                    #EXTINF:4.5,\nhttps://b.example/d1.m4s\n#EXT-X-ENDLIST\n";
        let url = "https://a.example/x/playlist.m3u8?t=1";
        assert!(is_playlist(url) && !is_playlist("https://a.example/a.mp3?x=.m3u8"));
        let (header, parts) = Playlist::parse(url, text);
        assert_eq!(header.as_deref(), Some("https://a.example/x/init.mp4?a=1"));
        assert_eq!(parts[0], ("https://a.example/x/d0.m4s".into(), 10.0));
        assert_eq!(parts[1], ("https://b.example/d1.m4s".into(), 4.5));
        let playlist = Playlist {
            client: reqwest::blocking::Client::new(),
            header,
            parts,
        };
        assert_eq!(playlist.at(3.0), (0, 0.0));
        assert_eq!(playlist.at(12.0), (1, 10.0));
        assert_eq!(playlist.at(99.0), (1, 10.0));
    }

    #[test]
    fn surround_folds_down_and_mono_spreads() {
        let mut stereo = Vec::new();
        to_stereo(&[0.5, -0.5], 1, &mut stereo);
        assert_eq!(stereo, [0.5, 0.5, -0.5, -0.5]);
        to_stereo(&[0.1, 0.2, 0.0, 0.9, 0.0, 0.0], 6, &mut stereo);
        assert_eq!(stereo, [0.1, 0.2]);
    }
}
