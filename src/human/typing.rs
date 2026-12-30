use std::time::Duration;

use rand::Rng;
use rand::rngs::StdRng;
use rand_distr::{Distribution, LogNormal};

use crate::config::PacePreset;
use crate::error::{AppError, ErrorCode};
use crate::human::cognitive::PaceParams;
use crate::human::driver::{InputDriver, KeySpec, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT};

const LOG_NORMAL_SIGMA: f64 = 0.35;
const COMMON_BIGRAMS: &[&str] = &["th", "he", "in", "er", "an", "re", "on", "at", "en", "nd"];

/// Parsed keyboard chord consisting of modifier keys held around a main key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyChord {
    pub modifiers: Vec<(u32, KeySpec)>,
    pub main_key: KeySpec,
}

/// Returns an adjacent key on a standard US QWERTY layout, preserving ASCII case.
pub fn qwerty_neighbor(ch: char, rng: &mut StdRng) -> Option<char> {
    let lower = ch.to_ascii_lowercase();
    let neighbors: &[char] = match lower {
        'q' => &['w', 'a'],
        'w' => &['q', 'e', 'a', 's'],
        'e' => &['w', 'r', 's', 'd'],
        'r' => &['e', 't', 'd', 'f'],
        't' => &['r', 'y', 'f', 'g'],
        'y' => &['t', 'u', 'g', 'h'],
        'u' => &['y', 'i', 'h', 'j'],
        'i' => &['u', 'o', 'j', 'k'],
        'o' => &['i', 'p', 'k', 'l'],
        'p' => &['o', 'l'],
        'a' => &['q', 'w', 's', 'z'],
        's' => &['a', 'w', 'e', 'd', 'z', 'x'],
        'd' => &['s', 'e', 'r', 'f', 'x', 'c'],
        'f' => &['d', 'r', 't', 'g', 'c', 'v'],
        'g' => &['f', 't', 'y', 'h', 'v', 'b'],
        'h' => &['g', 'y', 'u', 'j', 'b', 'n'],
        'j' => &['h', 'u', 'i', 'k', 'n', 'm'],
        'k' => &['j', 'i', 'o', 'l', 'm'],
        'l' => &['k', 'o', 'p'],
        'z' => &['a', 's', 'x'],
        'x' => &['z', 's', 'd', 'c'],
        'c' => &['x', 'd', 'f', 'v'],
        'v' => &['c', 'f', 'g', 'b'],
        'b' => &['v', 'g', 'h', 'n'],
        'n' => &['b', 'h', 'j', 'm'],
        'm' => &['n', 'j', 'k'],
        _ => return None,
    };

    let pick = neighbors[rng.random_range(0..neighbors.len())];
    if ch.is_ascii_uppercase() {
        Some(pick.to_ascii_uppercase())
    } else {
        Some(pick)
    }
}

/// Samples a LogNormal inter-key interval scaled by bigram, space, digit/symbol, and attention multipliers.
pub fn inter_key_delay(
    prev: Option<char>,
    curr: char,
    pace: &PaceParams,
    attention_mult: f64,
    rng: &mut StdRng,
) -> Duration {
    let median = pace.typing_median_ms.max(10.0);
    let mu = median.ln();
    let base_ms = LogNormal::new(mu, LOG_NORMAL_SIGMA)
        .map(|dist| dist.sample(rng))
        .unwrap_or(median)
        .clamp(median * 0.4, median * 3.2);

    let mut mult = attention_mult;
    if let Some(p) = prev {
        if p.is_ascii_alphabetic() && curr.is_ascii_alphabetic() {
            let bigram = [
                p.to_ascii_lowercase() as u8,
                curr.to_ascii_lowercase() as u8,
            ];
            if COMMON_BIGRAMS.iter().any(|b| b.as_bytes() == bigram) {
                mult *= 0.78;
            }
        }
    }

    if curr == ' ' {
        mult *= 1.20;
    } else if curr.is_ascii_digit() || curr.is_ascii_uppercase() || curr.is_ascii_punctuation() {
        mult *= rng.random_range(1.35..=1.60);
    }

    Duration::from_millis((base_ms * mult).round().max(15.0) as u64)
}

