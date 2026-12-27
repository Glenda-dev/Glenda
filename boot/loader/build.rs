fn main() {
    // Ninja invokes Cargo for every loader build. Invalidate direct Cargo
    // builds too, including transitions from an explicit value to unset.
    println!("cargo:rerun-if-env-changed=GLENDA_BLK_MSIX");
    match std::env::var("GLENDA_BLK_MSIX").as_deref() {
        Ok("0" | "1" | "prefer") | Err(std::env::VarError::NotPresent) => {}
        _ => panic!("GLENDA_BLK_MSIX must be unset, 0, 1 or prefer"),
    }

    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("loongarch64") {
        let dir = env!("CARGO_MANIFEST_DIR");
        println!("cargo:rerun-if-changed=loongarch64.ld");
        for arg in [
            format!("-T{dir}/loongarch64.ld"),
            "-pie".into(),
            "-znotext".into(),
            "--no-relax".into(),
            "-zmax-page-size=4096".into(),
        ] {
            println!("cargo:rustc-link-arg-bin=glenda-loader={arg}");
        }
    } else if std::env::var("TARGET").as_deref() == Ok("riscv64imac-unknown-none-elf") {
        // GenFw converts the final ELF relocations into PE base relocations.
        let dir = env!("CARGO_MANIFEST_DIR");
        println!("cargo:rerun-if-changed=riscv64.ld");
        println!("cargo:rustc-link-arg-bin=glenda-loader=-T{dir}/riscv64.ld");
        println!("cargo:rustc-link-arg-bin=glenda-loader=--emit-relocs");
        println!("cargo:rustc-link-arg-bin=glenda-loader=--no-relax");
    } else if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("uefi") {
        // The ESP ships a standalone EFI executable. Keep the link time
        // and the build-directory-dependent PDB signature out of the image.
        println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
        let epoch = std::env::var_os("SOURCE_DATE_EPOCH")
            .map(|s| {
                s.to_str()
                    .and_then(|s| s.parse::<u32>().ok())
                    .expect("SOURCE_DATE_EPOCH must fit a PE timestamp")
            })
            .unwrap_or(946_684_800);
        println!("cargo:rustc-link-arg-bin=glenda-loader=/timestamp:{epoch}");
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            println!("cargo:rustc-link-arg-bin=glenda-loader=/debug:none");
        }
    }
}
