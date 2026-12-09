//! The exact cases of the byte range parser.

use super::{inline_disposition, parse_byte_range};

#[test]
fn parse_byte_range_cases() {
    for (header, expected) in [
        (None, None),
        (Some("bytes=0-0"), Some((0, 0))),
        (Some("bytes=0-99"), Some((0, 99))),
        (Some("bytes=10-"), Some((10, 99))),
        (Some("bytes=90-500"), Some((90, 99))),
        (Some("bytes=99-99"), Some((99, 99))),
        (Some("bytes=-10"), Some((90, 99))),
        (Some("bytes=-500"), Some((0, 99))),
        (Some(" bytes = 5 - 6 "), Some((5, 6))),
        (Some("items=0-5"), None),
        (Some("bytes=0-1,4-5"), None),
    ] {
        assert_eq!(parse_byte_range(header, 100).ok(), Some(expected), "{header:?}");
    }
}

#[test]
fn unsatisfiable_or_malformed_byte_ranges() {
    for header in [
        "bytes=100-",
        "bytes=150-200",
        "bytes=5-2",
        "bytes=-0",
        "bytes=abc",
        "bytes=-",
        "bytes=1-x",
        "bytes=--5",
    ] {
        assert!(parse_byte_range(Some(header), 100).is_err(), "{header}");
    }
}

#[test]
fn empty_files_cannot_satisfy_any_range() {
    assert!(parse_byte_range(Some("bytes=0-"), 0).is_err());
    assert!(parse_byte_range(Some("bytes=-1"), 0).is_err());
}

#[test]
fn inline_disposition_escapes_quotes_and_keeps_utf8_name() {
    let header = inline_disposition("fac\"tura; año.pdf");
    assert!(header.starts_with("inline; filename=\"fac_tura_ a_o.pdf\""), "{header}");
    assert!(
        header.contains("filename*=UTF-8''fac%22tura%3B%20a%C3%B1o.pdf"),
        "{header}"
    );
}
