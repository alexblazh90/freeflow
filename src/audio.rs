use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;

// Live mic level (0.0..1.0), updated by the capture callback, read by the island
// to draw the waveform. Stored as f32 bits in an atomic.
static LEVEL: AtomicU32 = AtomicU32::new(0);

pub fn current_level() -> f32 {
    f32::from_bits(LEVEL.load(Ordering::Relaxed))
}

fn set_level(v: f32) {
    LEVEL.store(v.to_bits(), Ordering::Relaxed);
}

pub struct Recording {
    pub samples: Vec<i16>, // mono
    pub sample_rate: u32,
}

impl Recording {
    pub fn duration_ms(&self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        (self.samples.len() as u64) * 1000 / self.sample_rate as u64
    }

    /// Loudest sample as a 0.0..1.0 fraction. Used to reject silence before
    /// transcription (Whisper hallucinates phrases like "Продолжение следует"
    /// when handed pure silence).
    pub fn peak(&self) -> f32 {
        self.samples.iter().map(|&s| s.unsigned_abs()).max().unwrap_or(0) as f32 / 32768.0
    }

    /// Encode as 16-bit mono WAV in memory for the transcription API.
    pub fn to_wav(&self) -> Result<Vec<u8>, String> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: self.sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut cursor = std::io::Cursor::new(Vec::<u8>::new());
        {
            let mut w = hound::WavWriter::new(&mut cursor, spec).map_err(|e| e.to_string())?;
            for &s in &self.samples {
                w.write_sample(s).map_err(|e| e.to_string())?;
            }
            w.finalize().map_err(|e| e.to_string())?;
        }
        Ok(cursor.into_inner())
    }
}

/// Microphone recorder. Lives on the worker thread (cpal streams are not Send).
pub struct Recorder {
    stream: Option<cpal::Stream>,
    buf: Arc<Mutex<Vec<i16>>>,
    sample_rate: u32,
}

impl Recorder {
    pub fn new() -> Self {
        Self { stream: None, buf: Arc::new(Mutex::new(Vec::new())), sample_rate: 16000 }
    }

    pub fn start(&mut self) -> Result<(), String> {
        let host = cpal::default_host();
        let device = host.default_input_device().ok_or("нет микрофона")?;
        let supported = device.default_input_config().map_err(|e| e.to_string())?;
        let sample_format = supported.sample_format();
        let channels = supported.channels() as usize;
        self.sample_rate = supported.sample_rate().0;
        let stream_cfg: cpal::StreamConfig = supported.into();

        let buf = Arc::new(Mutex::new(Vec::<i16>::new()));
        self.buf = buf.clone();
        let err_fn = |e| log::error!("audio stream error: {e}");

        let stream = match sample_format {
            SampleFormat::F32 => device.build_input_stream(
                &stream_cfg,
                move |data: &[f32], _: &_| {
                    let mut g = buf.lock().unwrap();
                    let mut peak = 0f32;
                    for frame in data.chunks(channels) {
                        let s = frame.iter().copied().sum::<f32>() / channels as f32;
                        peak = peak.max(s.abs());
                        g.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
                    }
                    set_level(peak);
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_input_stream(
                &stream_cfg,
                move |data: &[i16], _: &_| {
                    let mut g = buf.lock().unwrap();
                    let mut peak = 0f32;
                    for frame in data.chunks(channels) {
                        let s = frame.iter().map(|&x| x as i32).sum::<i32>() / channels as i32;
                        peak = peak.max((s as f32).abs() / 32768.0);
                        g.push(s as i16);
                    }
                    set_level(peak);
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_input_stream(
                &stream_cfg,
                move |data: &[u16], _: &_| {
                    let mut g = buf.lock().unwrap();
                    let mut peak = 0f32;
                    for frame in data.chunks(channels) {
                        let s = frame.iter().map(|&x| x as i32 - 32768).sum::<i32>() / channels as i32;
                        peak = peak.max((s as f32).abs() / 32768.0);
                        g.push(s as i16);
                    }
                    set_level(peak);
                },
                err_fn,
                None,
            ),
            other => return Err(format!("формат {other:?} не поддержан")),
        }
        .map_err(|e| e.to_string())?;

        stream.play().map_err(|e| e.to_string())?;
        self.stream = Some(stream);
        Ok(())
    }

    /// Stop capture and return what was recorded (None if never started).
    pub fn stop(&mut self) -> Option<Recording> {
        let stream = self.stream.take()?;
        drop(stream); // stops the callback
        set_level(0.0);
        let samples = std::mem::take(&mut *self.buf.lock().unwrap());
        Some(Recording { samples, sample_rate: self.sample_rate })
    }
}
