//! Runs the real models on `scripts/fixtures/ocr-smoke.png`. Ignored by default; needs `BENTO_OCR_MODELS_DIR`
//! (the three `.onnx` files) and the ONNX Runtime library in that directory or at `BENTO_OCR_ONNXRUNTIME`:
//!
//! ```sh
//! BENTO_OCR_MODELS_DIR=/path/to/models cargo test -p bento-ocr --test real_models -- --ignored
//! ```

use std::path::PathBuf;

#[test]
#[ignore = "needs the OCR models and ONNX Runtime (BENTO_OCR_MODELS_DIR)"]
fn reads_the_smoke_fixture() {
    if std::env::var_os(bento_ocr::onnx::MODELS_DIR_ENV).is_none() {
        panic!(
            "set {} to the directory holding the models",
            bento_ocr::onnx::MODELS_DIR_ENV
        );
    }
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../scripts/fixtures/ocr-smoke.png");
    let mut models = bento_ocr::load_default_models().expect("models load");
    let lines = bento_ocr::read_image(&mut models, &fixture).expect("OCR runs");
    let text: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
    eprintln!("ocr-smoke.png: {}", bento_ocr::cli::lines_json(&lines));
    assert!(text.join(" ").contains("BENTO OCR"), "{text:?}");
    assert!(lines.iter().all(|line| line.confidence >= 0.5));
}
