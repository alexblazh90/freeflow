use std::time::Duration;

use reqwest::blocking::multipart::{Form, Part};

use crate::config::Config;

/// Send a WAV to the OpenAI-compatible transcription endpoint (Groq by default).
pub fn transcribe(wav: Vec<u8>, cfg: &Config) -> Result<String, String> {
    if cfg.asr.api_key.trim().is_empty() {
        return Err("не задан ключ ASR (asr.api_key)".into());
    }
    let url = format!("{}/audio/transcriptions", cfg.asr.base_url.trim_end_matches('/'));
    let part = Part::bytes(wav)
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

    let resp = client
        .post(url)
        .bearer_auth(&cfg.asr.api_key)
        .multipart(form)
        .send()
        .map_err(|e| e.to_string())?;

    let status = resp.status();
    let body = resp.text().map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("ASR {}: {}", status.as_u16(), body.trim()));
    }
    Ok(body.trim().to_string())
}
