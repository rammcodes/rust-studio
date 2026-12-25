//! Recording sound to WAV files, and playing it back in the editor.

use std::{
    path::Path,
    sync::{mpsc, Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{anyhow, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, Sample, SampleFormat, SizedSample,
};
use studio_core::{
    edit::Edit,
    project::AudioSettings,
    recording::{AudioKind, Recording},
};

#[derive(Debug, Clone, PartialEq)]
pub enum Microphone {
    Off,
    Default,
    Named(String),
}

pub fn microphones() -> Vec<Microphone> {
    let host = cpal::default_host();
    let mut all = vec![Microphone::Off];
    if host.default_input_device().is_some() {
        all.push(Microphone::Default);
    }
    let named = host
        .input_devices()
        .map(|d| d.filter_map(|d| name(&d)).collect::<Vec<_>>());
    all.extend(named.unwrap_or_default().into_iter().map(Microphone::Named));
    all
}

fn name(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_string())
}

/// What to record. System sound is whatever the computer is playing.
pub enum Input {
    Microphone(Microphone),
    System,
}

/// Records one device until finished.
pub struct Capture {
    stream: cpal::Stream,
    writer: JoinHandle<Result<()>>,
    started: SystemTime,
}

type Packet = (SystemTime, Vec<i16>);

impl Capture {
    pub fn start(input: Input, file: &Path) -> Result<Self> {
        let host = cpal::default_host();
        let (device, config) = match input {
            Input::Microphone(choice) => {
                let named = match &choice {
                    Microphone::Named(n) => {
                        host.input_devices()?.find(|d| name(d).as_ref() == Some(n))
                    }
                    _ => None,
                };
                let wanted = named
                    .or_else(|| host.default_input_device())
                    .ok_or_else(|| anyhow!("no microphone was found"))?;
                let config = wanted.default_input_config()?;
                (wanted, config)
            }
            // On Windows, recording from an output device captures what it plays.
            Input::System => {
                let out = host
                    .default_output_device()
                    .ok_or_else(|| anyhow!("no speakers or headphones were found"))?;
                let config = out.default_output_config()?;
                (out, config)
            }
        };
        let (tx, rx) = mpsc::channel::<Packet>();
        let started = SystemTime::now();
        let spec = hound::WavSpec {
            channels: config.channels().min(2),
            sample_rate: config.sample_rate(),
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let stream = match config.sample_format() {
            SampleFormat::F32 => listen::<f32>(&device, &config, tx),
            SampleFormat::I16 => listen::<i16>(&device, &config, tx),
            SampleFormat::I32 => listen::<i32>(&device, &config, tx),
            SampleFormat::U16 => listen::<u16>(&device, &config, tx),
            SampleFormat::U8 => listen::<u8>(&device, &config, tx),
            other => Err(anyhow!("the device uses an unsupported format ({other})")),
        }?;
        stream.play()?;
        let mut wav = hound::WavWriter::create(file, spec).context("creating the sound file")?;
        let writer = thread::spawn(move || {
            let mut clock = Clock::new(started, spec.sample_rate, spec.channels);
            for (at, samples) in rx {
                let Some(silence) = clock.silence_before(at, samples.len()) else {
                    continue;
                };
                for _ in 0..silence {
                    wav.write_sample(0i16)?;
                }
                for s in samples {
                    wav.write_sample(s)?;
                }
            }
            Ok(wav.finalize()?)
        });
        Ok(Self {
            stream,
            writer,
            started,
        })
    }

    /// Saves the file and returns when it started.
    pub fn finish(self) -> Result<SystemTime> {
        drop(self.stream);
        self.writer
            .join()
            .map_err(|_| anyhow!("the sound writer crashed"))??;
        Ok(self.started)
    }
}

fn listen<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    tx: mpsc::Sender<Packet>,
) -> Result<cpal::Stream>
where
    T: SizedSample + Send + 'static,
    i16: FromSample<T>,
{
    let channels = config.channels() as usize;
    let keep = channels.min(2);
    let stream = device.build_input_stream(
        config.config(),
        move |data: &[T], _: &_| {
            let samples = data
                .chunks_exact(channels)
                .flat_map(|frame| frame[..keep].iter().map(|s| i16::from_sample(*s)))
                .collect();
            let _ = tx.send((SystemTime::now(), samples));
        },
        |_| {}, // A dropout just becomes silence.
        None,
    )?;
    Ok(stream)
}

/// Windows sends no system sound at all while nothing is playing. This works
/// out how much silence to insert so the file never drifts from the video.
struct Clock {
    start: SystemTime,
    per_second: f64,
    channels: usize,
    written: usize,
}

impl Clock {
    const SLACK: f64 = 0.08;
    /// Seconds a device may run ahead. Some virtual ones send endless data.
    const MAX_AHEAD: f64 = 1.0;

    fn new(start: SystemTime, rate: u32, channels: u16) -> Self {
        let channels = channels as usize;
        Self {
            start,
            per_second: rate as f64 * channels as f64,
            channels,
            written: 0,
        }
    }

    /// Samples of silence needed before a packet that finished arriving `at`,
    /// or `None` if the packet should be thrown away.
    fn silence_before(&mut self, at: SystemTime, samples: usize) -> Option<usize> {
        let elapsed = at
            .duration_since(self.start)
            .unwrap_or_default()
            .as_secs_f64();
        let missing = elapsed * self.per_second - (self.written + samples) as f64;
        if missing < -Self::MAX_AHEAD * self.per_second {
            return None;
        }
        let first = self.written == 0;
        let gap = if missing > 0.0 && (first || missing > Self::SLACK * self.per_second) {
            missing as usize / self.channels * self.channels
        } else {
            0
        };
        self.written += gap + samples;
        Some(gap)
    }
}

struct Track {
    kind: AudioKind,
    samples: Vec<i16>,
    channels: usize,
    rate: f64,
    offset: f64,
}

impl Track {
    /// Left and right at a time in the recording.
    fn at(&self, t: f64) -> [f32; 2] {
        let x = (t - self.offset) * self.rate;
        if x < 0.0 {
            return [0.0; 2];
        }
        let (i, k) = (x as usize, x.fract() as f32);
        let get = |i: usize, c: usize| {
            let c = c.min(self.channels - 1);
            self.samples
                .get(i * self.channels + c)
                .map_or(0.0, |s| *s as f32 / 32768.0)
        };
        [0, 1].map(|c| get(i, c) * (1.0 - k) + get(i + 1, c) * k)
    }
}

struct Playback {
    playing: bool,
    /// Time in the finished video, as of `stamp`.
    time: f64,
    stamp: Instant,
    /// Where the sound card has been filled up to.
    ahead: f64,
    edit: Edit,
    volume: AudioSettings,
    tracks: Vec<Track>,
}

/// Plays the edited sound and is the clock the preview follows.
pub struct Player {
    state: Arc<Mutex<Playback>>,
    stream: Option<cpal::Stream>,
}

impl Player {
    pub fn new(folder: &Path, rec: &Recording, edit: Edit, volume: AudioSettings) -> Self {
        let tracks: Vec<Track> = rec
            .meta
            .audio
            .iter()
            .filter_map(|t| {
                let mut wav = hound::WavReader::open(folder.join(&t.file)).ok()?;
                let spec = wav.spec();
                Some(Track {
                    kind: t.kind,
                    samples: wav.samples::<i16>().map_while(Result::ok).collect(),
                    channels: spec.channels.max(1) as usize,
                    rate: spec.sample_rate as f64,
                    offset: t.offset,
                })
            })
            .collect();
        let silent = tracks.is_empty();
        let state = Arc::new(Mutex::new(Playback {
            playing: false,
            time: 0.0,
            stamp: Instant::now(),
            ahead: 0.0,
            edit,
            volume,
            tracks,
        }));
        // Without a sound card the preview still plays, just silently.
        let stream = if silent {
            None
        } else {
            speaker(state.clone()).ok()
        };
        Self { state, stream }
    }

    pub fn update(&self, edit: &Edit, volume: &AudioSettings) {
        let mut s = self.state.lock().unwrap();
        s.edit.clone_from(edit);
        s.volume.clone_from(volume);
    }

    pub fn is_playing(&self) -> bool {
        self.state.lock().unwrap().playing
    }

    pub fn time(&self) -> f64 {
        let mut s = self.state.lock().unwrap();
        let end = s.edit.duration();
        if !s.playing {
            return s.time.min(end);
        }
        let mut since = s.stamp.elapsed().as_secs_f64();
        if self.stream.is_some() {
            since = since.min(0.15); // Do not run away if the card stalls.
        }
        let now = s.time + since;
        if now >= end {
            s.playing = false;
            s.time = end;
        }
        now.min(end)
    }

    pub fn seek(&self, t: f64) {
        let mut s = self.state.lock().unwrap();
        s.time = t.clamp(0.0, s.edit.duration());
        s.ahead = s.time;
        s.stamp = Instant::now();
    }

    pub fn toggle(&self) {
        let now = self.time();
        let mut s = self.state.lock().unwrap();
        s.playing = !s.playing;
        // Pressing play at the end starts over.
        s.time = if s.playing && now >= s.edit.duration() - 0.02 {
            0.0
        } else {
            now
        };
        s.ahead = s.time;
        s.stamp = Instant::now();
    }

    pub fn pause(&self) {
        if self.is_playing() {
            self.toggle();
        }
    }
}

fn speaker(state: Arc<Mutex<Playback>>) -> Result<cpal::Stream> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| anyhow!("no sound output"))?;
    let config = device.default_output_config()?;
    let stream = match config.sample_format() {
        SampleFormat::F32 => play::<f32>(&device, &config, state),
        SampleFormat::I16 => play::<i16>(&device, &config, state),
        SampleFormat::I32 => play::<i32>(&device, &config, state),
        SampleFormat::U16 => play::<u16>(&device, &config, state),
        other => Err(anyhow!("unsupported sound format {other}")),
    }?;
    stream.play()?;
    Ok(stream)
}

