//! The `bento-pets` command line:
//!
//! - `--batch` loads the models once, then reads one image path per line on stdin and prints one line per path:
//!   `{"pets": <asset_index.pets field>}` (`bento_domain::people::PetsRecord`) or `{"error": "unreadable"}`;
//! - `bento-pets <image>` prints the `--batch` line of one image, but a missing or unreadable file is a failure;
//! - `--check` loads the runtime and the models and prints `{"status": "ok"}`;
//! - no argument, `-h` or `--help` prints the usage to stderr and exits 0; failures exit 1 with a message on stderr.

use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use bento_adapters::ocr::image_input::load_ocr_image;
use image::RgbImage;
use serde_json::{Value, json};

use super::{PetModels, analyze};
use crate::cli::{FAILURE_EXIT_CODE, answer_lines};

pub const USAGE: &str = "usage: bento-pets [--check | --batch | <image_path>]";

type Loader<'a> = &'a mut dyn FnMut() -> Result<Box<dyn PetModels>>;

pub fn run(
    args: &[String],
    load_models: Loader,
    stdin: &mut dyn BufRead,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(first) = args.first().filter(|arg| !matches!(arg.as_str(), "-h" | "--help")) else {
        let _ = writeln!(stderr, "{USAGE}");
        return 0;
    };
    let result = match first.as_str() {
        "--check" => load_models().map(|_| Some(json!({"status": "ok"}))),
        "--batch" => run_batch(stdin, load_models, stdout).map(|()| None),
        path => run_image(Path::new(path), load_models).map(Some),
    };
    match result {
        Ok(value) => {
            if let Some(value) = value {
                let _ = writeln!(stdout, "{value}");
            }
            0
        }
        Err(error) => {
            let _ = writeln!(stderr, "bento-pets: {error:#}");
            FAILURE_EXIT_CODE
        }
    }
}

/// The image in RGB, upright, through Bento's decoder allowlist (transparency is dropped, like the reference did).
fn load_image(path: &Path) -> Result<RgbImage> {
    let decoded = load_ocr_image(path).map_err(|error| anyhow!("{}: {}", path.display(), error.message))?;
    Ok(decoded.into_rgb8())
}

fn pets_line(models: &mut dyn PetModels, image: &RgbImage) -> Result<Value> {
    Ok(json!({"pets": analyze(models, image)?.to_field()}))
}

fn run_image(path: &Path, load_models: Loader) -> Result<Value> {
    if !path.is_file() {
        bail!("{} not found", path.display());
    }
    let image = load_image(path)?;
    let mut models = load_models()?;
    pets_line(models.as_mut(), &image)
}

fn run_batch(input: &mut dyn BufRead, load_models: Loader, stdout: &mut dyn Write) -> Result<()> {
    let mut models = load_models()?;
    answer_lines(input, stdout, |path| {
        let Ok(image) = load_image(path) else {
            return Ok(None);
        };
        pets_line(models.as_mut(), &image).map(Some)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pets::testing::FakePets;
    use bento_domain::people::{PETS_MODEL, PetKind, PetsRecord};

    fn invoke(args: &[&str], stdin: &str) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut load = || -> Result<Box<dyn PetModels>> {
            Ok(Box::new(FakePets {
                boxes: vec![(PetKind::Dog, [0.5, 0.5, 0.5, 0.5])],
                embedded: 0,
            }))
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&args, &mut load, &mut stdin.as_bytes(), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn usage_and_check() {
        let no_args: &[&str] = &[];
        for args in [no_args, &["--help"]] {
            let (code, out, err) = invoke(args, "");
            assert_eq!((code, out.as_str()), (0, ""));
            assert!(err.contains("usage: bento-pets"));
        }
        assert_eq!(invoke(&["--check"], "").1.trim(), r#"{"status":"ok"}"#);
    }

    #[test]
    fn failures_exit_1_with_a_message() {
        let (code, out, err) = invoke(&["/definitely/missing.jpg"], "");
        assert_eq!((code, out.as_str()), (FAILURE_EXIT_CODE, ""));
        assert!(err.contains("not found"));
        let mut load = || -> Result<Box<dyn PetModels>> { bail!("no models") };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            &["--batch".to_string()],
            &mut load,
            &mut "".as_bytes(),
            &mut out,
            &mut err,
        );
        assert_eq!((code, out.len()), (FAILURE_EXIT_CODE, 0));
        assert!(String::from_utf8(err).unwrap().contains("no models"));
    }

    #[test]
    fn answers_one_image_or_a_batch_with_records_the_engine_reads() {
        let dir = std::env::temp_dir().join(format!("bento-pets-batch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("dog.png");
        RgbImage::new(400, 300).save(&image).unwrap();
        let input = format!("{}\n\n{}\n", image.display(), dir.join("missing.png").display());
        let (batch_code, batch, _) = invoke(&["--batch"], &input);
        let (one_code, one, _) = invoke(&[image.to_str().unwrap()], "");
        std::fs::remove_dir_all(dir).unwrap();

        assert_eq!((batch_code, one_code), (0, 0));
        let lines: Vec<Value> = batch.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], serde_json::from_str::<Value>(&one).unwrap());
        assert_eq!(lines[1], json!({"error": "unreadable"}));
        let record = PetsRecord::from_field(&lines[0]["pets"]).unwrap();
        assert_eq!(record.model, PETS_MODEL);
        assert_eq!(record.items.len(), 1);
        assert_eq!(record.items[0].kind, PetKind::Dog);
        assert_eq!(record.items[0].bbox, [0.25, 0.25, 0.5, 0.5]);
    }
}