/// Maps an ASCII character to a CDP-compatible [`KeySpec`].
pub fn key_spec_for_char(ch: char) -> KeySpec {
    if ch.is_ascii_lowercase() {
        let upper = ch.to_ascii_uppercase();
        return KeySpec {
            key: ch.to_string(),
            code: format!("Key{upper}"),
            text: Some(ch.to_string()),
            modifiers: 0,
            windows_virtual_key_code: Some(upper as i32),
        };
    }
    if ch.is_ascii_uppercase() {
        return KeySpec {
            key: ch.to_string(),
            code: format!("Key{ch}"),
            text: Some(ch.to_string()),
            modifiers: MOD_SHIFT,
            windows_virtual_key_code: Some(ch as i32),
        };
    }
    if ch.is_ascii_digit() {
        return KeySpec {
            key: ch.to_string(),
            code: format!("Digit{ch}"),
            text: Some(ch.to_string()),
            modifiers: 0,
            windows_virtual_key_code: Some(ch as i32),
        };
    }

    match ch {
        ' ' => KeySpec {
            key: " ".to_string(),
            code: "Space".to_string(),
            text: Some(" ".to_string()),
            modifiers: 0,
            windows_virtual_key_code: Some(32),
        },
        '\n' | '\r' => named_key_spec("Enter").expect("Enter key spec exists"),
        '\t' => named_key_spec("Tab").expect("Tab key spec exists"),
        '-' => punct_spec("-", "Minus", 0, 189),
        '_' => punct_spec("_", "Minus", MOD_SHIFT, 189),
        '=' => punct_spec("=", "Equal", 0, 187),
        '+' => punct_spec("+", "Equal", MOD_SHIFT, 187),
        '[' => punct_spec("[", "BracketLeft", 0, 219),
        '{' => punct_spec("{", "BracketLeft", MOD_SHIFT, 219),
        ']' => punct_spec("]", "BracketRight", 0, 221),
        '}' => punct_spec("}", "BracketRight", MOD_SHIFT, 221),
        '\\' => punct_spec("\\", "Backslash", 0, 220),
        '|' => punct_spec("|", "Backslash", MOD_SHIFT, 220),
        ';' => punct_spec(";", "Semicolon", 0, 186),
        ':' => punct_spec(":", "Semicolon", MOD_SHIFT, 186),
        '\'' => punct_spec("'", "Quote", 0, 222),
        '"' => punct_spec("\"", "Quote", MOD_SHIFT, 222),
        ',' => punct_spec(",", "Comma", 0, 188),
        '<' => punct_spec("<", "Comma", MOD_SHIFT, 188),
        '.' => punct_spec(".", "Period", 0, 190),
        '>' => punct_spec(">", "Period", MOD_SHIFT, 190),
        '/' => punct_spec("/", "Slash", 0, 191),
        '?' => punct_spec("?", "Slash", MOD_SHIFT, 191),
        '`' => punct_spec("`", "Backquote", 0, 192),
        '~' => punct_spec("~", "Backquote", MOD_SHIFT, 192),
        '!' => punct_spec("!", "Digit1", MOD_SHIFT, 49),
        '@' => punct_spec("@", "Digit2", MOD_SHIFT, 50),
        '#' => punct_spec("#", "Digit3", MOD_SHIFT, 51),
        '$' => punct_spec("$", "Digit4", MOD_SHIFT, 52),
        '%' => punct_spec("%", "Digit5", MOD_SHIFT, 53),
        '^' => punct_spec("^", "Digit6", MOD_SHIFT, 54),
        '&' => punct_spec("&", "Digit7", MOD_SHIFT, 55),
        '*' => punct_spec("*", "Digit8", MOD_SHIFT, 56),
        '(' => punct_spec("(", "Digit9", MOD_SHIFT, 57),
        ')' => punct_spec(")", "Digit0", MOD_SHIFT, 48),
        _ => KeySpec {
            key: ch.to_string(),
            code: String::new(),
            text: Some(ch.to_string()),
            modifiers: 0,
            windows_virtual_key_code: None,
        },
    }
}

