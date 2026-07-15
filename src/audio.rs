use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;

// Live mic level (0.0..1.0), updated by the capture callback, read by the island
// to draw the waveform. Stored as f32 bits in an atomic.
static LEVEL: AtomicU32 = AtomicU32::new(0);
// Set by the cpal error callback if the stream fails mid-recording (e.g. the mic
// was unplugged). The worker checks it so a dead-mic recording isn't sent to ASR.
static MIC_FAILED: AtomicBool = AtomicBool::new(false);

pub fn current_level() -> f32 {
    f32::from_bits(LEVEL.load(Ordering::Relaxed))
}

fn set_level(v: f32) {
    LEVEL.store(v.to_bits(), Ordering::Relaxed);
}

pub fn mic_failed() -> bool {
    MIC_FAILED.load(Ordering::Relaxed)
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
///
/// Two modes, chosen by `pre_roll_ms`:
/// - 0 (default): the stream is opened on start() and closed on stop() — the mic
///   is only live while recording.
/// - >0: the stream stays open for the process lifetime, continuously filling a
///   small ring buffer; start() seeds the recording with that pre-roll so the
///   first word isn't clipped. The mic is then always open (audio stays in RAM).
pub struct Recorder {
    stream: Option<cpal::Stream>,
    rec_buf: Arc<Mutex<Vec<i16>>>,
    ring: Arc<Mutex<VecDeque<i16>>>,
    recording: Arc<AtomicBool>,
    sample_rate: u32,
    pre_roll_ms: u64,
    pre_roll_frames: usize,
    always_on: bool,
}

impl Recorder {
    pub fn new(pre_roll_ms: u64) -> Self {
        let mut r = Self {
            stream: None,
            rec_buf: Arc::new(Mutex::new(Vec::new())),
            ring: Arc::new(Mutex::new(VecDeque::new())),
            recording: Arc::new(AtomicBool::new(false)),
            sample_rate: 16000,
            pre_roll_ms,
            pre_roll_frames: 0,
            always_on: false,
        };
        if pre_roll_ms > 0 {
            match r.open_stream() {
                Ok(()) => {
                    r.always_on = true;
                    r.pre_roll_frames =
                        (r.sample_rate as u64 * pre_roll_ms / 1000) as usize;
                    log::info!("pre-roll {pre_roll_ms} мс — микрофон открыт постоянно");
                }
                Err(e) => log::error!("pre-roll не включился ({e}) — обычный режим"),
            }
        }
        r
    }

    /// Build and start the capture stream, wiring the callback to the shared
    /// ring/rec buffers. Sets `sample_rate` from the device.
    fn open_stream(&mut self) -> Result<(), String> {
        let host = cpal::default_host();
        let device = host.default_input_device().ok_or("нет микрофона")?;
        let supported = device.default_input_config().map_err(|e| e.to_string())?;
        let sample_format = supported.sample_format();
        let channels = supported.channels() as usize;
        self.sample_rate = supported.sample_rate().0;
        let pre_roll_frames = (self.sample_rate as u64 * self.pre_roll_ms / 1000) as usize;
        let stream_cfg: cpal::StreamConfig = supported.into();

        // Fresh sink closure (clones the Arcs) for the chosen sample format.
        let mk_sink = || {
            let ring = self.ring.clone();
            let rec_buf = self.rec_buf.clone();
            let recording = self.recording.clone();
            move |mono: &[i16], peak: f32| {
                set_level(peak);
                if pre_roll_frames > 0 {
                    let mut r = ring.lock().unwrap();
                    for &s in mono {
                        r.push_back(s);
                    }
                    while r.len() > pre_roll_frames {
                        r.pop_front();
                    }
                }
                if recording.load(Ordering::Relaxed) {
                    rec_buf.lock().unwrap().extend_from_slice(mono);
                }
            }
        };
        let err_fn = |e| {
            log::error!("audio stream error: {e}");
            MIC_FAILED.store(true, Ordering::Relaxed);
        };

        let stream = match sample_format {
            SampleFormat::F32 => {
                let sink = mk_sink();
                device.build_input_stream(
                    &stream_cfg,
                    move |data: &[f32], _: &_| {
                        let mut mono = Vec::with_capacity(data.len() / channels.max(1));
                        let mut peak = 0f32;
                        for frame in data.chunks(channels) {
                            let s = frame.iter().copied().sum::<f32>() / channels as f32;
                            peak = peak.max(s.abs());
                            mono.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
                        }
                        sink(&mono, peak);
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::I16 => {
                let sink = mk_sink();
                device.build_input_stream(
                    &stream_cfg,
                    move |data: &[i16], _: &_| {
                        let mut mono = Vec::with_capacity(data.len() / channels.max(1));
                        let mut peak = 0f32;
                        for frame in data.chunks(channels) {
                            let s = frame.iter().map(|&x| x as i32).sum::<i32>() / channels as i32;
                            peak = peak.max((s as f32).abs() / 32768.0);
                            mono.push(s as i16);
                        }
                        sink(&mono, peak);
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::U16 => {
                let sink = mk_sink();
                device.build_input_stream(
                    &stream_cfg,
                    move |data: &[u16], _: &_| {
                        let mut mono = Vec::with_capacity(data.len() / channels.max(1));
                        let mut peak = 0f32;
                        for frame in data.chunks(channels) {
                            let s = frame.iter().map(|&x| x as i32 - 32768).sum::<i32>()
                                / channels as i32;
                            peak = peak.max((s as f32).abs() / 32768.0);
                            mono.push(s as i16);
                        }
                        sink(&mono, peak);
                    },
                    err_fn,
                    None,
                )
            }
            other => return Err(format!("формат {other:?} не поддержан")),
        }
        .map_err(|e| e.to_string())?;

        stream.play().map_err(|e| e.to_string())?;
        self.stream = Some(stream);
        Ok(())
    }

    pub fn start(&mut self) -> Result<(), String> {
        MIC_FAILED.store(false, Ordering::Relaxed);
        if self.always_on {
            // Seed the recording with the pre-roll ring, then go live.
            let ring: Vec<i16> = self.ring.lock().unwrap().iter().copied().collect();
            {
                let mut b = self.rec_buf.lock().unwrap();
                b.clear();
                b.extend_from_slice(&ring);
            }
            self.recording.store(true, Ordering::Relaxed);
            Ok(())
        } else {
            self.rec_buf.lock().unwrap().clear();
            self.recording.store(true, Ordering::Relaxed);
            self.open_stream()
        }
    }

    /// Stop capture and return what was recorded (None if never started).
    pub fn stop(&mut self) -> Option<Recording> {
        if !self.recording.swap(false, Ordering::Relaxed) {
            return None;
        }
        if !self.always_on {
            if let Some(stream) = self.stream.take() {
                drop(stream); // stops the callback
            }
        }
        set_level(0.0);
        let samples = std::mem::take(&mut *self.rec_buf.lock().unwrap());
        Some(Recording { samples, sample_rate: self.sample_rate })
    }
}
