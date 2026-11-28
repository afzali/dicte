//! Plays a recording back, to check a transcript against it: start anywhere, pause, seek, and
//! tell where playback is. The file is decoded once to 16 kHz mono (plenty for speech) and played
//! through the default output device.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::SAMPLE_RATE;

struct Shared {
    /// The decoded recording; None while it is being decoded.
    pcm: Mutex<Option<Arc<Vec<i16>>>>,
    /// Playback position in samples of `pcm`, as `f64` bits.
    pos: AtomicU64,
    playing: AtomicBool,
    failed: Mutex<Option<String>>,
}

impl Shared {
    fn pos(&self) -> f64 {
        f64::from_bits(self.pos.load(Ordering::Relaxed))
    }

    fn set_pos(&self, p: f64) {
        self.pos.store(p.max(0.0).to_bits(), Ordering::Relaxed);
    }
}

/// A recording ready to play. Not `Send`: it belongs to the thread that made it.
pub struct Player {
    shared: Arc<Shared>,
    stream: Option<cpal::Stream>,
    path: PathBuf,
}

impl Player {
    /// Starts decoding `path` in the background; playback can be asked for straight away and
    /// begins once the file is decoded.
    pub fn open(path: &Path) -> Player {
        let shared = Arc::new(Shared { pcm: Mutex::new(None), pos: AtomicU64::new(0), playing: AtomicBool::new(false), failed: Mutex::new(None) });
        let s = shared.clone();
        let file = path.to_path_buf();
        std::thread::Builder::new()
            .name("dicte-player-decode".into())
            .spawn(move || match crate::files::decode_all(&file, &AtomicBool::new(false)) {
                Ok(pcm) => {
                    let pcm: Vec<i16> = pcm.iter().map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16).collect();
                    *s.pcm.lock().unwrap() = Some(Arc::new(pcm));
                }
                Err(e) => *s.failed.lock().unwrap() = Some(format!("{e:#}")),
            })
            .ok();
        Player { shared, stream: None, path: path.to_path_buf() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Why the file cannot be played, if decoding failed.
    pub fn error(&self) -> Option<String> {
        self.shared.failed.lock().unwrap().clone()
    }

    /// Length in seconds (0 until decoded).
    pub fn duration(&self) -> f64 {
        self.shared.pcm.lock().unwrap().as_ref().map_or(0.0, |p| p.len() as f64 / SAMPLE_RATE as f64)
    }

    /// Where playback is, in seconds.
    pub fn position(&self) -> f64 {
        self.shared.pos() / SAMPLE_RATE as f64
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    pub fn seek(&self, seconds: f64) {
        self.shared.set_pos(seconds * SAMPLE_RATE as f64);
    }

    /// Plays from the current position.
    pub fn play(&mut self) -> Result<()> {
        if self.stream.is_none() {
            self.stream = Some(self.open_output()?);
        }
        let end = self.duration();
        if end > 0.0 && self.position() >= end - 0.05 {
            self.seek(0.0);
        }
        self.shared.playing.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub fn play_from(&mut self, seconds: f64) -> Result<()> {
        self.seek(seconds);
        self.play()
    }

    pub fn pause(&self) {
        self.shared.playing.store(false, Ordering::Relaxed);
    }

    fn open_output(&self) -> Result<cpal::Stream> {
        let device = cpal::default_host().default_output_device().ok_or_else(|| anyhow!("no speaker or headphones found"))?;
        let supported = device.default_output_config().context("the audio output reports no format")?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let channels = config.channels as usize;
        // Source samples per output frame.
        let step = SAMPLE_RATE as f64 / config.sample_rate.0 as f64;
        let shared = self.shared.clone();
        let next = move |frames: usize, out: &mut dyn FnMut(usize, f32)| {
            let pcm = shared.pcm.lock().unwrap().clone();
            let playing = shared.playing.load(Ordering::Relaxed);
            let mut pos = shared.pos();
            for f in 0..frames {
                let v = match (&pcm, playing) {
                    (Some(p), true) if (pos as usize) + 1 < p.len() => {
                        let i = pos as usize;
                        let frac = (pos - i as f64) as f32;
                        let a = p[i] as f32 / 32768.0;
                        let b = p[i + 1] as f32 / 32768.0;
                        pos += step;
                        a + (b - a) * frac
                    }
                    (Some(p), true) => {
                        pos = p.len() as f64;
                        shared.playing.store(false, Ordering::Relaxed);
                        0.0
                    }
                    _ => 0.0,
                };
                for c in 0..channels {
                    out(f * channels + c, v);
                }
            }
            if playing {
                shared.set_pos(pos);
            }
        };
        let on_error = |e| log::error!("audio output error: {e}");
        let stream = match format {
            cpal::SampleFormat::F32 => device.build_output_stream(
                &config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| next(data.len() / channels, &mut |i, v| data[i] = v),
                on_error,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_output_stream(
                &config,
                move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                    next(data.len() / channels, &mut |i, v| data[i] = (v * 32767.0) as i16)
                },
                on_error,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_output_stream(
                &config,
                move |data: &mut [u16], _: &cpal::OutputCallbackInfo| {
                    next(data.len() / channels, &mut |i, v| data[i] = ((v * 32767.0) as i32 + 32768) as u16)
                },
                on_error,
                None,
            ),
            other => return Err(anyhow!("unsupported audio output format {other:?}")),
        }
        .context("cannot open the audio output")?;
        stream.play().context("cannot start the audio output")?;
        Ok(stream)
    }
}
