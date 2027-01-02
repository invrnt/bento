//! `bento-pets`: see `bento_faces::pets::cli`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut load = || -> anyhow::Result<Box<dyn bento_faces::pets::PetModels>> {
        Ok(Box::new(bento_faces::pets::onnx::OnnxPetModels::load_default()?))
    };
    let code = bento_faces::pets::cli::run(
        &args,
        &mut load,
        &mut std::io::stdin().lock(),
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    );
    std::process::exit(code);
}
