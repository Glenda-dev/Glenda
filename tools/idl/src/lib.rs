//! Host-side compiler for Glenda IDL v1.
//!
//! Compile a complete set of libraries before resolving product bindings. The
//! catalog contains public contracts, never the authority of a running session.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::{fs, path::Path};

use anyhow::{Context, Result, bail, ensure};
use semver::{Version, VersionReq};
use serde::Serialize;
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

mod check;
mod generate;
mod parser;
pub mod wire;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Catalog {
    pub libraries: BTreeMap<String, Library>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Library {
    pub imports: BTreeMap<String, String>,
    pub types: BTreeMap<String, Definition>,
    pub protocols: BTreeMap<String, Protocol>,
    pub digest: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Definition {
    Struct(Vec<Field>),
    Enum(BTreeMap<String, u32>),
    Error(BTreeMap<String, u32>),
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Protocol {
    pub methods: BTreeMap<u32, Method>,
    pub reserved: BTreeSet<u32>,
    pub rights: BTreeMap<String, Vec<u32>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Method {
    pub name: String,
    pub params: Vec<Field>,
    pub result: Type,
    pub errors: Option<String>,
    pub retry: Retry,
    pub operation_id: bool,
    pub request_bytes: u32,
    pub reply_bytes: u32,
    pub short: bool,
    pub call: bool,
}

impl Method {
    /// Only a layout prerequisite. Local entry admission requires independent
    /// instance, authorization, compiler and runtime checks.
    pub fn fixed_values(&self) -> bool {
        !self.operation_id && self.params.iter().all(|p| !p.ty.resource())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Field {
    pub name: String,
    pub ty: Type,
    /// Payload offset for a value, attachment slot for a resource.
    pub offset: u32,
    pub bytes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Type {
    Empty,
    Scalar(String),
    Named(String),
    Array(Box<Type>, u32),
    Buffer {
        direction: Direction,
        count: String,
    },
    Cap {
        object: String,
        rights: BTreeSet<String>,
    },
    Client {
        protocol: String,
        rights: String,
    },
    Grant {
        protocol: String,
        rights: String,
    },
}

impl Type {
    fn resource(&self) -> bool {
        matches!(
            self,
            Self::Buffer { .. } | Self::Cap { .. } | Self::Client { .. }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    In,
    Out,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Retry {
    Never,
    Idempotent,
    Deduplicated,
}

/// Effective rights for one consumer. These do not replace runtime checks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Binding {
    pub identity: String,
    pub methods: Vec<u32>,
    pub digest: String,
}

impl Catalog {
    /// Read only .idl files. Missing, unreadable and malformed inputs fail closed.
    pub fn load(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        ensure!(dir.is_dir(), "missing IDL directory {}", dir.display());
        let mut parser = parser::Compiler::default();
        for entry in WalkDir::new(dir).sort_by_file_name() {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "idl") {
                ensure!(
                    entry.file_type().is_file(),
                    "invalid IDL path {}",
                    path.display()
                );
                let text = fs::read_to_string(path).with_context(|| path.display().to_string())?;
                parser
                    .add(&text)
                    .with_context(|| path.display().to_string())?;
            }
        }
        parser.finish()
    }

    /// Compile UTF-8 sources in memory. Library identity is independent of order.
    pub fn compile<'a>(files: impl IntoIterator<Item = &'a str>) -> Result<Self> {
        let mut parser = parser::Compiler::default();
        for (i, text) in files.into_iter().enumerate() {
            parser
                .add(text)
                .with_context(|| format!("source {}", i + 1))?;
        }
        parser.finish()
    }

    /// Canonical bytes committed by the reviewed .idl.sha256 entry. The
    /// library's own digest field is empty when computing its identity.
    pub fn snapshot_bytes(&self, id: &str) -> Result<Vec<u8>> {
        let mut library = self.libraries.get(id)
            .with_context(|| format!("unknown library {id}"))?.clone();
        let expected = std::mem::take(&mut library.digest);
        let imports = library.imports.values().map(|target| {
            self.libraries.get(target).map(|lib| &lib.digest)
                .with_context(|| format!("missing import {target}"))
        }).collect::<Result<Vec<_>>>()?;
        let bytes = serde_json::to_vec(&("glenda-idl-v1", id, library, imports))?;
        ensure!(format!("{:x}", Sha256::digest(&bytes)) == expected,
            "inconsistent snapshot for {id}");
        Ok(bytes)
    }

    /// Look up an exact, published interface such as glenda.storage.Block@1.2.0.
    pub fn protocol(&self, exact: &str) -> Result<&Protocol> {
        let (library, name, version) = split_interface(exact)?;
        Version::parse(version).context("expected an exact library version")?;
        let id = format!("{library}@{version}");
        self.libraries
            .get(&id)
            .and_then(|lib| lib.protocols.get(name))
            .with_context(|| format!("unknown interface {exact}"))
    }

    /// Resolve an unbound requirement to the highest matching declared version.
    pub fn resolve(
        &self,
        requirement: &str,
        rights: &str,
        only: Option<&[String]>,
    ) -> Result<Binding> {
        let (library, name, range) = split_interface(requirement)?;
        let req = VersionReq::parse(range)?;
        let mut versions = Vec::new();
        for (id, lib) in &self.libraries {
            let Some((base, version)) = id.split_once('@') else {
                continue;
            };
            if base == library && lib.protocols.contains_key(name) {
                let version = Version::parse(version)?;
                if req.matches(&version) {
                    versions.push(version);
                }
            }
        }
        versions.sort_unstable();
        let version = versions
            .last()
            .with_context(|| format!("no matching version of {requirement}"))?;
        self.bind(
            &format!("{library}.{name}@{version}"),
            requirement,
            rights,
            only,
        )
    }

    /// Verify a provider against a consumer requirement and narrow named rights.
    pub fn bind(
        &self,
        provided: &str,
        requirement: &str,
        rights: &str,
        only: Option<&[String]>,
    ) -> Result<Binding> {
        let (provider, name, version) = split_interface(provided)?;
        let (consumer, required, range) = split_interface(requirement)?;
        ensure!(
            provider == consumer
                && name == required
                && VersionReq::parse(range)?.matches(&Version::parse(version)?),
            "interface {provided} does not satisfy {requirement}"
        );
        let protocol = self.protocol(provided)?;
        let allowed = protocol
            .rights
            .get(rights)
            .with_context(|| format!("unknown rights {rights} for {provided}"))?;
        let methods = match only {
            None => allowed.clone(),
            Some(names) => {
                ensure!(!names.is_empty(), "only must not be empty");
                let mut selected = BTreeSet::new();
                for method in names {
                    let id = allowed
                        .iter()
                        .find(|id| protocol.methods[id].name == *method)
                        .with_context(|| format!("{provided}.{rights} does not permit {method}"))?;
                    ensure!(selected.insert(*id), "duplicate method in only: {method}");
                }
                selected.into_iter().collect()
            }
        };
        let digest = self.libraries[&format!("{provider}@{version}")]
            .digest
            .clone();
        Ok(Binding {
            identity: provided.to_owned(),
            methods,
            digest,
        })
    }

    /// Write normalized descriptions and language bindings to a derived directory.
    pub fn generate(&self, dir: impl AsRef<Path>) -> Result<()> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir)?;
        fs::write(
            dir.join("normalized.json"),
            serde_json::to_vec_pretty(self)?,
        )?;
        generate::emit(self, dir)
    }

    /// Compare every library and transitive import against reviewed snapshots.
    pub fn verify_snapshots(&self, dir: impl AsRef<Path>) -> Result<()> {
        for (id, lib) in &self.libraries {
            let path = dir.as_ref().join(snapshot_path(id)?);
            let expected = fs::read_to_string(&path).with_context(|| path.display().to_string())?;
            ensure!(expected == lib.snapshot(id), "IDL snapshot mismatch: {id}");
        }
        for entry in WalkDir::new(dir) {
            let entry = entry?;
            if entry.file_type().is_file()
                && entry.file_name().to_string_lossy().ends_with(".idl.sha256")
            {
                let filename = entry.file_name().to_string_lossy();
                let id = filename.trim_end_matches(".idl.sha256");
                ensure!(
                    self.libraries.contains_key(id),
                    "missing library for snapshot {id}"
                );
            }
        }
        Ok(())
    }

    /// Emit *candidate* snapshots for review. Builds never call this function.
    pub fn write_snapshots(&self, dir: impl AsRef<Path>) -> Result<()> {
        for (id, lib) in &self.libraries {
            let path = dir.as_ref().join(snapshot_path(id)?);
            fs::create_dir_all(path.parent().context("invalid snapshot path")?)?;
            fs::write(path, lib.snapshot(id))?;
        }
        Ok(())
    }
}

impl Library {
    fn snapshot(&self, id: &str) -> String {
        format!("{}  {id}\n", self.digest)
    }
}

fn snapshot_path(id: &str) -> Result<std::path::PathBuf> {
    let (name, _) = id.split_once('@').context("invalid library identity")?;
    let domain = name.rsplit('.').next().context("invalid library name")?;
    Ok(Path::new(domain).join(format!("{id}.idl.sha256")))
}

fn split_interface(id: &str) -> Result<(&str, &str, &str)> {
    let Some((full, version)) = id.split_once('@') else {
        bail!("missing version in interface {id}")
    };
    let Some((library, name)) = full.rsplit_once('.') else {
        bail!("missing protocol in interface {id}")
    };
    Ok((library, name, version))
}

fn digest(value: impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&value)?)))
}
