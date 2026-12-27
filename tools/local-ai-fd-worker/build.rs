use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=NAGI_LOCAL_AI_NATIVE_DIR");
    let dir = PathBuf::from(
        env::var_os("NAGI_LOCAL_AI_NATIVE_DIR")
            .expect("point NAGI_LOCAL_AI_NATIVE_DIR at the pinned native worker archives"),
    );
    assert!(
        dir.is_absolute(),
        "native archive directory must be absolute"
    );
    for name in [
        "nagi_llama_bridge",
        "llama",
        "ggml",
        "ggml-cpu",
        "ggml-base",
    ] {
        let archive = dir.join(format!("lib{name}.a"));
        assert!(
            archive.is_file(),
            "missing native archive: {}",
            archive.display()
        );
        println!("cargo:rerun-if-changed={}", archive.display());
    }
    println!("cargo:rerun-if-changed=native/bridge.cpp");
    println!("cargo:rustc-link-search=native={}", dir.display());
    for name in [
        "nagi_llama_bridge",
        "llama",
        "ggml",
        "ggml-cpu",
        "ggml-base",
    ] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-lib=dylib=c++");
    }
}
