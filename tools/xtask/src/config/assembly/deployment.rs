//! An explicit host inspection sidecar supplies the physical files and
//! deployment decisions. Its TOML and paths never enter a guest record.
use super::*;
use glenda_module::assembly::{Approval, Delivery, inspect_kernel};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Assembly {
    index_id: u32,
    kernel: PathBuf,
    kernel_sha256: String,
    index_sha256: Option<String>,
    development: bool,
    minimal: bool,
    features: u64,
    #[serde(default)]
    module: Vec<Artifact>,
    #[serde(default)]
    instance: Vec<Deployment>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Artifact {
    id: u32,
    name: String,
    mode: Mode,
    file: PathBuf,
    file_sha256: String,
    record_sha256: String,
    slice: Vec<Slice>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Slice {
    target: Isa,
    osabi: u8,
    version: u8,
    flags: u32,
    runtime: PathBuf,
    runtime_sha256: String,
    language_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Deployment {
    number: u32,
    package: String,
    role: u16,
    flags: u16,
    threads: u32,
    plan: u64,
    #[serde(default)]
    providers: Map<String, u32>,
}
fn verified(base: &Path, path: &Path, digest: &str) -> Result<Vec<u8>> {
    let bytes = fs::read(base.join(path)).with_context(|| path.display().to_string())?;
    ensure!(
        !bytes.is_empty() && hex::encode(hash(&bytes)) == digest,
        "wrong file identity: {}",
        path.display()
    );
    Ok(bytes)
}

pub(super) fn assemble(
    plan: &Plan,
    path: &Path,
    records: &Blobs,
    report: &mut serde_json::Value,
) -> Result<Vec<u8>> {
    let mut a: Assembly = read(path)?;
    let base = path.parent().context("missing deployment directory")?;
    ensure!(
        plan.config.product.kind == Kind::System
            && a.index_id != 0
            && a.minimal == records.is_empty()
            && a.module.len() == records.len()
            && a.features >> 13 == 0,
        "product shape"
    );
    let kernel = verified(base, &a.kernel, &a.kernel_sha256)?;
    let dev = a.development.then(|| plan.isa().machine());
    wire(inspect_kernel(&kernel, dev, |abi, bytes| {
        let isa = Isa::ALL
            .into_iter()
            .find(|v| v.machine() == abi.machine)
            .ok_or("invalid machine")?;
        if matches!(isa, Isa::X86_64 | Isa::Aarch64) && abi.flags != 0 {
            return Err("kernel architecture flags");
        }
        crate::archive::kernel(bytes, isa)
            .map(|_| ())
            .map_err(|_| "invalid kernel slice")
    }))?;
    a.module.sort_by_key(|m| m.id);
    a.instance.sort_by_key(|i| i.number);
    let mut files = Map::new();
    let mut packages = Map::new();
    let mut body = Record::default();
    for m in &a.module {
        let record = records.get(&m.name).context("undeclared module")?;
        ensure!(
            m.id != 0
                && m.id != a.index_id
                && !files.contains_key(&m.id)
                && packages.insert(&m.name, m.id).is_none()
                && plan.config.modules[&m.name] == m.mode
                && hex::encode(hash(record)) == m.record_sha256,
            "{} identity, mode, or record mismatch",
            m.name
        );
        let file = verified(base, &m.file, &m.file_sha256)?;
        let contract = wire(Contract::parse(record))?;
        ensure!(
            contract.machines().any(|v| v == plan.isa().machine()),
            "missing running target"
        );
        let mut descriptions = Vec::new();
        wire(contract.inspect(&file, dev, |d| {
            descriptions.push(d);
            Ok(())
        }))
        .with_context(|| m.name.clone())?;
        ensure!(
            descriptions.len() == m.slice.len(),
            "{} incomplete target policy",
            m.name
        );
        let mut instances = a.instance.iter().filter(|i| i.package == m.name).peekable();
        ensure!(instances.peek().is_some(), "unused module {}", m.name);
        for (d, s) in descriptions.iter().zip(&m.slice) {
            let runtime = verified(base, &s.runtime, &s.runtime_sha256)?;
            ensure!(
                d.abi.machine == s.target.machine()
                    && (d.abi.osabi, d.abi.version, d.abi.flags) == (s.osabi, s.version, s.flags)
                    && d.runtime == hash(&runtime)
                    && hex::encode(d.language) == s.language_sha256
                    && (plan.isa() != s.target || d.required & !a.features == 0)
                    && instances.clone().all(|i| u32::from(i.role) == d.role),
                "{} {:?} unapproved slice",
                m.name,
                s.target
            );
        }
        ensure!(
            m.mode != Mode::Kernel || a.features & (1 << 10) != 0,
            "trusted RO unsupported"
        );
        body.u32(m.id);
        body.u32(record.len().try_into()?);
        body.u64(file.len().try_into()?);
        body.put(&hash(&file));
        body.put(&hash(record));
        body.put(record);
        files.insert(m.id, file);
    }

    let mut links = Record::default();
    let mut deps = Map::new();
    for i in &a.instance {
        let id = *packages
            .get(&i.package)
            .context("unselected instance module")?;
        let c = wire(Contract::parse(&records[&i.package]))?;
        body.u32(i.number);
        body.u32(id);
        body.u16(i.role);
        body.u16(i.flags);
        body.u32(i.threads);
        body.u64(i.plan);
        let mut edges = Set::new();
        let mut choices = i.providers.clone();
        for (slot, port) in c.imports().enumerate() {
            let Target::Service(_) = port.target else {
                continue;
            };
            links.u32(i.number);
            links.u32(slot.try_into()?);
            let key = format!("{}/{}", i.package, port.name);
            let Some(dest) = &plan.connections[&key].provider else {
                ensure!(port.optional, "unbound {key}");
                links.u64(0);
                continue;
            };
            let (name, output) = dest.split_once('/').context("bad service binding")?;
            let choice = choices.remove(port.name);
            let mut candidates = a
                .instance
                .iter()
                .filter(|p| p.package == name && choice.is_none_or(|v| v == p.number));
            let provider = candidates
                .next()
                .with_context(|| format!("{key} missing provider {name}"))?;
            ensure!(
                candidates.next().is_none(),
                "{key} has multiple providers, select an instance"
            );
            let exports = wire(Contract::parse(
                records.get(name).context("missing provider record")?,
            ))?;
            let position = exports
                .exports()
                .position(|v| v.name == output)
                .context("unknown export")?;
            links.u32(provider.number);
            links.u32(position.try_into()?);
            if port.startup {
                edges.insert(provider.number);
            }
        }
        ensure!(
            choices.is_empty() && deps.insert(i.number, edges).is_none(),
            "unknown route or duplicate instance"
        );
    }
    let order = ordered(deps)?;
    let mut out = Record::default();
    out.header(b"GMI1");
    out.u32(a.development.into());
    out.u32(a.module.len().try_into()?);
    out.u32(a.instance.len().try_into()?);
    out.u32((links.0.len() / 16).try_into()?);
    out.u32(0);
    out.put(&hash(&kernel));
    out.put(&body.0);
    out.put(&links.0);
    let bytes = out.finish()?;
    let index = wire(Index::parse(&bytes))?;
    wire(index.verify_order(&order))?;
    if plan.rescue() {
        use glenda_module::assembly::rescue;
        let approved = wire(rescue::parse(&bytes))?;
        for (&id, file) in &files {
            wire(rescue::select(&approved, id, file, plan.isa().machine()))?;
        }
    }
    let digest = hex::encode(index.digest());
    if let Some(expected) = a.index_sha256 {
        // Cross-check the immutable, explicitly supplied digest. This command
        // does not sign or install a new source of authority.
        let trusted = Approval {
            index_id: a.index_id,
            digest: hex::decode(expected)?
                .try_into()
                .map_err(|_| anyhow::anyhow!("index digest length"))?,
            core: hash(&kernel),
            development: a.development,
            minimal: a.minimal,
            order: &order,
        };
        let mut items = vec![Delivery {
            id: a.index_id,
            kind: 2,
            delivered: true,
            bytes: &bytes,
        }];
        for (&id, file) in &files {
            items.push(Delivery {
                id,
                kind: 1,
                delivered: true,
                bytes: file,
            });
        }
        wire(trusted.verify(&items, &kernel, |i, m, _| {
            let plan = a
                .instance
                .iter()
                .find(|v| v.number == i.number)
                .ok_or("instance not authorized")?;
            if plan.package != m.contract.name
                || (plan.role, plan.flags, plan.threads, plan.plan)
                    != (i.role, i.flags, i.threads, i.plan)
            {
                return Err("instance policy mismatch");
            }
            Ok(())
        }))?;
    }
    report["index"] = json!({"id":a.index_id,"development":a.development,"minimal":a.minimal,
        "kernel_sha256":a.kernel_sha256,"sha256":digest,"features":a.features,"order":order,
        "bindings":index.links().len(),"bytes":bytes.len()});
    Ok(bytes)
}
