//! The `bento-faces` command line:
//!
//! - `bento-faces <image>` prints `{"faces": [{"box": [x, y, w, h], "score": s, "landmarks": [[x, y], …],
//!   "embedding": [128 floats]}]}`;
//! - `bento-faces --cluster <folder> [--threshold D] [--min-face PX]` analyzes every supported image under the
//!   folder and prints the people it found, largest first, with per-step timings; faces under `--min-face` pixels
//!   (default 32) are counted but neither embedded nor grouped;
//! - `--check` loads the runtime and the models and prints `{"status": "ok"}`;
//! - `--batch` loads the models once, then reads one image path per line on stdin and prints one line per path:
//!   `{"faces": <asset_index.faces field>}` (`bento_domain::people::FacesRecord`) or `{"error": "unreadable"}`;
//! - no argument, `-h` or `--help` prints the usage to stderr and exits 0; failures exit 1 with a message on stderr.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use bento_adapters::ocr::image_input::load_ocr_image;
use bento_domain::people::{DetectedFace, FACES_MODEL, FacesRecord, MAX_FACES_PER_ASSET, is_small_face};
use bento_ocr::image_ops::BgrImage;
use serde_json::{Value, json};

use crate::cluster::{DEFAULT_THRESHOLD, cluster};
use crate::detect::SCORE_THRESHOLD;
use crate::{FaceEmbedding, FaceModels, StepTimes, analyze, analyze_timed};

pub const USAGE: &str =
    "usage: bento-faces [--check | --batch | <image_path> | --cluster <folder> [--threshold D] [--min-face PX]]";
/// `--batch`: faces under this many pixels (shorter side) are left out; up to `MIN_GROUPED_FACE_PX` they are kept as
/// small.
pub const BATCH_MIN_FACE: f32 = 20.0;
pub const FAILURE_EXIT_CODE: i32 = 1;
/// Faces whose shorter side is under this many pixels are counted but not embedded or grouped by default.
pub const DEFAULT_MIN_FACE: f32 = 32.0;

type Loader<'a> = &'a mut dyn FnMut() -> Result<Box<dyn FaceModels>>;

pub fn run(args: &[String], load_models: Loader, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(first) = args.first().filter(|arg| !matches!(arg.as_str(), "-h" | "--help")) else {
        let _ = writeln!(stderr, "{USAGE}");
        return 0;
    };
    let result = match first.as_str() {
        "--check" => load_models().map(|_| json!({"status": "ok"})),
        "--batch" => {
            return match run_batch(&mut std::io::stdin().lock(), load_models, stdout) {
                Ok(()) => 0,
                Err(error) => {
                    let _ = writeln!(stderr, "bento-faces: {error:#}");
                    FAILURE_EXIT_CODE
                }
            };
        }
        "--cluster" => parse_cluster(&args[1..]).and_then(|options| run_cluster(&options, load_models)),
        path => run_image(Path::new(path), load_models),
    };
    match result {
        Ok(value) => {
            let _ = writeln!(stdout, "{value}");
            0
        }
        Err(error) => {
            let _ = writeln!(stderr, "bento-faces: {error:#}");
            FAILURE_EXIT_CODE
        }
    }
}

fn face_json(face: &FaceEmbedding, with_embedding: bool) -> Value {
    let round = |v: f32| (f64::from(v) * 10.0).round() / 10.0;
    let mut value = json!({
        "box": face.face.bbox.map(round),
        "score": (f64::from(face.face.score) * 1000.0).round() / 1000.0,
        "landmarks": face.face.landmarks.map(|p| p.map(round)),
    });
    if with_embedding {
        value["embedding"] = json!(face.embedding);
    }
    value
}

fn load_image(path: &Path) -> Result<BgrImage> {
    let decoded = load_ocr_image(path).map_err(|error| anyhow::anyhow!("{}: {}", path.display(), error.message))?;
    Ok(BgrImage::from_dynamic(&decoded))
}

fn run_image(path: &Path, load_models: Loader) -> Result<Value> {
    if !path.is_file() {
        bail!("{} not found", path.display());
    }
    let image = load_image(path)?;
    let mut models = load_models()?;
    let analysis = analyze(models.as_mut(), &image, SCORE_THRESHOLD, 0.0)?;
    Ok(json!({"faces": analysis.faces.iter().map(|f| face_json(f, true)).collect::<Vec<_>>()}))
}

