//! Port of `bento/domain/file_io.py`: streaming file helpers shared by every layer (standard library only).

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

/// Read size for streaming files: big enough to amortize syscalls, small enough to keep memory flat.
pub const IO_CHUNK_BYTES: usize = 1024 * 1024;

/// Hex SHA-256 of a file, read in [`IO_CHUNK_BYTES`] blocks.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    sha256_file_chunked(path, IO_CHUNK_BYTES)
}

/// Hex SHA-256 of a file, read in `chunk_bytes` blocks (Python `sha256_file(path, chunk_bytes=...)`).
pub fn sha256_file_chunked(path: &Path, chunk_bytes: usize) -> io::Result<String> {
    let mut handle = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; chunk_bytes.max(1)];
    loop {
        let read = match handle.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        digest.update(&buffer[..read]);
    }
    Ok(hex::encode(digest.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(size: usize) -> Vec<u8> {
        let mut data: Vec<u8> = (0..size / 256).flat_map(|_| 0_u8..=255).collect();
        data.extend(std::iter::repeat_n(b'x', size % 256));
        data
    }

    #[test]
    fn sha256_file_matches_across_chunk_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        for size in [0, 5, IO_CHUNK_BYTES, IO_CHUNK_BYTES + 3] {
            let bytes = data(size);
            let path = dir.path().join("blob.bin");
            std::fs::write(&path, &bytes).unwrap();
            let expected = hex::encode(Sha256::digest(&bytes));
            assert_eq!(sha256_file(&path).unwrap(), expected);
            assert_eq!(sha256_file_chunked(&path, 7).unwrap(), expected);
        }
    }

    #[test]
    fn sha256_file_known_vector() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hello.txt");
        std::fs::write(&path, b"hello").unwrap();
        assert_eq!(
            sha256_file(&path).unwrap(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }
}
