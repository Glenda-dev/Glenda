//! Compile the installed driver personalities from the same package files
//! xtask uses. The signed product still decides which roles are present.
use std::{collections::BTreeMap, env, fs, path::Path};

fn main() {
    let root = Path::new("../../drivers");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut drivers = BTreeMap::new();
    for family in fs::read_dir(root).expect("driver families") {
        let family = family.unwrap().path();
        if !family.is_dir() {
            continue;
        }
        for driver in fs::read_dir(family).expect("driver packages") {
            let path = driver.unwrap().path().join("Glenda.toml");
            if !path.is_file() {
                continue;
            }
            let text = fs::read_to_string(&path).expect("driver manifest");
            let manifest: toml::Table = toml::from_str(&text).expect("driver manifest syntax");
            let Some(spec) = manifest.get("driver") else {
                continue;
            };
            let Some(id) = spec.get("virtio-id") else {
                continue;
            };
            let id = u16::try_from(id.as_integer().expect("VirtIO id")).expect("VirtIO id");
            let name = manifest["package"]["name"].as_str().expect("package name");
            let mut mask = 0u8;
            for bus in spec["transports"].as_array().expect("VirtIO transports") {
                let bus = match bus.as_str() {
                    Some("mmio") => 1,
                    Some("pci") => 2,
                    _ => panic!("invalid transport in {}", path.display()),
                };
                assert_eq!(mask & bus, 0, "duplicate transport in {name}");
                mask |= bus;
            }
            assert!(id != 0 && mask != 0, "invalid personality in {name}");
            assert!(
                drivers.insert(name.to_owned(), (id, mask)).is_none(),
                "duplicate driver {name}"
            );
        }
    }
    let mut rows = String::from("&[\n");
    for (name, (id, transports)) in drivers {
        rows.push_str(&format!(
            "    Driver {{ name: {name:?}, id: {id}, transports: {transports} }},\n"
        ));
    }
    rows.push_str("]\n");
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("drivers.rs"),
        rows,
    )
    .unwrap();
}