fn punct_spec(key: &str, code: &str, modifiers: u32, vk: i32) -> KeySpec {
    KeySpec {
        key: key.to_string(),
        code: code.to_string(),
        text: Some(key.to_string()),
        modifiers,
        windows_virtual_key_code: Some(vk),
    }
}

fn named_key_spec(name: &str) -> Option<KeySpec> {
    let spec = match name.to_ascii_lowercase().as_str() {
        "enter" | "return" => KeySpec {
            key: "Enter".to_string(),
            code: "Enter".to_string(),
            text: Some("\r".to_string()),
            modifiers: 0,
            windows_virtual_key_code: Some(13),
        },
        "tab" => KeySpec {
            key: "Tab".to_string(),
            code: "Tab".to_string(),
            text: None,
            modifiers: 0,
            windows_virtual_key_code: Some(9),
        },
        "backspace" => KeySpec {
            key: "Backspace".to_string(),
            code: "Backspace".to_string(),
            text: None,
            modifiers: 0,
            windows_virtual_key_code: Some(8),
        },
        "delete" | "del" => KeySpec {
            key: "Delete".to_string(),
            code: "Delete".to_string(),
            text: None,
            modifiers: 0,
            windows_virtual_key_code: Some(46),
        },
        "escape" | "esc" => KeySpec {
            key: "Escape".to_string(),
            code: "Escape".to_string(),
            text: None,
            modifiers: 0,
            windows_virtual_key_code: Some(27),
        },
        "space" => KeySpec {
            key: " ".to_string(),
            code: "Space".to_string(),
            text: Some(" ".to_string()),
            modifiers: 0,
            windows_virtual_key_code: Some(32),
        },
        "arrowup" => arrow_or_nav("ArrowUp", 38),
        "arrowdown" => arrow_or_nav("ArrowDown", 40),
        "arrowleft" => arrow_or_nav("ArrowLeft", 37),
        "arrowright" => arrow_or_nav("ArrowRight", 39),
        "home" => arrow_or_nav("Home", 36),
        "end" => arrow_or_nav("End", 35),
        "pageup" => arrow_or_nav("PageUp", 33),
        "pagedown" => arrow_or_nav("PageDown", 34),
        "insert" => arrow_or_nav("Insert", 45),
        "f1" => fn_key("F1", 112),
        "f2" => fn_key("F2", 113),
        "f3" => fn_key("F3", 114),
        "f4" => fn_key("F4", 115),
        "f5" => fn_key("F5", 116),
        "f6" => fn_key("F6", 117),
        "f7" => fn_key("F7", 118),
        "f8" => fn_key("F8", 119),
        "f9" => fn_key("F9", 120),
        "f10" => fn_key("F10", 121),
        "f11" => fn_key("F11", 122),
        "f12" => fn_key("F12", 123),
        _ => return None,
    };
    Some(spec)
}

fn arrow_or_nav(name: &str, vk: i32) -> KeySpec {
    KeySpec {
        key: name.to_string(),
        code: name.to_string(),
        text: None,
        modifiers: 0,
        windows_virtual_key_code: Some(vk),
    }
}

fn fn_key(name: &str, vk: i32) -> KeySpec {
    KeySpec {
        key: name.to_string(),
        code: name.to_string(),
        text: None,
        modifiers: 0,
        windows_virtual_key_code: Some(vk),
    }
}

fn parse_modifier(token: &str) -> Option<(u32, KeySpec)> {
    match token.to_ascii_lowercase().as_str() {
        "control" | "ctrl" => Some((
            MOD_CTRL,
            KeySpec {
                key: "Control".to_string(),
                code: "ControlLeft".to_string(),
                text: None,
                modifiers: 0,
                windows_virtual_key_code: Some(17),
            },
        )),
        "meta" | "command" | "cmd" | "super" => Some((
            MOD_META,
            KeySpec {
                key: "Meta".to_string(),
                code: "MetaLeft".to_string(),
                text: None,
                modifiers: 0,
                windows_virtual_key_code: Some(91),
            },
        )),
        "alt" | "option" => Some((
            MOD_ALT,
            KeySpec {
                key: "Alt".to_string(),
                code: "AltLeft".to_string(),
                text: None,
                modifiers: 0,
                windows_virtual_key_code: Some(18),
            },
        )),
        "shift" => Some((
            MOD_SHIFT,
            KeySpec {
                key: "Shift".to_string(),
                code: "ShiftLeft".to_string(),
                text: None,
                modifiers: 0,
                windows_virtual_key_code: Some(16),
            },
        )),
        _ => None,
    }
}

