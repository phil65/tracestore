use std::io::Read;
use std::path::Path;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use caseless::Caseless as _;
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;

use crate::{Content, UrlKind};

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

    /// What is around the first place in `text`, on one line. None if it isn't in there.
    pub(crate) fn excerpt(&self, text: &str) -> Option<String> {
        const BEFORE: usize = 80;
        const AFTER: usize = 240;
        if !self.in_text(text) {
            return None;
        }
        // Folding changes how long a text is: where each character went
        let mut folded = String::with_capacity(text.len());
        let mut places = Vec::new();
        for (at, char) in text.char_indices() {
            places.push((folded.len(), at));
            folded.extend(std::iter::once(char).default_case_fold());
        }
        let found = folded.find(&self.folded)?;
        let place = places.partition_point(|(start, _)| *start <= found);
        let found = places.get(place.checked_sub(1)?)?.1;
        let start = text.floor_char_boundary(found.saturating_sub(BEFORE));
        let end = text.ceil_char_boundary((found + AFTER).min(text.len()));
        let words: Vec<&str> = text[start..end].split_whitespace().collect();
        let dots = |cut| if cut { "..." } else { "" };
        Some(format!(
            "{}{}{}",
            dots(start > 0),
            words.join(" "),
            dots(end < text.len())
        ))
    }
}

/// Tells which files can't have a text in one of their messages, without parsing them: looks
/// for the longest piece of it that every writer of JSON stores as it is, in any case.
///
/// What only Unicode calls the same letters (`ß` and `ss`, a ligature) isn't seen as such.
pub(crate) struct RawText(memchr::memmem::Finder<'static>);

impl RawText {
    /// None if there is no such piece that says enough.
    pub(crate) fn new(text: &str) -> Option<Self> {
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || b" -_.:".contains(&byte);
        let pieces = text.as_bytes().split(|byte| !plain(*byte));
        let piece = pieces.max_by_key(|piece| piece.len())?.to_ascii_lowercase();
        (piece.len() >= 3).then(|| Self(memchr::memmem::Finder::new(&piece).into_owned()))
    }

    /// Whether it is in there, or `also` is, all in lower case.
    pub(crate) fn is_in(&self, mut file: impl Read, also: Option<&str>) -> std::io::Result<bool> {
        const STEP: usize = 1 << 18;
        let also = also.map(memchr::memmem::Finder::new);
        let needles = || std::iter::once(&self.0).chain(&also);
        let overlap = needles().map(|it| it.needle().len()).max().unwrap_or(1) - 1;
        let mut buffer = vec![0; STEP + overlap];
        let mut kept = 0;
        loop {
            let read = match file.read(&mut buffer[kept..]) {
                Ok(0) => return Ok(false),
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            let end = kept + read;
            buffer[kept..end].make_ascii_lowercase();
            if needles().any(|needle| needle.find(&buffer[..end]).is_some()) {
                return Ok(true);
            }
            kept = overlap.min(end);
            buffer.copy_within(end - kept..end, 0);
        }
    }
}

/// An ISO 8601 time; one without an offset is UTC.
pub(crate) fn timestamp(text: &str) -> Option<Timestamp> {
    text.parse::<Timestamp>().ok().or_else(|| {
        let local: DateTime = text.parse().ok()?;
        Some(local.to_zoned(TimeZone::UTC).ok()?.timestamp())
    })
}

/// The lines of a file, blank ones left out.
pub(crate) fn lines(data: &[u8]) -> Vec<&[u8]> {
    let mut start = 0;
    memchr::memchr_iter(b'\n', data)
        .chain((!data.ends_with(b"\n")).then_some(data.len()))
        .filter_map(|end| {
            let line = data[start..end].trim_ascii();
            start = end + 1;
            (!line.is_empty()).then_some(line)
        })
        .collect()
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

/// The bytes of a `data:` URL, the URL itself if it is another one.
pub(crate) fn url_content(url: &str, kind: UrlKind, media_type: Option<&str>) -> Option<Content> {
    let Some(rest) = url.strip_prefix("data:") else {
        return (!url.is_empty()).then(|| Content::Url {
            kind,
            url: url.to_owned(),
            media_type: media_type.filter(|it| !it.is_empty()).map(str::to_owned),
        });
    };
    let (head, data) = rest.split_once(',')?;
    let head = head.strip_suffix(";base64")?;
    let media_type = head.split(';').next().unwrap_or_default();
    Some(Content::Binary {
        media_type: media_type.to_owned(),
        data: decode_base64(data)?,
    })
}

const TITLE_CHARS: usize = 60;

/// A prompt as a title: one line, shortened for display. None if there is nothing in it.
pub(crate) fn title(prompt: &str) -> Option<String> {
    let mut title = String::new();
    for word in prompt.split_whitespace() {
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
        if let Some((end, _)) = title.char_indices().nth(TITLE_CHARS) {
            title.truncate(end);
            title.push_str("...");
            break;
        }
    }
    (!title.is_empty()).then_some(title)
}

pub(crate) fn modified(path: &Path) -> Option<Timestamp> {
    Timestamp::try_from(path.metadata().ok()?.modified().ok()?).ok()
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
    fn excerpts() {
        let mentions = Mentions::new("strasse 5");
        let text = format!("{}\nin der STRAẞE 5\n{}", "ä".repeat(99), "x".repeat(999));
        let excerpt = mentions.excerpt(&text).unwrap();
        assert!(excerpt.starts_with("...ä") && excerpt.ends_with("x..."));
        assert!(excerpt.contains("ä in der STRAẞE 5 x"));
        assert_eq!(mentions.excerpt("Straße 5").unwrap(), "Straße 5");
        assert_eq!(mentions.excerpt("Weg 5"), None);
    }

    #[test]
    fn raw_text() {
        /// Gives a few bytes at a time.
        struct Slow<'a>(&'a [u8]);
        impl Read for Slow<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                let size = buffer.len().min(3);
                self.0.read(&mut buffer[..size])
            }
        }
        let raw = RawText::new("say \"Hello there\"!").unwrap();
        let is_in = |text: &str, also| raw.is_in(Slow(text.as_bytes()), also).unwrap();
        assert!(is_in(r#"{"text":"SAY \"hello THERE\"!"}"#, None));
        assert!(!is_in("hello  there", None));
        assert!(is_in("hello  there", Some("lo  t")));
        assert!(RawText::new("größe").is_none());
        assert!(RawText::new("").is_none());
    }

    #[test]
    fn urls() {
        let kind = UrlKind::Image;
        let content = url_content("data:image/png;base64,aGk=", kind, None).unwrap();
        let data = b"hi".to_vec();
        let media_type = "image/png".to_owned();
        let binary = Content::Binary {
            media_type: media_type.clone(),
            data,
        };
        assert_eq!(content, binary);
        let url = "https://example.org/a.png".to_owned();
        let content = url_content(&url, kind, Some(&media_type));
        let media_type = Some(media_type);
        assert_eq!(
            content,
            Some(Content::Url {
                kind,
                url,
                media_type
            })
        );
        assert_eq!(url_content("data:broken", kind, None), None);
    }

    #[test]
    fn titles() {
        assert_eq!(title(" a\n  b "), Some("a b".to_owned()));
        assert_eq!(title("\n"), None);
        assert_eq!(title(&"ä".repeat(70)).unwrap(), "ä".repeat(60) + "...");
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
