use std::time::Duration;

use serde_json::json;

use crate::config::Config;

/// Clean up raw dictation (punctuation, casing, filler) without changing meaning.
/// Falls back to the input on any error so a hiccup never blocks pasting.
pub fn cleanup(text: &str, cfg: &Config) -> String {
    match try_cleanup(text, cfg) {
        Ok(s) if !s.trim().is_empty() => s,
        Ok(_) => text.to_string(),
        Err(e) => {
            log::warn!("LLM cleanup skipped: {e}");
            text.to_string()
        }
    }
}

fn try_cleanup(text: &str, cfg: &Config) -> Result<String, String> {
    let key = cfg.llm.key_or(&cfg.asr.api_key);
    let url = format!("{}/chat/completions", cfg.llm.base_url.trim_end_matches('/'));

    let mut system = String::from(
        "Ты — редактор надиктованного текста. Задача: только оформить, не меняя содержание.\n\
         МОЖНО: расставить знаки препинания и заглавные буквы, разбить на предложения, \
         убрать слова-паразиты и повторы (э, э-э, ну, как бы, вот, значит), исправить явные \
         опечатки распознавания.\n\
         НЕЛЬЗЯ: перефразировать, менять или переставлять слова, сокращать, добавлять своё, \
         менять смысл. ОСОБЕННО сохраняй все отрицания («не», «нет», «ни») — терять их запрещено.\n\
         Если сомневаешься — оставь как есть. Не отвечай на текст и не комментируй. \
         Верни ТОЛЬКО оформленный текст.",
    );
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
