//! Independent checks against the frozen prose and the released source inputs.
//! These are static contract tests. They never mark a target syscall as tested.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use glenda_idl::{Catalog, Method, Retry, Type};
use sha2::{Digest, Sha256};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn catalog() -> Catalog {
    Catalog::load(root().join("interfaces")).unwrap()
}

fn cells(line: &str) -> Vec<&str> {
    line.trim_matches('|').split('|').map(str::trim).collect()
}

#[test]
fn frozen_inputs_and_reviewed_contracts_agree() {
    let dir = root().join("docs/design");
    let index = fs::read_to_string(dir.join("README.md")).unwrap();
    let mut files = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".md") && name != "README.md")
        .collect::<BTreeSet<_>>();
    assert_eq!(files.len(), 24);
    for row in index.lines().map(cells) {
        if row.len() == 2 && row[0].ends_with(".md`") {
            let name = row[0].trim_matches('`');
            let actual = Sha256::digest(fs::read(dir.join(name)).unwrap());
            assert_eq!(format!("{actual:x}"), row[1].trim_matches('`'), "{name}");
            assert!(
                files.remove(name),
                "duplicate or unknown frozen document {name}"
            );
        }
    }
    assert!(files.is_empty(), "documents missing checksums: {files:?}");
    let catalog = catalog();
    catalog.verify_snapshots(root().join("interfaces")).unwrap();
    for sample in include_str!("../../docs/design/IDL_V1.md")
        .split("```text\n")
        .skip(1)
    {
        let text = sample.split_once("```").unwrap().0;
        for (id, lib) in Catalog::compile([text]).unwrap().libraries {
            assert_eq!(lib.digest, catalog.libraries[&id].digest, "{id}");
        }
    }
}

#[test]
fn core_abi_one_matches_all_method_numbers_names_and_parameters() {
    let mut expected = BTreeMap::new();
    for row in include_str!("../../docs/design/RUST_VERIFIED_CORE_V1.md")
        .lines()
        .map(cells)
    {
        // Four shape/map methods append a revision-10 flag note after
        // the normal table row. Keep the signature columns unchanged.
        if row.len() >= 5
            && row[0].len() == 4
            && let Ok(id) = u16::from_str_radix(row[0], 16)
        {
            if matches!(id, 0x101 | 0x102 | 0x304 | 0x307) {
                assert_eq!(row.len(), 6);
                assert!(row[5].contains("F=1") && row[5].contains("§23."));
            } else {
                assert_eq!(row.len(), 5);
            }
            let name = row[1].split_whitespace().next().unwrap();
            let params = if row[2] == "—" { "-" } else { row[2] };
            assert!(expected.insert(id, (name, params)).is_none());
        }
    }
    assert_eq!(expected.len(), 147);
    for line in include_str!("../../interfaces/core/methods.tsv")
        .lines()
        .skip(1)
    {
        let values: Vec<_> = line.split('\t').collect();
        assert_eq!(values.len(), 3);
        let id = u16::from_str_radix(values[0], 16).unwrap();
        assert_eq!(
            expected.remove(&id),
            Some((values[1], values[2])),
            "{id:#06x}"
        );
    }
    assert!(expected.is_empty());
}

fn scalar(ty: &Type) -> &str {
    match ty {
        Type::Scalar(s) => s,
        Type::Empty => "()",
        _ => panic!("unexpected Unix type {ty:?}"),
    }
}

fn signature(id: u32, method: &Method) -> String {
    assert_eq!(method.retry, Retry::Never);
    let params = method
        .params
        .iter()
        .map(|p| format!("{} {}", p.name, scalar(&p.ty)))
        .collect::<Vec<_>>()
        .join(", ");
    let error = method.errors.as_ref().unwrap().rsplit('.').next().unwrap();
    format!(
        "`{id} {}({params}) -> {} ! {error}`",
        method.name,
        scalar(&method.result)
    )
}

