//! Port of `bento/adapters/repositories/ids.py`.

/// `<prefix>_<uuid4 hex>`.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    #[test]
    fn ids_carry_the_prefix_and_32_hex_digits() {
        let id = super::new_id("job");
        assert!(id.starts_with("job_"));
        assert_eq!(id.len(), 4 + 32);
        assert!(id[4..].chars().all(|c| c.is_ascii_hexdigit()));
    }
}
