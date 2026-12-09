//! `bento-ocr <image>`: see `bento_ocr::cli`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut load =
        || -> anyhow::Result<Box<dyn bento_ocr::pipeline::Models>> { Ok(Box::new(bento_ocr::load_default_models()?)) };
    let code = bento_ocr::cli::run(&args, &mut load, &mut std::io::stdout(), &mut std::io::stderr());
    std::process::exit(code);
}
