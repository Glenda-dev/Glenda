//! Candidate declarations are not product approval. Only the independent
//! target reader interprets emitted wire records.
use super::*;
use glenda_module::assembly::{Contract, Hash, Index, Target};
use serde_json::json;
use sha2::{Digest, Sha256};

mod deployment;

fn hash(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}
fn wire<T>(r: std::result::Result<T, &'static str>) -> Result<T> {
    r.map_err(anyhow::Error::msg)
}

#[derive(Default)]
struct Record(Vec<u8>);
impl Record {
    fn put(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b)
    }
    fn u16(&mut self, x: u16) {
        self.put(&x.to_le_bytes());
    }
    fn u32(&mut self, x: u32) {
        self.put(&x.to_le_bytes());
    }
    fn u64(&mut self, x: u64) {
        self.put(&x.to_le_bytes());
    }
    fn text(&mut self, s: &str) -> Result<()> {
        self.u16(s.len().try_into()?);
        self.put(s.as_bytes());
        Ok(())
    }
    fn header(&mut self, magic: &[u8; 4]) {
        self.put(magic);
        self.u32(1);
        self.u32(0);
    }
    fn finish(mut self) -> Result<Vec<u8>> {
        let size = u32::try_from(self.0.len())?;
        self.0[8..12].copy_from_slice(&size.to_le_bytes());
        Ok(self.0)
    }
}

type Blobs = Map<String, Vec<u8>>;
fn snapshot(snapshots: &Blobs, protocol: &str) -> Result<Hash> {
    let (proto, version) = protocol
        .split_once('@')
        .context("missing selected version")?;
    let (lib, _) = proto.rsplit_once('.').context("missing library")?;
    let key = format!("{lib}@{version}");
    Ok(hash(
        snapshots
            .get(&key)
            .with_context(|| format!("unpublished snapshot {key}"))?,
    ))
}

impl Plan {
    pub fn chimera_contract(&self,mode:Mode)->Result<(Vec<u8>,Vec<u8>)>{
        let id="glenda.chimera@1.0.0";
        let snapshot=self.catalog.snapshot_bytes(id)?;
        let workers="glenda.execution.hosted@1.0.0";
        let snapshots=Blobs::from([(id.to_owned(),snapshot.clone()),(workers.to_owned(),self.catalog.snapshot_bytes(workers)?)]);
        let declaration=self.declarations.get("chimera").context("missing Chimera declaration")?;
        let mut inputs=Map::new();
        for (name,r) in &declaration.requires {
            let selected=self.catalog.resolve(r.interface.as_deref().context("service input")?,
                r.rights.as_deref().context("unscoped input")?,r.only.as_deref())?;
            inputs.insert(format!("chimera/{name}"),Connection{
                startup:r.startup.unwrap_or(!r.optional),provider:None,interface:selected.identity,
                methods:selected.methods,digest:selected.digest});
        }
        Ok((self.record_contract("chimera",mode,&snapshots,&inputs)?,snapshot))
    }
    fn contract(&self, name: &str, mode: Mode, snapshots: &Blobs) -> Result<Vec<u8>> {
        self.record_contract(name,mode,snapshots,&self.connections)
    }
    fn record_contract(&self, name:&str,mode:Mode,snapshots:&Blobs,inputs:&Map<String,Connection>)->Result<Vec<u8>>{
        let m = self.declarations.get(name).context("unknown package")?;
        let imp = m.implementation()?;
        let mut machines = imp
            .targets
            .as_deref()
            .unwrap_or(&Isa::ALL)
            .iter()
            .map(|t| t.machine())
            .collect::<Vec<_>>();
        machines.sort_unstable();
        let mut out = Record::default();
        out.header(b"GMA1");
        let (matching, value) = match (imp.pci_class, imp.virtio_id) {
            (Some(id), None) => (1, id),
            (None, Some(id)) => (2, id),
            (None, None) => (0, 0),
            _ => bail!("ambiguous driver"),
        };
        out.put(&[
            if m.driver.is_some() { 1 } else { 2 },
            if mode == Mode::User { 1 } else { 2 },
            machines.len().try_into()?,
            matching,
        ]);
        out.u16(m.provides.len().try_into()?);
        out.u16(m.requires.len().try_into()?);
        out.u32(value);
        let mut transport = 0;
        for v in imp.transports.iter().flatten() {
            transport |= match v.as_str() {
                "pci" => 1,
                "mmio" => 2,
                _ => bail!("transport"),
            };
        }
        out.u32(transport);
        out.u32(0);
        out.text(name)?;
        out.text(&m.package.version.to_string())?;
        for machine in machines {
            out.u16(machine);
        }
        for (port, protocol) in &m.provides {
            out.text(port)?;
            out.text(protocol)?;
            out.put(&snapshot(snapshots, protocol)?);
        }
        for (port, r) in &m.requires {
            out.text(port)?;
            let optional = u8::from(r.optional);
            if let Some(req) = &r.interface {
                let c = inputs.get(&format!("{name}/{port}"))
                    .context("unresolved input")?;
                let digest = snapshot(snapshots, &c.interface)?;
                ensure!(
                    hex::encode(digest) == c.digest,
                    "IDL changed after resolution"
                );
                out.put(&[1, optional | (u8::from(c.startup) << 1), 0, 0]);
                out.text(req)?;
                out.text(&c.interface)?;
                out.put(&digest);
                out.text(r.rights.as_deref().context("missing rights")?)?;
                out.u32(c.methods.len().try_into()?);
                for &id in &c.methods {
                    out.u32(id);
                }
                continue;
            }
            let access = match r.access.as_deref() {
                Some("r") => 1,
                Some("w") => 2,
                Some("rw") => 3,
                None => 0,
                _ => bail!("access"),
            };
            match r.resource.as_deref() {
                Some("mmio") => {
                    out.put(&[2, optional, access, 0]);
                    out.u32(r.bar.unwrap_or(u32::MAX));
                    out.text(r.region.as_deref().unwrap_or(""))?;
                }
                Some("irq") => {
                    out.put(&[3, optional, 0, 0]);
                    out.u32(r.min.context("empty IRQ")?);
                }
                Some("dma") => out.put(&[4, optional, access, 0]),
                _ => bail!("resource"),
            }
        }
        let bytes = out.finish()?;
        let decoded = wire(Contract::parse(&bytes))?;
        ensure!(
            decoded.name == name
                && decoded.exports().len() == m.provides.len()
                && decoded.imports().len() == m.requires.len(),
            "declaration readback"
        );
        Ok(bytes)
    }

