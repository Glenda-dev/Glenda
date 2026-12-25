//! Exercise the generated value codecs in three separate host processes.
//! This does not exercise kernel transport, device DMA or a running Go service.
use glenda_idl::Catalog;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn run(dir: &Path, cmd: &str, args: &[&str], input: &[u8]) -> Vec<u8> {
    let mut child = Command::new(cmd)
        .current_dir(dir)
        .args(args)
        .env("GOWORK", "off")
        .env("GOPROXY", "off")
        .env("CGO_ENABLED", "0")
        .env("GOCACHE", dir.parent().unwrap().join("go-cache"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("failed to start {cmd}: {e}"));
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{cmd} {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn rust_to_cpp_to_go_values_round_trip() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let target = root.join("target/idl-interop");
    fs::create_dir_all(&target).unwrap();
    let temp = tempfile::tempdir_in(&target).unwrap();
    let dir = temp.path();
    let contracts = root.join("tests/contracts/testdata");
    let catalog = Catalog::load(root.join("interfaces")).unwrap();
    catalog.generate(dir).unwrap();
    for file in ["producer.rs", "relay.cpp", "consumer.go"] {
        fs::copy(contracts.join(file), dir.join(file)).unwrap();
    }
    fs::create_dir(dir.join("glendaidl")).unwrap();
    fs::rename(dir.join("bindings.go"), dir.join("glendaidl/bindings.go")).unwrap();
    fs::write(
        dir.join("go.mod"),
        "module example.test/interop\n\ngo 1.20\n",
    )
    .unwrap();
    run(
        dir,
        "rustc",
        &["--edition=2024", "-Adead_code", "producer.rs"],
        &[],
    );
    run(
        dir,
        "clang++",
        &[
            "-std=c++20",
            "-fno-exceptions",
            "-Wall",
            "-Werror",
            "relay.cpp",
            "-o",
            "relay",
        ],
        &[],
    );
    run(dir, "go", &["build", "-o", "consumer", "consumer.go"], &[]);
    let bytes = run(dir, "./producer", &[], &[]);
    let expected = [0, 32, 0, 0, 0, 0, 0, 0, 0, 16, 0, 0];
    assert_eq!(&bytes[..12], expected);
    let reply = run(dir, "./relay", &[], &bytes);
    assert_eq!(reply, [0, 0, 0, 0, 64, 0, 0, 0, 0, 16, 0, 0]);
    assert_eq!(run(dir, "./consumer", &[], &reply), expected);
}
