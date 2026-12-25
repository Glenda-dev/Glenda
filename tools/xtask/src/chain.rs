//! The diagnostic binder accepts exactly one scalar method. A zero reply
//! means that the next hop was unavailable, with no IPC fallback.
use super::{Command, Path, Result, ensure, exec, fs};
use glenda_idl::{Catalog, Type};

fn generate(source: &str, role: usize) -> Result<String> {
    let catalog = Catalog::compile([source])?;
    let protocol = catalog.protocol("diagnostic.chain.Step@1.0.0")?;
    let Some(method) = protocol.methods.get(&1) else {
        anyhow::bail!("missing chain method")
    };
    let word = Type::Scalar("u64".into());
    ensure!(
        role < 4
            && protocol.methods.len() == 1
            && protocol.rights.get("use").is_some_and(|r| r == &[1])
            && method.fixed_values()
            && method.name == "apply"
            && method.errors.is_none()
            && method.params.len() == 1
            && method.params[0].ty == word
            && method.result == word,
        "unexpected chain IDL"
    );
    let handler = match role {
        1 => {
            "result := next.apply(value+2); if result == 0 || value != 2 { return result }; return next.apply(result)"
        }
        3 => "return value+4",
        0 => "return next.apply(value+1)",
        _ => "return next.apply(value+3)",
    };
    Ok(format!(
        r#"// Code generated from diagnostic.chain.Step@1.0.0. DO NOT EDIT.
package chain

import _ "unsafe"

//go:linkname gate glenda_chain_call
func gate(method, value uint64) uint64

type client struct{{}}
func (client) apply(value uint64) uint64 {{ return gate(1,value) }}

//export glenda_handle
func Handle(value uint64) uint64 {{
    if gate(0,value) != {role}+1 {{ return 0 }}
    {client}
    {handler}
}}
"#,
        client = if role == 3 { "" } else { "next := client{}" }
    ))
}

pub(super) fn build(root: &Path, rev: &str, arch: &str, role: usize) -> Result<Vec<u8>> {
    let out = root
        .join("target/go-chain-diagnostic")
        .join(arch)
        .join(glenda_module::GO_CHAIN[role]);
    let src = out.join("src");
    fs::create_dir_all(&src)?;
    let idl = fs::read_to_string(root.join("tools/llgo/testdata/chain/step.idl"))?;
    for file in fs::read_dir(&src)? {
        let file = file?;
        ensure!(
            file.file_name() == "entry.go" && file.file_type()?.is_file(),
            "unexpected chain source"
        );
    }
    fs::write(src.join("entry.go"), generate(&idl, role)?)?;
    exec(
        Command::new(root.join("tools/llgo/chain.sh"))
            .current_dir(root)
            .env("GLENDA_LLGO_REV", rev)
            .arg(arch)
            .arg(role.to_string())
            .arg(&out),
    )?;
    let elf = fs::read(out.join("module.elf"))?;
    let machine = match arch {
        "riscv64" => 243,
        "aarch64" => 183,
        "x86_64" => 62,
        _ => anyhow::bail!("chain ISA"),
    };
    let mut memory = vec![0; glenda_module::MAX_IMAGE as usize / 4];
    glenda_module::materialize(&elf, machine, 0x50000000, &mut memory)
        .map_err(anyhow::Error::msg)?;
    Ok(elf)
}

#[test]
fn chain_idl_rejects_layout_drift() {
    let text = include_str!("../../llgo/testdata/chain/step.idl");
    assert!(generate(text, 0).is_ok());
    for wrong in [
        text.replace("u64", "u32"),
        text.replace("1 apply", "2 apply"),
        text.replace("use", "admin"),
    ] {
        assert!(generate(&wrong, 0).is_err());
    }
}