    /// Produce only immutable candidate records. A failed validation cannot
    /// publish an incomplete set or overwrite a previous report.
    pub fn check_contracts(&self, output: Option<&Path>, assembly: Option<&Path>) -> Result<()> {
        self.catalog
            .verify_snapshots(self.root.join("interfaces"))?;
        let snapshots = self
            .catalog
            .libraries
            .keys()
            .map(|k| Ok((k.clone(), self.catalog.snapshot_bytes(k)?)))
            .collect::<Result<Blobs>>()?;
        let mut contracts = Blobs::new();
        let mut report = Map::new();
        let mut deps = Map::new();
        for (name, &mode) in &self.config.modules {
            let bytes = self
                .contract(name, mode, &snapshots)
                .with_context(|| format!("{name}/{mode:?}"))?;
            let mut edges = Set::new();
            for input in wire(Contract::parse(&bytes))?
                .imports()
                .filter(|p| p.startup)
            {
                let c = &self.connections[&format!("{name}/{}", input.name)];
                if let Some(v) = &c.provider {
                    let (target, _) = v.split_once('/').context("invalid binding")?;
                    if self.config.modules.contains_key(target) {
                        edges.insert(target.to_owned());
                    }
                }
            }
            deps.insert(name.clone(), edges);
            report.insert(
                name.clone(),
                json!({"mode":mode,"record_sha256":hex::encode(hash(&bytes)),"bytes":bytes.len()}),
            );
            contracts.insert(name.clone(), bytes);
        }
        let order = ordered(deps)?;
        let mut metadata = json!({"scope":"assembly-records-only","product":self.config.product.name,
            "machine":self.isa().machine(),"records":report,"startup_order":order,
            "bindings":self.connections,"snapshots":snapshots.iter().map(|(id,bytes)|(id,hex::encode(hash(bytes)))).collect::<Map<_,_>>()});
        let index = assembly
            .map(|path| deployment::assemble(self, path, &contracts, &mut metadata))
            .transpose()?;
        if let Some(dir) = output {
            ensure!(
                !dir.try_exists()?,
                "{} already exists, select an unused output directory",
                dir.display()
            );
            let parent = dir
                .parent()
                .filter(|v| !v.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            fs::create_dir_all(parent)?;
            let tmp = tempfile::tempdir_in(parent)?;
            for (name, bytes) in &contracts {
                let mode = match self.config.modules[name] {
                    Mode::Kernel => "kernel",
                    Mode::User => "user",
                };
                let dest = tmp.path().join("packages").join(name).join(mode);
                fs::create_dir_all(&dest)?;
                fs::write(dest.join("module.abi"), bytes)?;
            }
            let idl = tmp.path().join("idl");
            fs::create_dir(&idl)?;
            for (id, bytes) in snapshots {
                fs::write(idl.join(format!("{id}.json")), bytes)?;
            }
            if let Some(index) = &index {
                fs::write(tmp.path().join("boot.index"), index)?;
            }
            fs::write(
                tmp.path().join("checks.json"),
                serde_json::to_vec_pretty(&metadata)?,
            )?;
            fs::rename(tmp.path(), dir)?;
        }
        println!(
            "GMA1 records={} GMI1={} (structural checks only)",
            contracts.len(),
            index.is_some()
        );
        Ok(())
    }
}

// Remove leaves in lexical order. If no leaf remains, following any live
// edge eventually repeats a node, yielding a concrete startup cycle.
fn ordered<T: Ord + Clone + std::fmt::Display>(mut deps: Map<T, Set<T>>) -> Result<Vec<T>> {
    let mut order = Vec::new();
    while !deps.is_empty() {
        if let Some((key, _)) = deps.iter().find(|(_, v)| v.is_empty()) {
            let key = key.clone();
            deps.remove(&key);
            for values in deps.values_mut() {
                values.remove(&key);
            }
            order.push(key);
        } else {
            let mut trail = Vec::new();
            let mut next = deps.keys().next().unwrap();
            loop {
                if let Some(start) = trail.iter().position(|v| v == &next) {
                    trail.push(next);
                    bail!(
                        "startup cycle: {}",
                        trail[start..]
                            .iter()
                            .map(|v| v.to_string())
                            .collect::<Vec<_>>()
                            .join(" -> ")
                    );
                }
                trail.push(next);
                next = deps
                    .get(next)
                    .and_then(|v| v.first())
                    .context("missing startup provider")?;
            }
        }
    }
    Ok(order)
}

impl Plan {
    pub fn rescue(&self)->bool{
        self.config.product.name=="glenda-aarch64-uefi-rescue" &&
        self.config.product.kind==Kind::System &&
        self.config.modules.len()==2 && self.connections.is_empty() &&
        glenda_module::assembly::rescue::NAMES.iter().all(|&n|self.config.modules.get(n)==Some(&Mode::Kernel))
    }
    pub fn rescue_contract(&self,name:&str)->Result<Vec<u8>>{
        ensure!(self.rescue(),"not a rescue product");
        self.vm_contract(name)
    }
    pub fn vm_contract(&self,name:&str)->Result<Vec<u8>>{
        ensure!(matches!(name,"memory"|"execution"|"partition"),"invalid VM resident");
        self.catalog.verify_snapshots(self.root.join("interfaces"))?;
        let snapshots=self.catalog.libraries.keys().map(|k|Ok((k.clone(),self.catalog.snapshot_bytes(k)?))).collect::<Result<Blobs>>()?;
        self.contract(name,Mode::Kernel,&snapshots)
    }
    pub fn rescue_index(&self,kernel:&[u8],dev:bool,files:&[Vec<u8>])->Result<Vec<u8>>{
        use glenda_module::assembly::rescue;
        ensure!(self.rescue() && files.len()==2,"incomplete rescue product");
        let mut out=Record::default();
        out.header(b"GMI1");
        for n in [dev as u32,2,2,0,0]{out.u32(n);}
        out.put(&hash(kernel));
        for (i,name) in rescue::NAMES.into_iter().enumerate(){
            let abi=self.rescue_contract(name)?;
            out.u32(i as u32+2);
            out.u32(abi.len().try_into()?);
            out.u64(files[i].len() as u64);
            out.put(&hash(&files[i]));
            out.put(&hash(&abi));
            out.put(&abi);
        }
        for n in [1u32,2]{
            out.u32(n);out.u32(n+1);out.u16(n as u16);out.u16(3);out.u32(1);out.u64(n.into());
        }
        let bytes=out.finish()?;
        let index=wire(rescue::parse(&bytes))?;
        for (m,file) in index.modules().zip(files){wire(rescue::select(&index,m.id,file,self.isa().machine()))?;}
        Ok(bytes)
    }
}


mod vm;
