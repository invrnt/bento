//! Port of `bento/adapters/repositories/pagination.py`.
//!
//! Offset cursors shared by the SQLite repositories, queue and search adapters. A cursor is the decimal offset of
//! the next page, as returned in `next_cursor`.

/// Return the offset a cursor encodes; a missing, malformed or negative cursor starts at 0.
pub fn decode_offset_cursor(cursor: Option<&str>) -> i64 {
    let Some(cursor) = cursor else {
        return 0;
    };
    // Python `int()` accepts surrounding whitespace, a sign and `_` digit separators.
    let cleaned: String = cursor.trim().chars().filter(|c| *c != '_').collect();
    cleaned.parse::<i64>().map(|value| value.max(0)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::decode_offset_cursor;

    #[test]
    fn cursors_decode_to_non_negative_offsets() {
        assert_eq!(decode_offset_cursor(None), 0);
        assert_eq!(decode_offset_cursor(Some("50")), 50);
        assert_eq!(decode_offset_cursor(Some(" 7 ")), 7);
        assert_eq!(decode_offset_cursor(Some("-3")), 0);
        assert_eq!(decode_offset_cursor(Some("abc")), 0);
    }
}
