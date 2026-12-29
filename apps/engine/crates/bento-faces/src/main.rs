//! `bento-faces`: see `bento_faces::cli`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut load = || -> anyhow::Result<Box<dyn bento_faces::FaceModels>> {
        Ok(Box::new(bento_faces::onnx::OnnxFaceModels::load_default()?))
    };
    let code = bento_faces::cli::run(&args, &mut load, &mut std::io::stdout(), &mut std::io::stderr());
    std::process::exit(code);
}