fn unix_contracts() -> BTreeMap<&'static str, &'static str> {
    let catalog = catalog();
    let mut methods = BTreeMap::new();
    for (key, name) in [
        ("P", "Process"),
        ("F", "Files"),
        ("W", "Wait"),
        ("N", "Socket"),
        ("T", "Terminal"),
        ("M", "Memory"),
        ("C", "Clock"),
        ("X", "LinuxExt"),
    ] {
        let library = if key == "X" { "linux" } else { "unix" };
        let protocol = catalog
            .protocol(&format!("glenda.{library}.{name}@1.0.0"))
            .unwrap();
        if key != "X" {
            assert_eq!(
                protocol.rights["all"],
                protocol.methods.keys().copied().collect::<Vec<_>>()
            );
        }
        let reserved: &[u32] = match key {
            "P" => &[27],
            "F" => &[13, 45, 46, 48],
            _ => &[],
        };
        assert_eq!(protocol.reserved, reserved.iter().copied().collect());
        for (&number, method) in &protocol.methods {
            methods.insert(
                format!("{key}{number}"),
                (signature(number, method), method.request_bytes),
            );
        }
    }
    assert_eq!(
        methods.keys().filter(|key| key.starts_with('X')).count(),
        20
    );
    assert_eq!(methods.len(), 195);
    let mut sources = BTreeMap::new();
    for row in include_str!("../../docs/design/UNIX_PROTOCOL_V1.md")
        .lines()
        .map(cells)
    {
        if row.len() != 5 || !row[1].starts_with('`') {
            continue;
        }
        let (actual, len) = methods.remove(row[0]).unwrap();
        assert_eq!(actual, row[1], "{}", row[0]);
        assert_eq!(len, row[2].parse::<u32>().unwrap(), "{}", row[0]);
        if !row[0].starts_with('T') {
            for source in row[3].split('、') {
                assert!(
                    sources.insert(source, row[0]).is_none(),
                    "duplicate {source}"
                );
            }
        }
    }
    assert!(methods.is_empty(), "unexpected IDL entries {methods:?}");
    assert_eq!(sources.len(), 296);
    sources
}

#[test]
fn unix_and_linux_methods_match_all_signatures_lengths_and_routes() {
    let mut sources = unix_contracts();
    let mut rows = include_str!("../../interfaces/linux/syscalls.tsv")
        .lines()
        .skip(1);
    let mut names = BTreeSet::new();
    let mut numbers: [BTreeSet<u32>; 4] = Default::default();
    // F, P, E, E+, C in the frozen Sentry tables.
    let mut classes = [[0_u32; 5]; 2];
    let mut rejected = 0;
    for row in include_str!("../../docs/design/LINUX_SYSCALL_MATRIX_V1.md")
        .lines()
        .map(cells)
    {
        if row.len() != 9 || !row[0].starts_with('`') {
            continue;
        }
        let actual: Vec<_> = rows.next().unwrap().split('\t').collect();
        let name = row[0].trim_matches('`');
        assert_eq!(actual.len(), 8);
        assert_eq!(actual[0], name);
        assert!(names.insert(name));
        for (i, set) in numbers.iter_mut().enumerate() {
            let raw = row[1 + i];
            if raw == "—" {
                assert_eq!(actual[1 + i], "-");
            } else {
                assert_eq!(actual[1 + i], raw);
                assert!(
                    set.insert(raw.parse().unwrap()),
                    "duplicate syscall number for {name}"
                );
            }
        }
        let (x86, arm) = row[5].split_once(" / ").unwrap_or((row[5], row[5]));
        assert_eq!(actual[5], x86);
        assert_eq!(actual[6], if row[2] == "—" { "-" } else { arm });
        for (i, class) in classes.iter_mut().enumerate() {
            match actual[5 + i] {
                "-" => (),
                "F" => class[0] += 1,
                "P" => class[1] += 1,
                s if s.starts_with("E/") => class[2] += 1,
                s if s.starts_with("E+") => class[3] += 1,
                s if s.starts_with("C/") => class[4] += 1,
                s => panic!("unexpected policy {s}"),
            }
        }
        assert_eq!(actual[7], row[6]);
        match row[6] {
            "R" => {
                rejected += 1;
                assert!(!sources.contains_key(name));
            }
            route => assert_eq!(sources.remove(name), Some(route), "{name}"),
        }
    }
    assert!(sources.is_empty() && rows.next().is_none());
    assert_eq!((names.len(), rejected), (385, 89));
    assert_eq!(classes, [[228, 68, 17, 50, 22], [193, 66, 5, 45, 18]]);
    assert_eq!(numbers[0], (0..=336).chain(424..=471).collect());
    assert_eq!(
        numbers[1],
        (0..=243).chain(260..=294).chain(424..=471).collect()
    );
    assert_eq!(numbers[2].range(..470).count(), 324);
    assert_eq!(numbers[2].len(), 326);
    assert!(!numbers[2].contains(&258) && !numbers[2].contains(&259));
    assert_eq!(numbers[3].len(), 323);
}
