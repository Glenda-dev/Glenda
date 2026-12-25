use std::{env, path::PathBuf};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    let script = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("kernel.ld");
    println!("cargo:rerun-if-changed={}", script.display());
    println!(
        "cargo:rustc-link-arg-bin=glenda-kernel=-T{}",
        script.display()
    );
    println!("cargo:rustc-link-arg-bin=glenda-kernel=-zmax-page-size=4096");
    println!("cargo:rustc-link-arg-bin=glenda-kernel=--no-relax");
}
