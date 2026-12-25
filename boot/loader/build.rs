fn main() {
    if std::env::var("TARGET").as_deref() == Ok("riscv64imac-unknown-none-elf") {
        // GenFw converts the final ELF relocations into PE base relocations.
        let dir = env!("CARGO_MANIFEST_DIR");
        println!("cargo:rerun-if-changed=riscv64.ld");
        println!("cargo:rustc-link-arg-bin=glenda-loader=-T{dir}/riscv64.ld");
        println!("cargo:rustc-link-arg-bin=glenda-loader=--emit-relocs");
        println!("cargo:rustc-link-arg-bin=glenda-loader=--no-relax");
    }
}