/// The faces of one image as the engine stores them: boxes and landmarks as fractions of the image, the largest
/// `MAX_FACES_PER_ASSET` faces.
pub fn faces_record(analysis: &crate::Analysis, width: usize, height: usize) -> FacesRecord {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    let mut faces: Vec<&FaceEmbedding> = analysis.faces.iter().collect();
    faces.sort_by(|a, b| b.face.min_side().total_cmp(&a.face.min_side()));
    faces.truncate(MAX_FACES_PER_ASSET);
    let items = faces
        .into_iter()
        .map(|face| {
            let [x, y, bw, bh] = face.face.bbox;
            DetectedFace {
                bbox: [x / w, y / h, bw / w, bh / h],
                landmarks: face.face.landmarks.map(|[px, py]| [px / w, py / h]),
                score: face.face.score,
                sharpness: 0.0,
                small: is_small_face(face.face.min_side(), face.face.score),
                vector: face.embedding.clone(),
            }
        })
        .collect();
    FacesRecord {
        model: FACES_MODEL.to_string(),
        items,
    }
}

fn run_batch(input: &mut dyn BufRead, load_models: Loader, stdout: &mut dyn Write) -> Result<()> {
    let mut models = load_models()?;
    answer_lines(input, stdout, |path| {
        let Ok(image) = load_image(path) else {
            return Ok(None);
        };
        let analysis = analyze(models.as_mut(), &image, SCORE_THRESHOLD, BATCH_MIN_FACE)?;
        Ok(Some(
            json!({"faces": faces_record(&analysis, image.width, image.height).to_field()}),
        ))
    })
}

/// The `--batch` protocol of both helpers: one image path per input line, one flushed JSON line back per path, in
/// order; blank lines are skipped. `answer` returns `None` for an image it cannot decode.
pub(crate) fn answer_lines(
    input: &mut dyn BufRead,
    stdout: &mut dyn Write,
    mut answer: impl FnMut(&Path) -> Result<Option<Value>>,
) -> Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let path = Path::new(line.trim_end_matches(['\r', '\n']));
        if path.as_os_str().is_empty() {
            continue;
        }
        let value = answer(path)?.unwrap_or_else(|| json!({"error": "unreadable"}));
        writeln!(stdout, "{value}")?;
        stdout.flush()?;
    }
}

#[derive(Debug, PartialEq)]
struct ClusterOptions {
    folder: PathBuf,
    threshold: f32,
    min_face: f32,
}

fn parse_cluster(args: &[String]) -> Result<ClusterOptions> {
    let mut options = ClusterOptions {
        folder: PathBuf::new(),
        threshold: DEFAULT_THRESHOLD,
        min_face: DEFAULT_MIN_FACE,
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let mut number = |name: &str| -> Result<f32> {
            iter.next()
                .with_context(|| format!("{name} needs a value"))?
                .parse::<f32>()
                .with_context(|| format!("{name} needs a number"))
        };
        match arg.as_str() {
            "--threshold" => options.threshold = number("--threshold")?,
            "--min-face" => options.min_face = number("--min-face")?,
            folder if options.folder.as_os_str().is_empty() => options.folder = PathBuf::from(folder),
            other => bail!("unexpected argument {other}\n{USAGE}"),
        }
    }
    if options.folder.as_os_str().is_empty() {
        bail!("--cluster needs a folder\n{USAGE}");
    }
    Ok(options)
}

fn image_files(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).with_context(|| format!("cannot read {}", dir.display()))? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

