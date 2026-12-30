//! Links the static llama.cpp libraries from `BENTO_LLAMA_DIR_<target>` (one per Rust target, `-` as `_`, for
//! multi-ABI cargo-ndk builds) or `BENTO_LLAMA_DIR` (scripts/build-llama-embed.sh) and the C shim.
//! Without it the crate builds a stub whose `Embedder::load` reports `Unavailable`: desktop, the CLI and host
//! test builds never compile llama.cpp (they use llama-server).

use std::env;
use std::path::PathBuf;

fn main() {
    let target = env::var("TARGET").unwrap_or_default().replace('-', "_");
    let per_target = format!("BENTO_LLAMA_DIR_{target}");
    println!("cargo:rerun-if-env-changed={per_target}");
    println!("cargo:rerun-if-env-changed=BENTO_LLAMA_DIR");
    println!("cargo:rerun-if-changed=shim/bento_llama.cpp");
    println!("cargo::rustc-check-cfg=cfg(bento_llama)");
    let Some(dir) = [per_target.as_str(), "BENTO_LLAMA_DIR"]
        .iter()
        .find_map(|name| env::var_os(name).filter(|dir| !dir.is_empty()))
    else {
        return;
    };
    let dir = PathBuf::from(dir);
    let include = dir.join("include");
    let lib = dir.join("lib");
    for required in [include.join("llama.h"), lib.join("libllama.a")] {
        assert!(
            required.is_file(),
            "BENTO_LLAMA_DIR is set but {} is missing (run scripts/build-llama-embed.sh)",
            required.display()
        );
    }
    println!("cargo:rerun-if-changed={}", lib.join("libllama.a").display());

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .include(&include)
        .file("shim/bento_llama.cpp")
        .warnings(false);
    if target_os == "android" {
        build.cpp_link_stdlib("c++_static");
    }
    build.compile("bento_llama_shim");

    println!("cargo:rustc-link-search=native={}", lib.display());
    for name in ["llama", "ggml", "ggml-cpu", "ggml-base"] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    if target_os == "android" {
        println!("cargo:rustc-link-lib=static=c++_static");
        println!("cargo:rustc-link-lib=static=c++abi");
        println!("cargo:rustc-link-lib=dylib=log");
    } else if target_os == "macos" {
        println!("cargo:rustc-link-lib=dylib=c++");
    } else {
        println!("cargo:rustc-link-lib=dylib=stdc++");
    }
    println!("cargo:rustc-link-lib=dylib=m");
    println!("cargo:rustc-cfg=bento_llama");
}
