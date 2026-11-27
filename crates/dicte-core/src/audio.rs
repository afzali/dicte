//! Microphone capture. Whatever the device delivers is mixed to mono and resampled to 16 kHz.

use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossbeam_channel::{unbounded, Receiver, Sender};

use crate::resample::Resampler;
use crate::SAMPLE_RATE;

/// A piece of 16 kHz mono audio with its loudness.
pub struct Chunk {
    pub pcm: Vec<f32>,
    /// Root mean square of the samples, 0..1.
    pub level: f32,
}

/// An open microphone. Dropping it closes the device.
pub struct Capture {
    #[allow(dead_code)]
    stream: Option<cpal::Stream>,
    pub device_name: String,
}

/// Names of the microphones the system offers.
pub fn input_devices() -> Vec<String> {
    let host = cpal::default_host();
    match host.input_devices() {
        Ok(devices) => devices.filter_map(|d| d.name().ok()).collect(),
        Err(_) => Vec::new(),
    }
}

fn find_device(name: &str) -> Result<cpal::Device> {
    let host = cpal::default_host();
    if !name.is_empty() {
        if let Ok(mut devices) = host.input_devices() {
            if let Some(d) = devices.find(|d| d.name().map(|n| n == name).unwrap_or(false)) {
                return Ok(d);
            }
        }
        log::warn!("microphone {name:?} not found, using the default one");
    }
    host.default_input_device().ok_or_else(|| anyhow!("no microphone found"))
}

struct Sink {
    channels: usize,
    resampler: Resampler,
    mono: Vec<f32>,
    tx: Sender<Chunk>,
}

impl Sink {
    fn feed(&mut self, samples: impl Iterator<Item = f32>) {
        self.mono.clear();
        let ch = self.channels.max(1);
        let mut acc = 0.0f32;
        let mut n = 0usize;
        for s in samples {
            acc += s;
            n += 1;
            if n == ch {
                self.mono.push(acc / ch as f32);
                acc = 0.0;
                n = 0;
            }
        }
        if self.mono.is_empty() {
            return;
        }
        let mut pcm = Vec::with_capacity(self.mono.len() / 2);
        self.resampler.process(&self.mono, &mut pcm);
        if pcm.is_empty() {
            return;
        }
        let level = (pcm.iter().map(|v| v * v).sum::<f32>() / pcm.len() as f32).sqrt();
        let _ = self.tx.send(Chunk { pcm, level });
    }
}

/// Plays a 16-bit PCM WAV file as if it were the microphone, at real-time speed, then closes the
/// channel. For testing without speaking: set `DICTE_TEST_WAV` to the file's path.
fn play_file(path: std::path::PathBuf) -> Result<Receiver<Chunk>> {
    let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
    let field = |at: usize, len: usize| -> u32 {
        bytes.get(at..at + len).map_or(0, |b| b.iter().rev().fold(0u32, |acc, &v| (acc << 8) | v as u32))
    };
    if bytes.get(0..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err(anyhow!("{} is not a WAV file", path.display()));
    }
    let (mut channels, mut rate, mut bits, mut data) = (1usize, SAMPLE_RATE, 16u32, 0..0);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let size = field(at + 4, 4) as usize;
        match &bytes[at..at + 4] {
            b"fmt " => {
                channels = field(at + 10, 2).max(1) as usize;
                rate = field(at + 12, 4);
                bits = field(at + 22, 2);
            }
            b"data" => data = at + 8..(at + 8 + size).min(bytes.len()),
            _ => {}
        }
        at += 8 + size + (size & 1);
    }
    if bits != 16 || data.is_empty() {
        return Err(anyhow!("{} must be 16-bit PCM", path.display()));
    }
    let samples: Vec<f32> =
        bytes[data].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
    let (tx, rx) = unbounded();
    std::thread::spawn(move || {
        let mut sink = Sink { channels, resampler: Resampler::new(rate, SAMPLE_RATE), mono: Vec::new(), tx };
        let piece = (rate as usize / 20).max(1) * channels;
        for part in samples.chunks(piece) {
            sink.feed(part.iter().copied());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
    Ok(rx)
}

impl Capture {
    /// Opens the named microphone (empty: the default one) and starts recording.
    pub fn start(device_name: &str) -> Result<(Capture, Receiver<Chunk>)> {
        if let Some(path) = std::env::var_os("DICTE_TEST_WAV") {
            return Ok((Capture { stream: None, device_name: "test file".into() }, play_file(path.into())?));
        }
        let device = find_device(device_name)?;
        let name = device.name().unwrap_or_default();
        let supported = device.default_input_config().context("the microphone reports no input format")?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let (tx, rx) = unbounded();
        let mut sink = Sink {
            channels: config.channels as usize,
            resampler: Resampler::new(config.sample_rate.0, SAMPLE_RATE),
            mono: Vec::new(),
            tx,
        };
        let on_error = |e| log::error!("microphone error: {e}");
        let stream = match format {
            cpal::SampleFormat::F32 => device.build_input_stream(
                &config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| sink.feed(data.iter().copied()),
                on_error,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_input_stream(
                &config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| sink.feed(data.iter().map(|&s| s as f32 / 32768.0)),
                on_error,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_input_stream(
                &config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    sink.feed(data.iter().map(|&s| (s as f32 - 32768.0) / 32768.0))
                },
                on_error,
                None,
            ),
            cpal::SampleFormat::I32 => device.build_input_stream(
                &config,
                move |data: &[i32], _: &cpal::InputCallbackInfo| {
                    sink.feed(data.iter().map(|&s| s as f32 / 2_147_483_648.0))
                },
                on_error,
                None,
            ),
            other => return Err(anyhow!("unsupported microphone sample format {other:?}")),
        }
        .context("cannot open the microphone")?;
        stream.play().context("cannot start the microphone")?;
        Ok((Capture { stream: Some(stream), device_name: name }, rx))
    }
}