fn run_cluster(options: &ClusterOptions, load_models: Loader) -> Result<Value> {
    let files = image_files(&options.folder)?;
    let mut models = load_models()?;
    let started = Instant::now();
    let (mut images, mut skipped) = (0usize, 0usize);
    let mut faces: Vec<(usize, FaceEmbedding)> = Vec::new();
    let mut small = 0usize;
    let mut times = StepTimes::default();
    let mut decode = std::time::Duration::ZERO;
    for (index, path) in files.iter().enumerate() {
        let decode_started = Instant::now();
        let Ok(image) = load_image(path) else {
            skipped += 1;
            continue;
        };
        decode += decode_started.elapsed();
        images += 1;
        let analysis = analyze_timed(models.as_mut(), &image, SCORE_THRESHOLD, options.min_face, &mut times)?;
        small += analysis.small.len();
        faces.extend(analysis.faces.into_iter().map(|face| (index, face)));
    }
    let analyze_ms = started.elapsed().as_millis();
    let started = Instant::now();
    let vectors: Vec<Vec<f32>> = faces.iter().map(|(_, f)| f.embedding.clone()).collect();
    let labels = cluster(&vectors, options.threshold);
    let cluster_ms = started.elapsed().as_millis();
    let groups = labels.iter().copied().max().map_or(0, |max| max + 1);
    let mut people: Vec<Vec<Value>> = vec![Vec::new(); groups];
    for ((index, face), label) in faces.iter().zip(&labels) {
        let mut value = face_json(face, false);
        value["file"] = json!(files[*index].display().to_string());
        people[*label].push(value);
    }
    people.sort_by_key(|faces| std::cmp::Reverse(faces.len()));
    Ok(json!({
        "images": images,
        "skipped_files": skipped,
        "faces": faces.len(),
        "small_faces": small,
        "people": people.len(),
        "groups": people.into_iter().map(|faces| json!({"faces": faces})).collect::<Vec<_>>(),
        "timing_ms": {
            "total_analyze": analyze_ms,
            "decode_images": decode.as_millis(),
            "detect": times.detect.as_millis(),
            "align_and_embed": times.embed.as_millis(),
            "cluster": cluster_ms,
        },
        "threshold": options.threshold,
        "min_face": options.min_face,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StrideOutput;

    /// A 64×48 grey PNG.
    const BLANK_PNG: &[u8] = include_bytes!("../tests/fixtures/blank.png");

    struct NoFaces;

    impl FaceModels for NoFaces {
        fn detect(&mut self, _input: Vec<f32>, _height: usize, _width: usize) -> Result<[StrideOutput; 3]> {
            Ok(Default::default())
        }
        fn embed(&mut self, _input: Vec<f32>, _count: usize) -> Result<Vec<f32>> {
            Ok(Vec::new())
        }
    }

    fn invoke(args: &[&str]) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut load = || -> Result<Box<dyn FaceModels>> { Ok(Box::new(NoFaces)) };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&args, &mut load, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn usage_and_check() {
        let (code, out, err) = invoke(&[]);
        assert_eq!((code, out.as_str()), (0, ""));
        assert!(err.contains("usage"));
        assert_eq!(invoke(&["--check"]).1.trim(), r#"{"status":"ok"}"#);
    }

    #[test]
    fn batch_answers_each_line_and_marks_unreadable_images() {
        let mut out = Vec::new();
        let mut load = || -> Result<Box<dyn FaceModels>> { Ok(Box::new(NoFaces)) };
        let dir = std::env::temp_dir().join(format!("bento-faces-batch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("blank.png");
        std::fs::write(&image, BLANK_PNG).unwrap();
        let input = format!("{}\n\n{}\n", image.display(), dir.join("missing.png").display());
        run_batch(&mut input.as_bytes(), &mut load, &mut out).unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["faces"]["model"], json!(FACES_MODEL));
        assert_eq!(lines[0]["faces"]["items"], json!([]));
        assert_eq!(lines[1], json!({"error": "unreadable"}));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn records_use_fractions_and_flag_small_faces() {
        let face = |side: f32, score: f32| FaceEmbedding {
            face: crate::detect::Face {
                bbox: [100.0, 50.0, side, side],
                landmarks: [[110.0, 60.0]; 5],
                score,
            },
            embedding: vec![0.0; crate::EMBEDDING_DIMS],
        };
        let analysis = crate::Analysis {
            faces: vec![face(30.0, 0.9), face(200.0, 0.95)],
            small: Vec::new(),
        };
        let record = faces_record(&analysis, 1000, 500);
        assert_eq!(record.items[0].bbox, [0.1, 0.1, 0.2, 0.4]);
        assert!(!record.items[0].small);
        assert!(record.items[1].small);
        assert_eq!(record.items[0].landmarks[0], [0.11, 0.12]);
    }

    #[test]
    fn missing_image_fails() {
        let (code, _, err) = invoke(&["/definitely/missing.jpg"]);
        assert_eq!(code, FAILURE_EXIT_CODE);
        assert!(err.contains("not found"));
    }

    #[test]
    fn parses_cluster_options() {
        let args: Vec<String> = ["photos", "--threshold", "0.5", "--min-face", "40"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            parse_cluster(&args).unwrap(),
            ClusterOptions {
                folder: PathBuf::from("photos"),
                threshold: 0.5,
                min_face: 40.0
            }
        );
        assert!(parse_cluster(&[]).is_err());
        assert!(parse_cluster(&["a".into(), "b".into()]).is_err());
        assert!(parse_cluster(&["a".into(), "--threshold".into()]).is_err());
    }

    #[test]
    fn clusters_an_empty_folder() {
        let dir = std::env::temp_dir().join(format!("bento-faces-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "not an image").unwrap();
        let (code, out, _) = invoke(&["--cluster", dir.to_str().unwrap()]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(code, 0);
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            (value["images"].as_u64(), value["skipped_files"].as_u64()),
            (Some(0), Some(1))
        );
        assert_eq!(value["people"].as_u64(), Some(0));
    }
}
