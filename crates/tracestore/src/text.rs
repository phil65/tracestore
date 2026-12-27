use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;

/// Case-insensitive search as Python's `a.casefold() in b.casefold()`.
pub(crate) struct Mentions {
    folded: String,
    ascii: bool,
}

impl Mentions {
    pub(crate) fn new(text: &str) -> Self {
        Self {
            folded: caseless::default_case_fold_str(text),
            ascii: text.is_ascii(),
        }
    }

    pub(crate) fn in_text(&self, text: &str) -> bool {
        if self.ascii && text.is_ascii() {
            let lower = text.to_ascii_lowercase();
            return memchr::memmem::find(lower.as_bytes(), self.folded.as_bytes()).is_some();
        }
        caseless::default_case_fold_str(text).contains(&self.folded)
    }
}

/// An ISO 8601 time; one without an offset is UTC.
pub(crate) fn timestamp(text: &str) -> Option<Timestamp> {
    text.parse::<Timestamp>().ok().or_else(|| {
        let local: DateTime = text.parse().ok()?;
        Some(local.to_zoned(TimeZone::UTC).ok()?.timestamp())
    })
}

const FORGIVING: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// Base64, also with line breaks or without its padding.
pub(crate) fn decode_base64(text: &str) -> Option<Vec<u8>> {
    FORGIVING.decode(text).ok().or_else(|| {
        let clean: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        FORGIVING.decode(clean).ok()
    })
}

/// The type of an image by its first bytes; PNG if unknown.
pub(crate) fn image_type(data: &[u8]) -> &'static str {
    match data {
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => "image/gif",
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => "image/webp",
        _ => "image/png",
    }
}

/// `line` with half surrogate pairs (`\ud83d` alone) replaced, which JSON parsers refuse.
/// Agents that cut texts off write them. Also settles keys that occur twice: the last counts.
pub(crate) fn repair_json(line: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(line).ok()?;
    let bytes = text.as_bytes();
    let unit = |at: usize| -> Option<u16> {
        let digits = bytes.get(at..at + 6)?.strip_prefix(b"\\u")?;
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        u16::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
    };
    let mut fixed = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while let Some(found) = memchr::memchr(b'\\', &bytes[at..]) {
        at += found;
        match unit(at) {
            Some(0xd800..=0xdbff) if matches!(unit(at + 6), Some(0xdc00..=0xdfff)) => at += 12,
            Some(0xd800..=0xdfff) => {
                fixed.push_str(&text[copied..at]);
                fixed.push_str("\\ufffd");
                at += 6;
                copied = at;
            }
            Some(_) => at += 6,
            None => at += 2, // another escape: `\\` hides what follows it
        }
        if at >= bytes.len() {
            break;
        }
    }
    fixed.push_str(&text[copied..]);
    let value: serde_json::Value = serde_json::from_str(&fixed).ok()?;
    serde_json::to_string(&value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairs_half_surrogates_only() {
        let line = br#"{"a":"x\ud83d","b":"\ud83d\ude00","c":"\\ud83d","d":"\ude00y"}"#;
        let fixed = repair_json(line).unwrap();
        let value: serde_json::Value = serde_json::from_str(&fixed).unwrap();
        assert_eq!(value["a"], "x\u{fffd}");
        assert_eq!(value["b"], "\u{1f600}");
        assert_eq!(value["c"], "\\ud83d");
        assert_eq!(value["d"], "\u{fffd}y");
        assert_eq!(repair_json(br#"{"a":"cut of"#), None);
        assert_eq!(repair_json(br#"{"a":"\"#), None);
    }

    #[test]
    fn mentions_folds_case() {
        assert!(Mentions::new("STRASSE").in_text("die Straße"));
        assert!(Mentions::new("error").in_text("An ERROR"));
        assert!(!Mentions::new("error").in_text("fine"));
    }

    #[test]
    fn times() {
        let utc = timestamp("2026-12-01T10:00:00.5Z").unwrap();
        assert_eq!(timestamp("2026-12-01T12:00:00.5+02:00"), Some(utc));
        assert_eq!(timestamp("2026-12-01T10:00:00.5"), Some(utc));
        assert_eq!(timestamp("yesterday"), None);
    }

    #[test]
    fn base64_forgives() {
        assert_eq!(decode_base64("aGk="), Some(b"hi".to_vec()));
        assert_eq!(decode_base64("aG\nk"), Some(b"hi".to_vec()));
        assert_eq!(decode_base64("a*"), None);
    }
}
