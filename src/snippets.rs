// Text auto-replacements: expand a trigger phrase ("мой адрес") into its full
// replacement, applied after LLM cleanup. Matching is case-insensitive and only
// on whole-word boundaries so "адрес" inside another word isn't touched.
use crate::config::Snippet;

pub fn expand(text: &str, snippets: &[Snippet]) -> String {
    let mut out = text.to_string();
    for s in snippets {
        if s.trigger.trim().is_empty() {
            continue;
        }
        out = replace_word_ci(&out, &s.trigger, &s.replacement);
    }
    out
}

/// Case-insensitive, whole-word replacement of `pat` with `rep` in `hay`.
/// Word boundary = the neighbouring char is not alphanumeric. Relies on
/// lowercase preserving byte length (true for the Latin/Cyrillic we handle).
fn replace_word_ci(hay: &str, pat: &str, rep: &str) -> String {
    let pat = pat.trim();
    if pat.is_empty() {
        return hay.to_string();
    }
    let hay_low = hay.to_lowercase();
    let pat_low = pat.to_lowercase();
    if hay_low.len() != hay.len() {
        // Lowercasing changed byte layout — index mapping would be unsafe; bail.
        return hay.to_string();
    }
    let mut out = String::with_capacity(hay.len());
    let mut last = 0usize;
    let mut from = 0usize;
    while let Some(rel) = hay_low[from..].find(&pat_low) {
        let start = from + rel;
        let end = start + pat_low.len();
        let before_ok = start == 0 || !last_char_alnum(&hay[..start]);
        let after_ok = end == hay.len() || !first_char_alnum(&hay[end..]);
        if before_ok && after_ok {
            out.push_str(&hay[last..start]);
            out.push_str(rep);
            last = end;
        }
        from = end;
    }
    out.push_str(&hay[last..]);
    out
}

fn last_char_alnum(s: &str) -> bool {
    s.chars().next_back().is_some_and(|c| c.is_alphanumeric())
}

fn first_char_alnum(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snip(t: &str, r: &str) -> Snippet {
        Snippet { trigger: t.into(), replacement: r.into() }
    }

    #[test]
    fn expands_whole_word_case_insensitive() {
        let s = [snip("мой адрес", "ул. Ленина 42")];
        assert_eq!(expand("Это Мой адрес, запиши", &s), "Это ул. Ленина 42, запиши");
    }

    #[test]
    fn ignores_substring_inside_word() {
        let s = [snip("тест", "OK")];
        assert_eq!(expand("тестовый прогон", &s), "тестовый прогон");
        assert_eq!(expand("это тест.", &s), "это OK.");
    }

    #[test]
    fn multiple_occurrences() {
        let s = [snip("gg", "good game")];
        assert_eq!(expand("gg и ещё gg", &s), "good game и ещё good game");
    }
}
