//! JavaScript semantics the Express BFF relied on (`String(x)`, `Number(text)`, `Math.round`, truthiness, `trim`,
//! UTF-16 lengths), so the answers stay the same byte for byte.

use serde_json::{Number, Value};
use unicode_normalization::UnicodeNormalization;

/// Largest integer a JavaScript number holds exactly.
pub const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// White space and line terminators removed by `String.prototype.trim`.
const fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

/// `text.trim()`.
#[must_use]
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// `text.length`: UTF-16 code units.
#[must_use]
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `Math.round(x)`: halves round up.
#[must_use]
pub fn round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// `String(x)` of a number.
#[must_use]
pub fn number_text(x: f64) -> String {
    if x.is_nan() {
        "NaN".to_owned()
    } else if x.is_infinite() {
        if x > 0.0 { "Infinity" } else { "-Infinity" }.to_owned()
    } else if x == 0.0 {
        "0".to_owned()
    } else {
        format!("{x}")
    }
}

/// A JSON number as JavaScript writes it: an integral value without a fraction.
#[must_use]
pub fn number(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() <= MAX_SAFE_INTEGER {
        #[allow(clippy::cast_possible_truncation)]
        let integer = x as i64;
        Value::from(integer)
    } else {
        Number::from_f64(x).map_or(Value::Null, Value::Number)
    }
}

/// `String(value)`, `undefined` for an absent one.
#[must_use]
pub fn string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(n)) => n
            .as_i64()
            .map(|i| i.to_string())
            .or_else(|| n.as_u64().map(|u| u.to_string()))
            .unwrap_or_else(|| number_text(n.as_f64().unwrap_or(f64::NAN))),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// `Boolean(value)`.
#[must_use]
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// The value when it is a JSON number (`typeof value === 'number'`).
#[must_use]
pub fn as_number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

/// `text.normalize('NFD')` without combining accents, lower-cased and trimmed.
#[must_use]
pub fn normalize(text: &str) -> String {
    let stripped: String = text
        .nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect();
    trim(&stripped.to_lowercase()).to_owned()
}

fn digits_in(text: &str, radix: u32) -> Option<f64> {
    if text.is_empty() || !text.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    Some(text.chars().fold(0.0, |total, c| {
        total * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
    }))
}

/// Whether `text` is a `StrDecimalLiteral` without its sign: `12`, `1.`, `.5`, `2e3`, `Infinity`.
fn is_decimal_literal(text: &str) -> bool {
    if text == "Infinity" {
        return true;
    }
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(index) => (&text[..index], Some(&text[index + 1..])),
        None => (text, None),
    };
    let (whole, fraction) = match mantissa.find('.') {
        Some(index) => (&mantissa[..index], Some(&mantissa[index + 1..])),
        None => (mantissa, None),
    };
    let all_digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = all_digits(whole)
        && fraction.is_none_or(all_digits)
        && !(whole.is_empty() && fraction.is_none_or(str::is_empty));
    let exponent_ok = exponent.is_none_or(|exp| {
        let digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        !digits.is_empty() && all_digits(digits)
    });
    mantissa_ok && exponent_ok
}

/// `Number(text)`.
#[must_use]
pub fn number_of_text(text: &str) -> f64 {
    let text = trim(text);
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if text.len() > 2 && text[..2].eq_ignore_ascii_case(prefix) {
            return digits_in(&text[2..], radix).unwrap_or(f64::NAN);
        }
    }
    let (negative, unsigned) = match text.as_bytes()[0] {
        b'+' => (false, &text[1..]),
        b'-' => (true, &text[1..]),
        _ => (false, text),
    };
    if !is_decimal_literal(unsigned) {
        return f64::NAN;
    }
    let magnitude = if unsigned == "Infinity" {
        f64::INFINITY
    } else {
        unsigned.parse::<f64>().unwrap_or(f64::NAN)
    };
    if negative {
        -magnitude
    } else {
        magnitude
    }
}

/// `Number(value)` of a query value (a string, or an array of strings for a repeated key).
#[must_use]
pub fn number_of(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Null => 0.0,
        Value::Object(_) => f64::NAN,
        other => number_of_text(&string(Some(other))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn number_of_text_follows_javascript() {
        for (text, expected) in [
            ("", 0.0),
            ("  ", 0.0),
            (" 2020\n", 2020.0),
            ("+2020", 2020.0),
            ("0x7e4", 2020.0),
            ("0b11", 3.0),
            ("0o17", 15.0),
            ("2e3", 2000.0),
            (".5e4", 5000.0),
            ("2020.", 2020.0),
            ("-1.5", -1.5),
        ] {
            assert!(
                (number_of_text(text) - expected).abs() < f64::EPSILON,
                "{text}"
            );
        }
        for text in [
            "soon", "1_000", "-0x10", "inf", "nan", "infinity", "1e", ".", "e5", "1.2.3",
        ] {
            assert!(number_of_text(text).is_nan(), "{text}");
        }
        assert_eq!(number_of_text("-Infinity"), f64::NEG_INFINITY);
        assert_eq!(number_of(&json!(["2020"])), 2020.0);
        assert_eq!(number_of(&json!([])), 0.0);
        assert!(number_of(&json!(["1", "2"])).is_nan());
    }

    #[test]
    fn string_and_truthiness_follow_javascript() {
        assert_eq!(string(Some(&json!(4))), "4");
        assert_eq!(string(Some(&json!(4.0))), "4");
        assert_eq!(string(Some(&json!(4.5))), "4.5");
        assert_eq!(string(Some(&json!("x"))), "x");
        assert_eq!(string(None), "undefined");
        assert_eq!(string(Some(&json!(null))), "null");
        assert_eq!(string(Some(&json!([1, null, "a"]))), "1,,a");
        assert_eq!(string(Some(&json!({}))), "[object Object]");
        assert_eq!(string(Some(&json!(true))), "true");
        assert!(!truthy(Some(&json!(0))));
        assert!(!truthy(Some(&json!(""))));
        assert!(truthy(Some(&json!([]))));
        assert_eq!(number(4.0), json!(4));
        assert_eq!(number(4.5), json!(4.5));
        assert_eq!(number_text(-0.0), "0");
        assert_eq!(number_text(f64::NEG_INFINITY), "-Infinity");
        assert!((round(42.5) - 43.0).abs() < f64::EPSILON);
        assert_eq!(normalize("  Écoute "), "ecoute");
        assert_eq!(trim("\u{feff} a \u{a0}"), "a");
        assert_eq!(utf16_len("😀"), 2);
    }
}
