//! Explicit workspace membership and product selection. No filesystem-based
//! provider discovery or implicit privilege changes.
use anyhow::{Context, Result, bail, ensure};
use glenda_idl::Catalog;
use heck::ToUpperCamelCase;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap as Map, BTreeSet as Set};
use std::fs;
use std::path::{Path, PathBuf};
pub mod assembly;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
#[value(rename_all = "lowercase")]
pub enum Isa {
    #[serde(rename = "x86_64")]
    #[value(name = "x86_64")]
    X86_64,
    Aarch64,
    Riscv64,
    Loongarch64,
}

impl Isa {
    pub const ALL: [Self;4] = [Self::X86_64, Self::Aarch64, Self::Riscv64, Self::Loongarch64];
    pub fn name(self) -> &'static str {
        match self {
            Self::Aarch64 => "aarch64",
            Self::Riscv64 => "riscv64",
            Self::X86_64 => "x86_64",
            Self::Loongarch64 => "loongarch64",
        }
    }
    pub fn machine(self) -> u16 {
        match self {
            Self::Aarch64 => 183,
            Self::Riscv64 => 243,
            Self::X86_64 => 62,
            Self::Loongarch64 => 258,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    User,
    Kernel,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    System,
    Modules,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    #[default]
    Debug,
    Release,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    pub product: Product,
    pub modules: Map<String, Mode>,
    #[serde(default)]
    pub bindings: Map<String, String>,
    pub qemu: Option<Qemu>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Product {
    pub name: String,
    #[serde(deserialize_with = "single_target")]
    pub targets: [Isa; 1],
    #[serde(default)]
    pub profile: Profile,
    #[serde(default)]
    pub kind: Kind,
}

// Read the entire TOML sequence. A tuple visitor may otherwise consume
// only its first item and silently leave additional architectures unnamed.
fn single_target<'de, D: serde::Deserializer<'de>>(source: D) -> Result<[Isa; 1], D::Error> {
    Vec::<Isa>::deserialize(source)?
        .try_into()
        .map_err(|_: Vec<Isa>| serde::de::Error::custom("expected exactly one target in a product"))
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Qemu {
    pub machine: Option<String>,
    pub cpus: Option<u32>,
    pub memory_mib: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceFile {
    workspace: Workspace,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Workspace {
    members: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    name: String,
    version: Version,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Module {
    #[serde(skip)]
    directory: PathBuf,
    package: Package,
    service: Option<Implementation>,
    driver: Option<Implementation>,
    #[serde(default)]
    provides: Map<String, String>,
    #[serde(default)]
    requires: Map<String, Requirement>,
    #[serde(default)]
    dependencies: Map<String, VersionReq>,
    #[serde(default)]
    build_dependencies: Map<String, VersionReq>,
    #[serde(default)]
    target: Map<String, Dependencies>,
    #[serde(default)]
    mode: Map<String, Dependencies>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dependencies {
    dependencies: Map<String, VersionReq>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Implementation {
    language: String,
    targets: Option<Vec<Isa>>,
    modes: Option<Vec<Mode>>,
    path: Option<PathBuf>,
    pci_class: Option<u32>,
    virtio_id: Option<u32>,
    transports: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Requirement {
    startup: Option<bool>,
    interface: Option<String>,
    rights: Option<String>,
    only: Option<Vec<String>>,
    #[serde(default)]
    optional: bool,
    resource: Option<String>,
    region: Option<String>,
    bar: Option<u32>,
    min: Option<u32>,
    access: Option<String>,
}

#[derive(Serialize, Debug)]
pub struct Connection {
    startup: bool,
    provider: Option<String>,
    interface: String,
    methods: Vec<u32>,
    digest: String,
}

/// Project resolved IDL methods into the resident gateway's fixed role slots.
/// No runtime grant is implied. The Go supervisor issues grants independently.
impl Plan {
    pub fn resident_bindings<'a>(
        &self,
        catalog: &'a str,
    ) -> Result<Option<glenda_module::resident::Policy<'a>>> {
        use glenda_module::resident::{LINKS, Policy, ROLES};
        if self.config.product.kind != Kind::System
            || !self.config.modules.contains_key("linux-persona")
        {
            return Ok(None);
        }
        ensure!(
            self.config.modules.len() == glenda_module::NAMES.len()
                && self.connections.len() == LINKS.len(),
            "incomplete resident product"
        );
        let mut routes = [[0; 3]; LINKS.len()];
        for (edge, (from, to)) in routes.iter_mut().zip(LINKS) {
            let caller = ROLES[from as usize];
            let callee = ROLES[to as usize];
            let port = format!("{caller}/{callee}");
            let provider = format!("{callee}/resident");
            let binding = self
                .connections
                .get(&port)
                .with_context(|| format!("missing {port} -> {provider}"))?;
            ensure!(
                binding.provider.as_ref() == Some(&provider)
                    && binding.interface
                        == format!("glenda.resident.{}@1.0.0", callee.to_upper_camel_case()),
                "invalid resident provider for {port}"
            );
            let mut mask = 0;
            for &method in &binding.methods {
                ensure!(
                    (1..64).contains(&method),
                    "unrepresentable method {method} on {port}"
                );
                mask |= 1u64 << method;
            }
            *edge = [from, to, mask];
        }
        let policy = Policy { catalog, routes };
        policy.validate().map_err(anyhow::Error::msg)?;
        Ok(Some(policy))
    }
}

pub struct Native {
    pub path: PathBuf,
    pub version: Version,
    pub modes: Vec<Mode>,
    pub targets: Vec<Isa>,
    pub language: String,
}

pub struct Plan {
    declarations: Map<String, Module>,
    /// Only the dedicated benchmark command can enable instrumentation.
    pub native_bench: bool,
    pub native: Map<String, Native>,
    pub root: PathBuf,
    pub source: PathBuf,
    pub config: Configuration,
    pub connections: Map<String, Connection>,
    pub dependencies: Vec<String>,
    pub catalog: Catalog,
}

fn valid(name: &str, dots: bool) -> bool {
    (dots || !name.contains('.'))
        && name.split('.').all(|part| {
            part.starts_with(|c: char| c.is_ascii_lowercase())
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        })
}

pub fn preset(root: &Path, name: &str) -> Result<PathBuf> {
    ensure!(valid(name, false), "invalid preset name {name:?}");
    Ok(root.join("config").join(format!("{name}.toml")))
}

fn read<T: DeserializeOwned>(file: &Path) -> Result<T> {
    let contents = fs::read_to_string(file).with_context(|| format!("read {}", file.display()))?;
    toml::from_str(&contents).with_context(|| format!("parse {}", file.display()))
}

fn directory(root: &Path, member: &Path) -> Result<PathBuf> {
    ensure!(
        member.is_relative(),
        "expected a relative path: {}",
        member.display()
    );
    let resolved = fs::canonicalize(root.join(member))
        .with_context(|| format!("resolve {}", root.join(member).display()))?;
    ensure!(
        resolved.starts_with(root) && resolved.is_dir(),
        "invalid directory {}",
        resolved.display()
    );
    Ok(resolved)
}

pub fn locate(path: Option<&Path>) -> Result<PathBuf> {
    let cwd = std::env::current_dir()?;
    let manifest = match path {
        Some(p) => fs::canonicalize(p).with_context(|| format!("manifest {}", p.display()))?,
        None => cwd
            .ancestors()
            .map(|p| p.join("Glenda.toml"))
            .find(|p| p.is_file())
            .context("Glenda.toml not found")?,
    };
    ensure!(
        manifest.file_name().is_some_and(|n| n == "Glenda.toml"),
        "expected Glenda.toml"
    );
    let start = manifest.parent().context("manifest must be a file")?;
    let mut parents = Vec::new();
    for p in start.ancestors().skip(1) {
        let file = p.join("Glenda.toml");
        if file.exists() && read::<toml::Value>(&file)?.get("workspace").is_some() {
            let config: WorkspaceFile = read(&file)?;
            for member in config.workspace.members {
                if directory(p, &member)? == start {
                    parents.push(p.to_owned());
                }
            }
        }
    }
    ensure!(
        parents.len() <= 1,
        "ambiguous workspace membership for {}",
        manifest.display()
    );
    Ok(parents.pop().unwrap_or_else(|| start.to_owned()))
}

fn check_set<T: PartialEq>(items: &[T]) -> bool {
    !items.is_empty()
        && items
            .iter()
            .enumerate()
            .all(|(i, v)| !items[..i].contains(v))
}

impl Module {
    fn implementation(&self) -> Result<&Implementation> {
        match (&self.service, &self.driver) {
            (Some(i), None)
                if i.language == "go"
                    && i.virtio_id.is_none()
                    && i.transports.is_none()
                    && i.pci_class.is_none() =>
            {
                Ok(i)
            }
            (None, Some(i)) if i.language == "cpp" => Ok(i),
            _ => bail!("expected one Go service or one C++ driver"),
        }
    }
    fn validate(&self, base: &Path) -> Result<()> {
        ensure!(valid(&self.package.name, true), "invalid package name");
        let imp = self.implementation()?;
        if let Some(path) = &imp.path {
            directory(base, path)?;
        }
        if let Some(targets) = &imp.targets {
            ensure!(check_set(targets), "invalid targets");
        }
        if let Some(modes) = &imp.modes {
            ensure!(check_set(modes), "invalid modes");
        }
        if let Some(class) = imp.pci_class {
            ensure!(
                class <= 0xff_ffff && imp.virtio_id.is_none(),
                "invalid PCI class selection"
            );
        }
        match (imp.virtio_id, &imp.transports) {
            (None, None) => (),
            (Some(id), Some(ts))
                if id > 0
                    && check_set(ts)
                    && ts.iter().all(|s| matches!(s.as_str(), "pci" | "mmio")) => {}
            _ => bail!("invalid VirtIO transport selection"),
        }
        for name in self.target.keys() {
            ensure!(
                matches!(
                    name.as_str(),
                    "riscv64" | "aarch64" | "x86_64" | "loongarch64"
                ),
                "unknown target {name}"
            );
        }
        for name in self.mode.keys() {
            ensure!(
                matches!(name.as_str(), "kernel" | "user"),
                "unknown mode {name}"
            );
        }
        for port in self.provides.keys().chain(self.requires.keys()) {
            ensure!(valid(port, false), "invalid port {port}");
        }
        for (name, r) in &self.requires {
            let access = matches!(r.access.as_deref(), Some("r" | "w" | "rw"));
            let region = r.region.as_ref().is_some_and(|s| valid(s, false));
            let no_location = r.region.is_none() && r.bar.is_none();
            let ok = match (r.resource.as_deref(), &r.interface) {
                (None, Some(_)) => {
                    r.rights.is_some() && r.access.is_none() && no_location && r.min.is_none()
                }
                (Some(kind), None) if r.startup.is_none() && r.rights.is_none() && r.only.is_none() => match kind {
                    "irq" => r.min.is_some_and(|n| n > 0) && r.access.is_none() && no_location,
                    "dma" => access && r.min.is_none() && no_location,
                    "mmio" => {
                        access
                            && r.min.is_none()
                            && ((region && r.bar.is_none())
                                || (r.region.is_none()
                                    && r.bar.is_some_and(|bar| bar != u32::MAX)
                                    && imp.virtio_id.is_none()))
                    }
                    _ => false,
                },
                _ => false,
            };
            ensure!(ok, "invalid resource or interface requirement {name}");
        }
        Ok(())
    }
}

fn modules(root: &Path) -> Result<Map<String, Module>> {
    let file = root.join("Glenda.toml");
    let paths = if read::<toml::Value>(&file)?.get("workspace").is_some() {
        let document: WorkspaceFile = read(&file)?;
        document
            .workspace
            .members
            .into_iter()
            .map(|p| directory(root, &p))
            .collect::<Result<Vec<_>>>()?
    } else {
        vec![root.to_owned()]
    };
    let mut seen = Set::new();
    let mut modules = Map::new();
    for path in paths {
        ensure!(
            seen.insert(path.clone()),
            "duplicate workspace member {}",
            path.display()
        );
        let manifest = path.join("Glenda.toml");
        let mut module: Module = read(&manifest)?;
        module.directory = path.clone();
        module
            .validate(&path)
            .with_context(|| manifest.display().to_string())?;
        let name = module.package.name.clone();
        ensure!(
            modules.insert(name.clone(), module).is_none(),
            "duplicate {name} at {}",
            manifest.display()
        );
    }
    Ok(modules)
}

impl Module {
    fn native(&self)->Result<Native> {
        let imp=self.implementation()?;
        Ok(Native {
            path:self.directory.clone(),version:self.package.version.clone(),
            modes:imp.modes.clone().unwrap_or_else(||vec![Mode::Kernel]),
            targets:imp.targets.clone().unwrap_or_else(||Isa::ALL.to_vec()),
            language:imp.language.clone(),
        })
    }
}

impl Plan {
    pub fn load(root: &Path, source: PathBuf) -> Result<Self> {
        Self::load_slice(root, source, None)
    }

    /// A system preset selects the machine to run. Re-resolve every
    /// implementation for each other slice, without inheriting the running
    /// machine's QEMU model or CPU topology.
    pub fn load_slice(root: &Path, source: PathBuf, target: Option<Isa>) -> Result<Self> {
        if !source.exists() {
            let mut choices = fs::read_dir(root.join("config"))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            choices.sort();
            bail!(
                "{} missing. Run defconfig or select --config. Presets: {}",
                source.display(),
                choices.join(", ")
            );
        }
        let mut config: Configuration = read(&source)?;
        if let Some(isa) = target {
            ensure!(config.product.kind == Kind::System, "image requires a system product");
            config.product.targets = [isa];
            config.qemu = Some(Qemu { machine: None, cpus: Some(1), memory_mib: None });
        }
        let product = &config.product;
        let isa = product.targets[0];
        ensure!(valid(&product.name, true), "invalid product name");
        if product.kind == Kind::Modules {
            ensure!(
                !config.modules.is_empty() && config.qemu.is_none(),
                "modules product requires packages and no QEMU settings"
            );
        }
        if let Some(q) = &config.qemu {
            ensure!(
                q.cpus != Some(0)
                    && q.memory_mib != Some(0)
                    && q.machine
                        .as_deref()
                        .is_none_or(|s| s == if isa == Isa::X86_64 { "q35" } else { "virt" })
                    && (isa != Isa::X86_64
                        || q.cpus.unwrap_or(1) == 1
                        || (!config.modules.contains_key("linux-persona")
                            && matches!(q.cpus, Some(4 | 8)))),
                "invalid QEMU configuration"
            );
        }
        let packages = modules(root)?;
        let catalog = if root.join("interfaces").is_dir() {
            Catalog::load(root.join("interfaces"))?
        } else {
            Catalog::default()
        };
        let mut connections = Map::new();
        let mut deps = Vec::new();
        let mut native = Map::new();
        for (pkg, mode) in &config.modules {
            let m = packages
                .get(pkg)
                .with_context(|| format!("unknown package {pkg}"))?;
            let imp = m.implementation()?;
            native.insert(pkg.clone(),m.native()?);
            ensure!(
                imp.targets.as_ref().is_none_or(|ts| ts.contains(&isa)),
                "{pkg} does not support {}",
                isa.name()
            );
            ensure!(
                imp.modes
                    .as_deref()
                    .unwrap_or(&[Mode::Kernel])
                    .contains(mode),
                "{pkg} does not support {mode:?}"
            );
            let mode_name = if *mode == Mode::Kernel {
                "kernel"
            } else {
                "user"
            };
            for (name, version) in m
                .dependencies
                .iter()
                .chain(&m.build_dependencies)
                .chain(
                    m.target
                        .get(isa.name())
                        .into_iter()
                        .flat_map(|d| &d.dependencies),
                )
                .chain(
                    m.mode
                        .get(mode_name)
                        .into_iter()
                        .flat_map(|d| &d.dependencies),
                )
            {
                deps.push(format!("{pkg}@{} -> {name}@{version}", m.package.version));
            }
            for (port, interface) in &m.provides {
                catalog
                    .protocol(interface)
                    .with_context(|| format!("{pkg}/{port}"))?;
            }
            for (name, req) in &m.requires {
                let Some(interface) = &req.interface else {
                    continue;
                };
                let key = format!("{pkg}/{name}");
                let rights = req.rights.as_deref().context("missing rights")?;
                let dest = config.bindings.get(&key);
                let resolved = if let Some(value) = dest {
                    let (server, port) = value
                        .split_once('/')
                        .context("provider needs package/port")?;
                    ensure!(
                        config.modules.contains_key(server),
                        "{key} -> {server} not in product"
                    );
                    let provided = packages
                        .get(server)
                        .and_then(|v| v.provides.get(port))
                        .with_context(|| format!("{key} -> {value} missing"))?;
                    catalog.bind(provided, interface, rights, req.only.as_deref())
                } else {
                    ensure!(
                        req.optional || product.kind == Kind::Modules,
                        "{} -> {key} requires a binding",
                        product.name
                    );
                    catalog.resolve(interface, rights, req.only.as_deref())
                }
                .with_context(|| key.clone())?;
                connections.insert(
                    key,
                    Connection {
                        startup: req.startup.unwrap_or(!req.optional),
                        provider: dest.cloned(),
                        interface: resolved.identity,
                        methods: resolved.methods,
                        digest: resolved.digest,
                    },
                );
            }
        }
        for key in config.bindings.keys() {
            ensure!(connections.contains_key(key), "unknown service input {key}");
        }
        Ok(Self {
            root: root.into(),
            declarations: packages,
            native_bench: false,
            source,
            config,
            connections,
            dependencies: deps,
            native,
            catalog,
        })
    }

    /// The bootstrap graph uses direct, signed provider bindings. Never
    /// depend on the Linux persona's product configuration or its disk.
    pub fn native_providers(&mut self, names:&[&str])->Result<()> {
        ensure!(self.config.modules.is_empty(),"nonempty bootstrap preset");
        if names.is_empty(){return Ok(());}
        let packages=modules(&self.root)?;
        for &name in names {
            let provider=packages.get(name).with_context(||format!("missing {name}"))?.native()?;
            ensure!(provider.targets.contains(&self.isa()) && provider.modes.contains(&Mode::Kernel),
                "unsupported provider {name} for {}",self.isa().name());
            self.native.insert(name.to_owned(),provider);
            self.config.modules.insert(name.to_owned(),Mode::Kernel);
        }
        Ok(())
    }

    pub fn select(&mut self, package: &str) -> Result<()> {
        ensure!(
            self.config.modules.contains_key(package),
            "unselected package {package}"
        );
        self.native.retain(|name, _| name == package);
        self.config.modules.retain(|name, _| name == package);
        let prefix = format!("{package}/");
        self.dependencies
            .retain(|d| d.starts_with(&format!("{package}@")));
        self.connections.retain(|k, _| k.starts_with(&prefix));
        self.config.product.kind = Kind::Modules;
        Ok(())
    }

    pub fn isa(&self) -> Isa {
        self.config.product.targets[0]
    }
    pub fn profile(&self) -> &'static str {
        if self.config.product.profile == Profile::Debug {
            "debug"
        } else {
            "release"
        }
    }
    pub fn output(&self, kind: &str) -> PathBuf {
        self.root
            .join("target")
            .join(kind)
            .join(&self.config.product.name)
            .join(self.profile())
            .join(self.isa().name())
    }
}
