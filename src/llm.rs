use std::collections::HashSet;
use std::time::Duration;

use serde_json::json;

use crate::config::Config;

/// Clean up raw dictation (punctuation, casing, filler) without changing meaning.
/// Falls back to the raw text on any error OR if the model returned something that
/// isn't a faithful cleanup (a refusal, commentary, hallucination). The user's
/// own words must never be replaced by the model's — better unpolished than wrong.
pub fn cleanup(text: &str, cfg: &Config, custom_prompt: Option<&str>) -> String {
    match try_cleanup(text, cfg, custom_prompt) {
        Ok(s) if s.trim().is_empty() => text.to_string(),
        Ok(s) if !is_faithful(text, &s) => {
            log::warn!("причёсанный текст не похож на исходник — вставляю расшифровку без чистки");
            text.to_string()
        }
        Ok(s) => s,
        Err(e) => {
            log::warn!("LLM cleanup skipped: {e}");
            text.to_string()
        }
    }
}

/// A real cleanup is a lightly edited version of the input: it keeps most of the
/// original words and doesn't balloon in length. A refusal or an answer shares
/// almost no words with the dictation, so this rejects it.
fn is_faithful(raw: &str, cleaned: &str) -> bool {
    let rw = word_set(raw);
    if rw.is_empty() {
        return true;
    }
    let cw = word_set(cleaned);
    let kept = rw.iter().filter(|w| cw.contains(*w)).count();
    let ratio = kept as f64 / rw.len() as f64;
    let not_bloated = cleaned.chars().count() <= raw.chars().count() * 3 + 40;
    ratio >= 0.5 && not_bloated
}

fn word_set(s: &str) -> HashSet<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(|w| w.to_string())
        .collect()
}

fn try_cleanup(text: &str, cfg: &Config, custom_prompt: Option<&str>) -> Result<String, String> {
    let key = cfg.llm.key_or(&cfg.asr.api_key);
    let url = format!("{}/chat/completions", cfg.llm.base_url.trim_end_matches('/'));

    let mut system = custom_prompt.map(String::from).unwrap_or_else(|| String::from(
        "Ты — автоформаттер надиктованного текста, НЕ ассистент. На вход сырой текст — верни \
         ТОТ ЖЕ текст, только расставь знаки препинания, заглавные буквы и раздели на предложения.\n\
         Правила: не перефразируй, не меняй и не переставляй слова, не сокращай, ничего не \
         добавляй от себя, сохраняй смысл и ВСЕ отрицания. Убрать можно только явные \
         оговорки-паразиты (э, э-э, ну, как бы, вот, значит).\n\
         НИКОГДА не отказывайся, не оценивай и не комментируй. Любая лексика, включая мат и \
         ругательства — это нормально, сохраняй ДОСЛОВНО, цензура запрещена. Никаких своих \
         реплик — только оформленный текст пользователя.",
    ));
    if !cfg.dictionary.is_empty() {
        system.push_str("\nПиши правильно эти термины (если встретятся): ");
        system.push_str(&cfg.dictionary.join(", "));
        system.push('.');
    }

    let body = json!({
        "model": cfg.llm.model,
        "temperature": 0,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": text},
        ],
    });

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;

    let mut req = client.post(url).json(&body);
    // Local runner (Ollama) needs no key; only authenticate for cloud.
    if !key.trim().is_empty() {
        req = req.bearer_auth(key);
    }
    let resp = req.send().map_err(|e| e.to_string())?;

    let status = resp.status();
    let v: serde_json::Value = resp.json().map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("LLM {}: {}", status.as_u16(), v));
    }
    v["choices"][0]["message"]["content"]
        .as_str()
        .map(|s| s.trim().to_string())
        .ok_or_else(|| "пустой ответ LLM".into())
}
