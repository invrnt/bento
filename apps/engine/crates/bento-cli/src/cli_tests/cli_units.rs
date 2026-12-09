//! The parts not already covered by the unit tests of `errors.rs`,
//! `output.rs`, `i18n.rs`, `qr.rs`, `local_files.rs`, `profiles.rs`, `paths.rs` and `target.rs` (which port the rest
//! of that file test by test).

use serde_json::json;

use crate::errors::CliError;
use crate::i18n::Translator;
use crate::output::{Output, Streams};
use crate::qr::render_qr;

#[test]
fn human_errors_are_localized() {
    let (streams, _stdout, stderr) = Streams::captured("");
    let mut human = Output::with_streams(false, false, Translator::new("es"), streams);
    human.error(&CliError::from_json(
        "path_ambiguous",
        "m",
        json!({
            "path": "/Fotos",
            "candidates": [{"id": "folder_1", "kind": "folder", "path": "/Fotos", "created_at": null}],
        }),
        None,
    ));
    let text = stderr.contents();
    assert!(text.contains("Hay varios elementos"), "{text}");
    assert!(text.contains("id:folder_1"), "{text}");

    let (streams, _stdout, stderr) = Streams::captured("");
    let mut setup = Output::with_streams(false, false, Translator::new("en"), streams);
    setup.error(&CliError::from_json("no_vault", "m", json!({}), None));
    assert!(
        stderr.contents().contains("Next step: bento setup"),
        "{}",
        stderr.contents()
    );
}

#[test]
fn sha256_of_a_local_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("x.bin");
    std::fs::write(&file, b"hello").unwrap();
    assert_eq!(
        bento_domain::file_io::sha256_file(&file).unwrap(),
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
}

#[test]
fn qr_from_the_real_matrix_is_square() {
    let matrix = serde_json::to_value(bento_http::qr::qr_matrix("bento://join?v=1&c=K7Q2-MXR9-T4WA", false)).unwrap();
    let size = matrix["size"].as_u64().unwrap() as usize;
    let rendered = render_qr(Some(&matrix), false);
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(lines.len(), (size + 4 + 1) / 2);
    assert!(lines.iter().all(|line| line.chars().count() == size + 4));
}
