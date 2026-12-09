//! The `bento-ocr` command-line contract the engine's `RapidOCRAdapter` relies on:
//!
//! - `bento-ocr <image>` prints `{"lines": [{"text": "...", "confidence": 0.99}]}` and exits 0;
//! - a missing file prints `{"error": "file_not_found", "lines": []}` and exits 2;
//! - a file no allowlisted decoder identifies prints `{"error": "unsupported_image", "lines": []}` and exits
//!   `HELPER_UNSUPPORTED_EXIT_CODE` (3);
//! - `--check` loads the runtime and the models and prints `{"status": "ok"}`;
//! - no argument, `-h` or `--help` prints the usage to stderr and exits 0;
//! - any other failure (missing models or runtime, model error) is reported on stderr with exit code 1.

use std::io::Write;
use std::path::Path;

use anyhow::Result;
use bento_adapters::ocr::image_input::{HELPER_UNSUPPORTED_EXIT_CODE, load_ocr_image};

use crate::image_ops::BgrImage;
use crate::pipeline::{self, Line, Models};

pub const USAGE: &str = "usage: bento-ocr [--check | <image_path>]";
pub const FILE_NOT_FOUND_EXIT_CODE: i32 = 2;
pub const FAILURE_EXIT_CODE: i32 = 1;

/// `json.dumps({"lines": [...]}, ensure_ascii=False)`.
pub fn lines_json(lines: &[Line]) -> String {
    let items: Vec<String> = lines
        .iter()
        .map(|line| {
            format!(
                "{{\"text\": {}, \"confidence\": {}}}",
                serde_json::Value::String(line.text.clone()),
                serde_json::Value::from(line.confidence)
            )
        })
        .collect();
    format!("{{\"lines\": [{}]}}", items.join(", "))
}

/// Runs the command with `args` (without the program name). `load_models` is called only when OCR actually runs.
pub fn run(
    args: &[String],
    load_models: &mut dyn FnMut() -> Result<Box<dyn Models>>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(first) = args.first().filter(|arg| !matches!(arg.as_str(), "-h" | "--help")) else {
        let _ = writeln!(stderr, "{USAGE}");
        return 0;
    };
    if first == "--check" {
        return match load_models() {
            Ok(_) => {
                let _ = writeln!(stdout, "{{\"status\": \"ok\"}}");
                0
            }
            Err(error) => fail(stderr, &error),
        };
    }
    let path = Path::new(first);
    if !path.is_file() {
        let _ = writeln!(stdout, "{{\"error\": \"file_not_found\", \"lines\": []}}");
        return FILE_NOT_FOUND_EXIT_CODE;
    }
    let image = match load_ocr_image(path) {
        Ok(image) => image,
        Err(error) if error.code == "unsupported_media_type" => {
            let _ = writeln!(stdout, "{{\"error\": \"unsupported_image\", \"lines\": []}}");
            return HELPER_UNSUPPORTED_EXIT_CODE;
        }
        Err(error) => return fail(stderr, &anyhow::anyhow!("{}", error.message)),
    };
    let image = BgrImage::from_dynamic(&image);
    let result = load_models().and_then(|mut models| pipeline::run(models.as_mut(), &image));
    match result {
        Ok(lines) => {
            let _ = writeln!(stdout, "{}", lines_json(&lines));
            0
        }
        Err(error) => fail(stderr, &error),
    }
}

fn fail(stderr: &mut dyn Write, error: &anyhow::Error) -> i32 {
    let _ = writeln!(stderr, "bento-ocr: {error:#}");
    FAILURE_EXIT_CODE
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoText(Vec<String>);

    impl Models for NoText {
        fn detect(&mut self, _input: Vec<f32>, height: usize, width: usize) -> Result<Vec<f32>> {
            Ok(vec![0.0; height * width])
        }
        fn classify(&mut self, _input: Vec<f32>, count: usize) -> Result<Vec<f32>> {
            Ok([1.0, 0.0].repeat(count))
        }
        fn recognize(&mut self, _input: Vec<f32>, _count: usize, _width: usize) -> Result<(Vec<f32>, usize, usize)> {
            Ok((Vec::new(), 0, 0))
        }
        fn alphabet(&self) -> &[String] {
            &self.0
        }
    }

    fn invoke(args: &[&str], models_ok: bool) -> (i32, String, String, usize) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut loads = 0usize;
        let mut load = || -> Result<Box<dyn Models>> {
            loads += 1;
            if models_ok {
                Ok(Box::new(NoText(Vec::new())))
            } else {
                anyhow::bail!("OCR model PP-OCRv6_det_small.onnx not found")
            }
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&args, &mut load, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
            loads,
        )
    }

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bento-ocr-cli-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn usage_and_check() {
        let (code, out, err, loads) = invoke(&[], true);
        assert_eq!((code, out.as_str(), loads), (0, "", 0));
        assert!(err.contains("usage: bento-ocr"));
        assert_eq!(invoke(&["--help"], true).0, 0);
        let (code, out, _, _) = invoke(&["--check"], true);
        assert_eq!((code, out.trim()), (0, "{\"status\": \"ok\"}"));
        let (code, _, err, _) = invoke(&["--check"], false);
        assert_eq!(code, 1);
        assert!(err.contains("not found"));
    }

    #[test]
    fn missing_and_unsupported_files_use_their_exit_codes() {
        let (code, out, _, loads) = invoke(&["/nonexistent/scan.png"], true);
        assert_eq!(
            (code, out.trim(), loads),
            (2, "{\"error\": \"file_not_found\", \"lines\": []}", 0)
        );
        let dir = temp_dir();
        let psd = dir.join("layers.png");
        std::fs::write(&psd, b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00").unwrap();
        let (code, out, _, loads) = invoke(&[psd.to_str().unwrap()], true);
        assert_eq!(
            (code, out.trim(), loads),
            (3, "{\"error\": \"unsupported_image\", \"lines\": []}", 0)
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn images_print_lines_and_model_failures_exit_1() {
        let dir = temp_dir();
        let png = dir.join("blank.png");
        image::RgbImage::from_pixel(64, 64, image::Rgb([255, 255, 255]))
            .save(&png)
            .unwrap();
        let (code, out, _, loads) = invoke(&[png.to_str().unwrap()], true);
        assert_eq!((code, out.trim(), loads), (0, "{\"lines\": []}", 1));
        let (code, out, err, _) = invoke(&[png.to_str().unwrap()], false);
        assert_eq!((code, out.as_str()), (1, ""));
        assert!(err.starts_with("bento-ocr: "));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn json_matches_the_stored_format() {
        let lines = [
            Line {
                text: "Señal \"ñ\"".into(),
                confidence: 0.98765,
            },
            Line {
                text: "2026".into(),
                confidence: 1.0,
            },
        ];
        assert_eq!(
            lines_json(&lines),
            r#"{"lines": [{"text": "Señal \"ñ\"", "confidence": 0.98765}, {"text": "2026", "confidence": 1.0}]}"#
        );
        let parsed: serde_json::Value = serde_json::from_str(&lines_json(&lines)).unwrap();
        assert_eq!(parsed["lines"][0]["text"], "Señal \"ñ\"");
    }
}
