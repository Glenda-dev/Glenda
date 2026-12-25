fn main() {
    println!(
        "cargo:rustc-env=GLENDA_BUILD_HOST={}",
        std::env::var("HOST").unwrap()
    );
    println!("cargo:rerun-if-changed=build.rs");
}
