//! Parsing the parts of a request the Worker acts on: the object key in the path and the `Range` header.

/// R2's longest object key, in bytes.
const MAX_KEY_LEN: usize = 1024;

/// Maps a URL path (`/chunks/ab/abcd…`) to an R2 object key (`chunks/ab/abcd…`).
///
/// Keys are restricted to `A-Z a-z 0-9 . _ -` in `/`-separated segments, with no empty, `.` or `..` segment.
/// That covers every key `hub-publish` writes (hex digests, product and version names) and needs no
/// percent-decoding, so one key has exactly one URL.
pub fn object_key(path: &str) -> Option<&str> {
    let key = path.strip_prefix('/')?;
    if key.is_empty() || key.len() > MAX_KEY_LEN {
        return None;
    }
    let segments_ok = key.split('/').all(|segment| {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    });
    segments_ok.then_some(key)
}

/// A single byte range, in the shapes R2's binding accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// `bytes=a-b`: `length` bytes from `offset`.
    Bounded { offset: u64, length: u64 },
    /// `bytes=a-`: from `offset` to the end.
    From { offset: u64 },
    /// `bytes=-n`: the last `length` bytes.
    Suffix { length: u64 },
}

/// The largest integer a JavaScript number holds exactly. R2 takes offsets and lengths as numbers, and its
/// objects are far smaller, so larger values are clamped to this: R2 then shortens a length to the object or
/// refuses an offset past the end, as it would the exact value.
pub const MAX_SAFE: u64 = (1 << 53) - 1;

/// Reads a `Range` header. Anything other than one well-formed byte range is ignored, and the whole object is
/// served, as RFC 9110 (section 14.2) allows: multiple ranges, other units, `a > b`, `-0`, overflow.
pub fn byte_range(header: Option<&str>) -> Option<ByteRange> {
    parse_byte_range(header).map(|range| match range {
        ByteRange::Bounded { offset, length } => ByteRange::Bounded {
            offset: offset.min(MAX_SAFE),
            length: length.min(MAX_SAFE),
        },
        ByteRange::From { offset } => ByteRange::From {
            offset: offset.min(MAX_SAFE),
        },
        ByteRange::Suffix { length } => ByteRange::Suffix {
            length: length.min(MAX_SAFE),
        },
    })
}

fn parse_byte_range(header: Option<&str>) -> Option<ByteRange> {
    let spec = header?.trim();
    let (unit, range) = spec.split_once('=')?;
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (first, last) = range.trim().split_once('-')?;
    let number = |s: &str| -> Option<u64> {
        // Digits only: `u64::from_str` would also accept a leading `+`.
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    match (first.is_empty(), last.is_empty()) {
        (true, false) => match number(last)? {
            0 => None,
            length => Some(ByteRange::Suffix { length }),
        },
        (false, true) => Some(ByteRange::From {
            offset: number(first)?,
        }),
        (false, false) => {
            let (offset, end) = (number(first)?, number(last)?);
            let length = end.checked_sub(offset)?.checked_add(1)?;
            Some(ByteRange::Bounded { offset, length })
        }
        (true, true) => None,
    }
}

/// What R2 reports it read for a ranged `get`: `offset` and `length`, or (in some runtimes) `suffix`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ServedRange {
    pub offset: Option<u64>,
    pub length: Option<u64>,
    pub suffix: Option<u64>,
}

impl ServedRange {
    /// The inclusive `(first, last)` byte positions R2 served, clamped to the object, or `None` when the range
    /// covers no byte.
    pub fn bounds(self, size: u64) -> Option<(u64, u64)> {
        let (first, length) = match (self.offset, self.length, self.suffix) {
            (_, _, Some(suffix)) => (size.saturating_sub(suffix), suffix.min(size)),
            (Some(offset), Some(length), None) => (offset, length),
            (Some(offset), None, None) => (offset, size.saturating_sub(offset)),
            (None, Some(length), None) => (0, length),
            (None, None, None) => return None,
        };
        let last = first.checked_add(length)?.min(size).checked_sub(1)?;
        (first <= last).then_some((first, last))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_keys() {
        assert_eq!(object_key("/chunks/ab/abc123"), Some("chunks/ab/abc123"));
        assert_eq!(object_key("/a"), Some("a"));
        assert_eq!(
            object_key("/hub-test-app/1.0.0_x64.release"),
            Some("hub-test-app/1.0.0_x64.release")
        );
        for bad in [
            "", "/", "chunks", "//a", "/a//b", "/a/", "/./a", "/a/../b", "/a/..", "/a%2Fb", "/a b",
            "/a\\b", "/a?b", "/ä",
        ] {
            assert_eq!(object_key(bad), None, "{bad:?}");
        }
        let long = format!("/{}", "a".repeat(1024));
        assert!(object_key(&long).is_some());
        let too_long = format!("/{}", "a".repeat(1025));
        assert!(object_key(&too_long).is_none());
    }

    #[test]
    fn ranges() {
        use ByteRange::*;
        let r = |h: &str| byte_range(Some(h));
        assert_eq!(
            r("bytes=0-0"),
            Some(Bounded {
                offset: 0,
                length: 1
            })
        );
        assert_eq!(
            r("bytes=100-199"),
            Some(Bounded {
                offset: 100,
                length: 100
            })
        );
        assert_eq!(r("Bytes = 5-"), Some(From { offset: 5 }));
        assert_eq!(r("bytes=-500"), Some(Suffix { length: 500 }));
        assert_eq!(
            r("bytes=0-18446744073709551614"),
            Some(Bounded {
                offset: 0,
                length: MAX_SAFE
            })
        );
        assert_eq!(
            r("bytes=18446744073709551614-"),
            Some(From { offset: MAX_SAFE })
        );
        assert_eq!(
            r("bytes=-18446744073709551615"),
            Some(Suffix { length: MAX_SAFE })
        );
        for ignored in [
            "",
            "bytes",
            "bytes=",
            "bytes=-",
            "bytes=-0",
            "bytes=5-4",
            "bytes=0-1,4-5",
            "items=0-1",
            "bytes=+1-2",
            "bytes=1-+2",
            "bytes=a-b",
            "bytes=0-18446744073709551615",
            "bytes=99999999999999999999-",
        ] {
            assert_eq!(r(ignored), None, "{ignored:?}");
        }
        assert_eq!(byte_range(None), None);
    }

    #[test]
    fn served_bounds() {
        let s = |offset, length, suffix| ServedRange {
            offset,
            length,
            suffix,
        };
        assert_eq!(s(Some(0), Some(1), None).bounds(10), Some((0, 0)));
        assert_eq!(s(Some(2), Some(100), None).bounds(10), Some((2, 9)));
        assert_eq!(s(Some(2), None, None).bounds(10), Some((2, 9)));
        assert_eq!(s(None, None, Some(3)).bounds(10), Some((7, 9)));
        assert_eq!(s(None, None, Some(30)).bounds(10), Some((0, 9)));
        assert_eq!(s(None, Some(4), None).bounds(10), Some((0, 3)));
        assert_eq!(s(Some(10), Some(1), None).bounds(10), None);
        assert_eq!(s(Some(0), Some(0), None).bounds(10), None);
        assert_eq!(s(None, None, None).bounds(10), None);
        assert_eq!(s(Some(u64::MAX), Some(2), None).bounds(10), None);
    }
}
