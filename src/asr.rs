use std::time::Duration;

use reqwest::blocking::multipart::{Form, Part};

use crate::config::Config;
use crate::whisper;

/// Transcribe a WAV. If the first attempt fails (e.g. the local server is down),
/// self-heal the server and retry once so a dead server never fails silently.
pub fn transcribe(wav: Vec<u8>, cfg: &Config) -> Result<String, String> {
    match do_request(&wav, cfg) {
        Ok(text) => Ok(text),
        Err(first) => {
            if whisper::ensure_running(cfg) {
                do_request(&wav, cfg)
            } else {
                Err(first)
            }
        }
    }
}

fn do_request(wav: &[u8], cfg: &Config) -> Result<String, String> {
    let url = format!("{}/audio/transcriptions", cfg.asr.base_url.trim_end_matches('/'));
    let part = Part::bytes(wav.to_vec())
        .file_name("audio.wav")
        .mime_str("audio/wav")
        .map_err(|e| e.to_string())?;
    let form = Form::new()
        .part("file", part)
        .text("model", cfg.asr.model.clone())
        .text("language", cfg.language.clone())
        .text("response_format", "text");

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;

    let mut req = client.post(url).multipart(form);
    // Local server needs no key; only send auth when one is configured (cloud).
    if !cfg.asr.api_key.trim().is_empty() {
        req = req.bearer_auth(&cfg.asr.api_key);
    }
    let resp = req.send().map_err(|e| e.to_string())?;

    let status = resp.status();
    let body = resp.text().map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("ASR {}: {}", status.as_u16(), body.trim()));
    }
    Ok(body.trim().to_string())
}