/// Parses a key expression such as `"Enter"`, `"Control+a"`, `"Meta+Shift+k"`, or `"+"`.
pub fn parse_key_expr(key_expr: &str) -> Result<KeyChord, AppError> {
    let trimmed = key_expr.trim();
    if trimmed.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            "key expression cannot be empty",
        ));
    }

    let (mod_tokens, main_token): (Vec<&str>, &str) = if trimmed == "+" {
        (Vec::new(), "+")
    } else if let Some(prefix) = trimmed.strip_suffix("++") {
        let mods = if prefix.is_empty() {
            Vec::new()
        } else {
            prefix.split('+').map(str::trim).collect()
        };
        (mods, "+")
    } else {
        let parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
        let (last, init) = parts.split_last().expect("non-empty split");
        (init.to_vec(), *last)
    };

    if main_token.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!("invalid key expression {key_expr:?}"),
        ));
    }

    let mut modifiers = Vec::with_capacity(mod_tokens.len());
    let mut mod_mask = 0u32;
    for token in mod_tokens {
        let Some((bit, spec)) = parse_modifier(token) else {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!("unknown modifier {token:?} in key expression {key_expr:?}"),
            )
            .with_hint("Use Control, Meta, Alt, or Shift."));
        };
        if (mod_mask & bit) != 0 {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!("duplicate modifier {token:?} in key expression {key_expr:?}"),
            ));
        }
        mod_mask |= bit;
        modifiers.push((bit, spec));
    }

    let mut main_key = if let Some(named) = named_key_spec(main_token) {
        named
    } else {
        let mut chars = main_token.chars();
        match (chars.next(), chars.next()) {
            (Some(ch), None) if ch.is_ascii() => {
                if (mod_mask & MOD_SHIFT) != 0 && ch.is_ascii_lowercase() {
                    key_spec_for_char(ch.to_ascii_uppercase())
                } else {
                    key_spec_for_char(ch)
                }
            }
            _ => {
                return Err(AppError::new(
                    ErrorCode::InvalidArgs,
                    format!("unknown key {main_token:?} in key expression {key_expr:?}"),
                ));
            }
        }
    };

    let total_mods = mod_mask | main_key.modifiers;
    main_key.modifiers = total_mods;
    if (total_mods & (MOD_ALT | MOD_CTRL | MOD_META)) != 0 {
        main_key.text = None;
    }

    Ok(KeyChord {
        modifiers,
        main_key,
    })
}

async fn tap_key(
    driver: &dyn InputDriver,
    spec: &KeySpec,
    rng: &mut StdRng,
) -> Result<(), AppError> {
    driver.key_down(spec).await?;
    let hold = Duration::from_millis(rng.random_range(35..=95));
    driver.sleep(hold).await?;
    driver.key_up(spec).await?;
    Ok(())
}

/// Presses and releases a parsed key chord (modifiers down -> main down/up -> modifiers up in reverse).
pub async fn press_key_chord(
    driver: &dyn InputDriver,
    key_expr: &str,
    rng: &mut StdRng,
) -> Result<(), AppError> {
    let chord = parse_key_expr(key_expr)?;
    let mut active_mods = 0u32;

    for (bit, mod_spec) in &chord.modifiers {
        active_mods |= *bit;
        let mut down_spec = mod_spec.clone();
        down_spec.modifiers = active_mods;
        driver.key_down(&down_spec).await?;
        let gap = Duration::from_millis(rng.random_range(15..=40));
        driver.sleep(gap).await?;
    }

    tap_key(driver, &chord.main_key, rng).await?;

    for (bit, mod_spec) in chord.modifiers.iter().rev() {
        let gap = Duration::from_millis(rng.random_range(15..=40));
        driver.sleep(gap).await?;
        active_mods &= !*bit;
        let mut up_spec = mod_spec.clone();
        up_spec.modifiers = active_mods;
        driver.key_up(&up_spec).await?;
    }

    Ok(())
}

