//! What JavaScript did for the TypeScript build, where Rust differs: number to text,
//! `Math.round`, string lengths in UTF-16 units, `JSON.stringify` and `trim`. Answers
//! keep their exact text across the port.

use serde_json::Value;

/// `Math.round`: halves go up, also below zero (-2.5 → -2).
pub fn round(x: f64) -> f64 {
    if !x.is_finite() || x.fract() == 0.0 {
        return x;
    }
    let floor = x.floor();
    if x - floor >= 0.5 { floor + 1.0 } else { floor }
}

/// `String(x)` for a number: no `.0` on integers, exponents past 1e21 and below 1e-6.
pub fn num(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if x == 0.0 {
        return "0".into();
    }
    if x.abs() >= 1e21 || x.abs() < 1e-6 {
        let text = format!("{x:e}");
        return match text.split_once('e') {
            Some((mantissa, exp)) if !exp.starts_with('-') => format!("{mantissa}e+{exp}"),
            _ => text,
        };
    }
    format!("{x}")
}

/// A number as JSON the way `JSON.stringify` writes it: whole numbers without `.0`.
pub fn number(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9.0e15 {
        Value::from(x as i64)
    } else {
        Value::from(x)
    }
}

/// `s.length`: UTF-16 code units.
pub fn units(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// `JSON.stringify(s)` for a string.
pub fn quote(s: &str) -> String {
    Value::from(s).to_string()
}

/// `JSON.stringify(s.slice(0, n))`: a character cut in half leaves its first unit, which
/// JSON writes as an escape.
pub fn quote_start(s: &str, n: usize) -> String {
    let mut used = 0;
    for (at, c) in s.char_indices() {
        if used + c.len_utf16() > n {
            let mut quoted = quote(&s[..at]);
            if used < n {
                let mut pair = [0u16; 2];
                c.encode_utf16(&mut pair);
                quoted.insert_str(quoted.len() - 1, &format!("\\u{:04x}", pair[0]));
            }
            return quoted;
        }
        used += c.len_utf16();
    }
    quote(s)
}

/// The longest start of `s` within `n` UTF-16 units.
pub fn slice_units(s: &str, n: usize) -> &str {
    let mut used = 0;
    for (at, c) in s.char_indices() {
        used += c.len_utf16();
        if used > n {
            return &s[..at];
        }
    }
    s
}

/// JavaScript's `\s`: WhiteSpace and LineTerminator.
fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `s.trim()`.
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_space)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_and_prints_numbers_as_javascript_does() {
        assert_eq!(
            [
                round(62.5),
                round(-2.5),
                round(0.49999999999999994),
                round(1.4)
            ],
            [63.0, -2.0, 0.0, 1.0]
        );
        assert_eq!(num(8.0), "8");
        assert_eq!(num(12.5), "12.5");
        assert_eq!(num(-0.0), "0");
        assert_eq!(num(1e21), "1e+21");
        assert_eq!(num(1.5e-7), "1.5e-7");
        assert_eq!(number(7.0).to_string(), "7");
        assert_eq!(number(2.5).to_string(), "2.5");
    }

    #[test]
    fn measures_cuts_and_quotes_text_in_utf16_units() {
        assert_eq!(units("aé😀"), 4);
        assert_eq!(slice_units("ab😀c", 3), "ab");
        assert_eq!(quote("a\"b\n\u{1}"), r#""a\"b\n\u0001""#);
        assert_eq!(quote_start("ab😀c", 2), r#""ab""#);
        assert_eq!(quote_start("ab😀c", 3), r#""ab\ud83d""#);
        assert_eq!(quote_start("ab😀c", 4), r#""ab😀""#);
        assert_eq!(quote_start("abc", 9), r#""abc""#);
        assert_eq!(trim("\u{FEFF} x \u{2003}"), "x");
    }
}