fn play<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    state: Arc<Mutex<Playback>>,
) -> Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels() as usize;
    let step = 1.0 / config.sample_rate() as f64;
    let stream = device.build_output_stream(
        config.config(),
        move |out: &mut [T], _: &_| {
            let mut s = state.lock().unwrap();
            if s.playing {
                s.time = s.ahead;
                s.stamp = Instant::now();
            }
            for frame in out.chunks_exact_mut(channels) {
                let [l, r] = if s.playing { mix(&s) } else { [0.0; 2] };
                if s.playing {
                    s.ahead += step;
                }
                for (c, sample) in frame.iter_mut().enumerate() {
                    *sample = T::from_sample(if c % 2 == 0 { l } else { r });
                }
            }
        },
        |_| {},
        Some(Duration::from_secs(2)),
    )?;
    Ok(stream)
}

fn mix(s: &Playback) -> [f32; 2] {
    if s.ahead >= s.edit.duration() {
        return [0.0; 2];
    }
    let (_, t) = s.edit.to_source(s.ahead);
    s.tracks.iter().fold([0.0; 2], |sum, track| {
        let volume = match track.kind {
            AudioKind::Microphone => s.volume.microphone,
            AudioKind::System => s.volume.system,
        } as f32;
        let [l, r] = track.at(t);
        [
            (sum[0] + l * volume).clamp(-1.0, 1.0),
            (sum[1] + r * volume).clamp(-1.0, 1.0),
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_gaps_with_silence_but_ignores_jitter() {
        let start = SystemTime::now();
        let at = |s: f64| start + Duration::from_secs_f64(s);
        let mut c = Clock::new(start, 1000, 2);
        // First packet: 100 frames that finished arriving after 0.5s.
        assert_eq!(c.silence_before(at(0.5), 200), Some(800));
        // 20ms late is ordinary jitter.
        assert_eq!(c.silence_before(at(0.62), 200), Some(0));
        // Nothing played for two seconds.
        assert_eq!(c.silence_before(at(2.7), 200), Some(4000));
        // A device sending far more than real time.
        assert_eq!(c.silence_before(at(2.8), 3000), None);
    }
}