/// Conservatively estimates a typing timeout in milliseconds for `text` under `pace`
/// so long human-paced `fill`/`type` calls do not trip the default 30s command timeout.
pub fn estimate_typing_timeout_ms(text: &str, pace: PacePreset) -> u64 {
    let params = PaceParams::for_preset(pace);
    let idle_max_ms = params.idle_pause_ms.map_or(0, |(_, hi)| hi);
    let base_overhead_ms = 11_000_u64.saturating_add(idle_max_ms);
    let ms_per_ascii = match pace {
        PacePreset::Brisk => 250_u64,
        PacePreset::Natural => 380_u64,
        PacePreset::Careful => 520_u64,
    };
    let ms_per_non_ascii = 350_u64;

    let mut ascii_chars = 0_u64;
    let mut total_chars = 0_u64;
    for ch in text.chars() {
        total_chars += 1;
        if ch.is_ascii() {
            ascii_chars += 1;
        }
    }
    let non_ascii_chars = total_chars - ascii_chars;

    base_overhead_ms
        .saturating_add(ascii_chars.saturating_mul(ms_per_ascii))
        .saturating_add(non_ascii_chars.saturating_mul(ms_per_non_ascii))
}

/// Types mixed ASCII, newline/tab, and non-ASCII/CJK/emoji text with realistic pacing and optional typos.
pub async fn type_text(
    driver: &dyn InputDriver,
    text: &str,
    suppress_typos: bool,
    pace: &PaceParams,
    attention_mult: f64,
    rng: &mut StdRng,
) -> Result<(), AppError> {
    let chars: Vec<char> = text.chars().collect();
    let backspace = named_key_spec("Backspace").expect("Backspace key spec exists");
    let mut i = 0usize;
    let mut prev_char: Option<char> = None;

    while i < chars.len() {
        let ch = chars[i];

        if ch == '\r' || ch == '\n' {
            if prev_char.is_some() {
                let delay = inter_key_delay(prev_char, '\n', pace, attention_mult, rng);
                driver.sleep(delay).await?;
            }
            let enter = named_key_spec("Enter").expect("Enter key spec exists");
            tap_key(driver, &enter, rng).await?;
            if ch == '\r' && chars.get(i + 1) == Some(&'\n') {
                i += 1;
            }
            prev_char = Some('\n');
            i += 1;
            continue;
        }

        if ch == '\t' {
            if prev_char.is_some() {
                let delay = inter_key_delay(prev_char, '\t', pace, attention_mult, rng);
                driver.sleep(delay).await?;
            }
            let tab = named_key_spec("Tab").expect("Tab key spec exists");
            tap_key(driver, &tab, rng).await?;
            prev_char = Some('\t');
            i += 1;
            continue;
        }

        if ch.is_ascii() {
            if prev_char.is_some() {
                let delay = inter_key_delay(prev_char, ch, pace, attention_mult, rng);
                driver.sleep(delay).await?;
            }

            if !suppress_typos && ch.is_ascii_alphabetic() && rng.random_bool(pace.typo_rate) {
                if let Some(wrong_ch) = qwerty_neighbor(ch, rng) {
                    let wrong_spec = key_spec_for_char(wrong_ch);
                    tap_key(driver, &wrong_spec, rng).await?;
                    driver
                        .sleep(Duration::from_millis(rng.random_range(160..=320)))
                        .await?;
                    tap_key(driver, &backspace, rng).await?;
                    driver
                        .sleep(Duration::from_millis(rng.random_range(70..=150)))
                        .await?;
                }
            }

            let spec = key_spec_for_char(ch);
            tap_key(driver, &spec, rng).await?;
            prev_char = Some(ch);
            i += 1;
            continue;
        }

        // Contiguous non-ASCII run: send 1-4 Unicode scalar chunks via `insert_text`.
        let run_start = i;
        while i < chars.len() && !chars[i].is_ascii() {
            i += 1;
        }
        let mut cursor = run_start;
        while cursor < i {
            let chunk_len = rng.random_range(1..=4).min(i - cursor);
            let burst: String = chars[cursor..cursor + chunk_len].iter().collect();
            driver.insert_text(&burst).await?;
            prev_char = chars[cursor + chunk_len - 1].into();
            cursor += chunk_len;
            if cursor < chars.len() {
                driver
                    .sleep(Duration::from_millis(rng.random_range(180..=450)))
                    .await?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::config::PacePreset;
    use crate::error::ErrorCode;
    use crate::human::HumanEngine;
    use crate::human::driver::{MOD_CTRL, MOD_META, MOD_SHIFT, RecordedEvent, RecordingDriver};
    use crate::human::typing::parse_key_expr;

    #[tokio::test]
    async fn test_typing_reconstructs_exact_text_with_and_without_typos() {
        let sample = "The quick brown fox jumps over the lazy dog while carefully typing a long paragraph so that realistic adjacent keyboard errors happen naturally and get corrected cleanly via backspace every single time.";
        assert!(sample.len() >= 200);

        // With typos enabled
        let mut engine_typos = HumanEngine::new(PacePreset::Natural, 42);
        let driver_typos = RecordingDriver::new();
        engine_typos
            .type_text(&driver_typos, sample, false)
            .await
            .unwrap();

        let backspaces_with = driver_typos
            .events()
            .into_iter()
            .filter(|e| matches!(e, RecordedEvent::KeyDown(k) if k.key == "Backspace"))
            .count();
        assert!(
            backspaces_with >= 1,
            "expected at least one Backspace correction on 200-char ASCII paragraph"
        );
        assert_eq!(driver_typos.replay_text(), sample);

        // With typos suppressed
        let mut engine_clean = HumanEngine::new(PacePreset::Natural, 42);
        let driver_clean = RecordingDriver::new();
        engine_clean
            .type_text(&driver_clean, sample, true)
            .await
            .unwrap();

        let backspaces_without = driver_clean
            .events()
            .into_iter()
            .filter(|e| matches!(e, RecordedEvent::KeyDown(k) if k.key == "Backspace"))
            .count();
        assert_eq!(backspaces_without, 0);
        assert_eq!(driver_clean.replay_text(), sample);
    }

    #[tokio::test]
    async fn test_typing_mixed_ascii_cjk_emoji_and_newline() {
        let input = "Hello 世界 🚀\nLine 2";
        let mut engine = HumanEngine::new(PacePreset::Natural, 123);
        let driver = RecordingDriver::new();

        engine.type_text(&driver, input, false).await.unwrap();

        let events = driver.events();
        let insert_chunks: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                RecordedEvent::InsertText(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        let joined_inserts = insert_chunks.join("");
        assert!(joined_inserts.contains("世界"));
        assert!(joined_inserts.contains("🚀"));
        assert!(
            insert_chunks
                .iter()
                .all(|chunk| (1..=4).contains(&chunk.chars().count())),
            "expected insert_text bursts of 1..=4 chars, got {insert_chunks:?}"
        );

        assert!(
            events
                .iter()
                .any(|e| matches!(e, RecordedEvent::KeyDown(k) if k.key == "Enter")),
            "expected newline to be dispatched via Enter key"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, RecordedEvent::KeyDown(k) if k.text.as_deref() == Some("H"))),
            "expected ASCII characters to be dispatched via key_down/key_up"
        );
        assert_eq!(driver.replay_text(), input);
    }

    #[tokio::test]
    async fn test_press_key_chords_and_scroll_pulses() {
        let mut engine = HumanEngine::new(PacePreset::Natural, 42);
        let driver = RecordingDriver::new();

        engine.press_key(&driver, "Control+a").await.unwrap();

        let key_events: Vec<(bool, String, u32, Option<String>)> = driver
            .events()
            .into_iter()
            .filter_map(|e| match e {
                RecordedEvent::KeyDown(k) => Some((true, k.key, k.modifiers, k.text)),
                RecordedEvent::KeyUp(k) => Some((false, k.key, k.modifiers, k.text)),
                _ => None,
            })
            .collect();

        assert_eq!(key_events.len(), 4);
        assert_eq!(key_events[0], (true, "Control".to_string(), MOD_CTRL, None));
        assert_eq!(key_events[1], (true, "a".to_string(), MOD_CTRL, None));
        assert_eq!(key_events[2], (false, "a".to_string(), MOD_CTRL, None));
        assert_eq!(key_events[3], (false, "Control".to_string(), 0, None));

        engine.scroll_pulsed(&driver, 0.0, 900.0).await.unwrap();
        let wheel_dys: Vec<f64> = driver
            .events()
            .into_iter()
            .filter_map(|e| match e {
                RecordedEvent::MouseWheel { dy, .. } => Some(dy),
                _ => None,
            })
            .collect();
        assert!(wheel_dys.len() >= 5);
        let net_dy: f64 = wheel_dys.iter().sum();
        assert!(
            (800.0..=910.0).contains(&net_dy),
            "expected net dy near 900, got {net_dy}"
        );
    }

    #[tokio::test]
    async fn test_select_all_and_clear_and_key_expr_edge_cases() {
        let mut engine = HumanEngine::new(PacePreset::Natural, 7);
        let driver = RecordingDriver::new();
        engine.select_all_and_clear(&driver).await.unwrap();

        let expected_mod = if cfg!(target_os = "macos") {
            MOD_META
        } else {
            MOD_CTRL
        };
        let keys: Vec<(String, u32)> = driver
            .events()
            .into_iter()
            .filter_map(|e| match e {
                RecordedEvent::KeyDown(k) => Some((k.key, k.modifiers)),
                _ => None,
            })
            .collect();
        assert_eq!(keys.last(), Some(&("Backspace".to_string(), 0)));
        assert!(keys.iter().any(|(k, m)| k == "a" && *m == expected_mod));

        let plus = parse_key_expr("Control++").unwrap();
        assert_eq!(plus.main_key.key, "+");
        assert_eq!(plus.main_key.modifiers, MOD_CTRL | MOD_SHIFT);
        assert_eq!(plus.main_key.text, None);

        let shift_a = parse_key_expr("Shift+a").unwrap();
        assert_eq!(shift_a.main_key.key, "A");
        assert_eq!(shift_a.main_key.modifiers, MOD_SHIFT);
        assert_eq!(shift_a.main_key.text.as_deref(), Some("A"));

        assert_eq!(
            parse_key_expr("UnknownKey").unwrap_err().code,
            ErrorCode::InvalidArgs
        );
        assert_eq!(
            parse_key_expr("Bogus+a").unwrap_err().code,
            ErrorCode::InvalidArgs
        );
    }

    #[tokio::test]
    async fn test_estimate_typing_timeout_covers_simulated_typing() {
        use super::estimate_typing_timeout_ms;

        let mixed = "Generate a calm acoustic guitar melody in warm afternoon light, with gentle fingerpicking and natural room reverb. 温暖木吉他旋律，自然混响。";
        assert!(
            estimate_typing_timeout_ms(mixed, PacePreset::Brisk)
                < estimate_typing_timeout_ms(mixed, PacePreset::Natural)
        );
        assert!(
            estimate_typing_timeout_ms(mixed, PacePreset::Natural)
                < estimate_typing_timeout_ms(mixed, PacePreset::Careful)
        );

        let sample_150 = "A white ceramic coffee cup resting on a warm sunlit oak table beside a linen napkin, soft morning shadows, shallow depth of field, natural film grain.";
        assert!(sample_150.chars().count() >= 150);

        for pace in [PacePreset::Brisk, PacePreset::Natural, PacePreset::Careful] {
            let mut engine = HumanEngine::new(pace, 42);
            let driver = RecordingDriver::new();
            engine.type_text(&driver, sample_150, false).await.unwrap();
            let simulated_ms: u64 = driver
                .events()
                .into_iter()
                .filter_map(|e| match e {
                    RecordedEvent::Sleep(d) => Some(d.as_millis() as u64),
                    _ => None,
                })
                .sum();
            let estimated_ms = estimate_typing_timeout_ms(sample_150, pace);
            assert!(
                estimated_ms > simulated_ms,
                "expected estimate ({estimated_ms}ms) > simulated ({simulated_ms}ms) for {pace:?}"
            );
        }
    }
}
