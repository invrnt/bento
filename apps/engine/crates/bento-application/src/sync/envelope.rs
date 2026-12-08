//! Port of `bento/application/sync/envelope.py`.
//!
//! Reads the public prefix of a sealed envelope (architecture § Envelope).

const PREFIX_SIZE: usize = 10;
const MAGIC: &[u8; 4] = b"BENV";

/// Key epoch carried by `"BENV" | version u8 | purpose u8 | epoch u32 BE | …`, or `None` if malformed.
pub fn envelope_epoch(envelope: &[u8]) -> Option<i64> {
    if envelope.len() < PREFIX_SIZE || &envelope[..4] != MAGIC {
        return None;
    }
    let epoch = u32::from_be_bytes([envelope[6], envelope[7], envelope[8], envelope[9]]);
    Some(i64::from(epoch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_epoch_reads_the_public_prefix() {
        let mut envelope = b"BENV".to_vec();
        envelope.extend_from_slice(&[1, 1]);
        envelope.extend_from_slice(&7u32.to_be_bytes());
        envelope.extend_from_slice(&[0u8; 12]);
        envelope.extend_from_slice(b"ciphertext");
        assert_eq!(envelope_epoch(&envelope), Some(7));
        let mut wrong = b"XXXX".to_vec();
        wrong.extend_from_slice(&envelope[4..]);
        assert_eq!(envelope_epoch(&wrong), None);
        assert_eq!(envelope_epoch(b"BENV"), None);
    }
}
