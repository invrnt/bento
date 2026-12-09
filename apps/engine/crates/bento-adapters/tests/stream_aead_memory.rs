//! Streaming encryption keeps memory flat. This lives in its own test binary because peak RSS is process-wide: other
//! tests running in parallel in the same process would make the measurement meaningless.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::fs::File;

use bento_adapters::security::StreamingBlobCipher;
use bento_adapters::security::primitives::new_keyring;

fn peak_rss() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() * 1024
}

#[tokio::test]
async fn streams_a_large_file_in_constant_memory() {
    let size: u64 = 64 * 1024 * 1024 + 17;
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("sparse.bin");
    File::create(&source).unwrap().set_len(size).unwrap();
    let keyring = new_keyring("vlt_test".to_owned(), 1, BTreeMap::from([(1, vec![0x11; 32])])).unwrap();
    let cipher = StreamingBlobCipher::default();
    let before = peak_rss();
    let encrypted = directory.path().join("sparse.bnt2");
    cipher
        .encrypt_file(&source, &encrypted, &keyring, &cipher.new_params(&keyring))
        .await
        .unwrap();
    cipher
        .decrypt_file(&encrypted, &directory.path().join("sparse.out"), &keyring, None)
        .await
        .unwrap();
    // Buffering the file would add at least its 64 MiB to the peak; streaming adds a few segments.
    let grown = peak_rss() - before;
    assert!(grown < 48 * 1024 * 1024, "peak RSS grew by {grown}");
}
