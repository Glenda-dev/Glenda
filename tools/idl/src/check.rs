//! Resolve names, compute wire layouts and check the limits of core ABI 1.

use super::*;

impl Catalog {
    /// Resolve a file-local or explicitly imported declaration to its owner.
    pub(crate) fn owner<'a>(
        &'a self,
        current: &'a str,
        reference: &'a str,
    ) -> Result<(&'a str, &'a str)> {
        match reference.split_once('.') {
            Some((alias, name)) => {
                let target = self.libraries[current]
                    .imports
                    .get(alias)
                    .with_context(|| format!("{current}: unknown import {alias}"))?;
                Ok((target, name))
            }
            None => Ok((current, reference)),
        }
    }

    pub(crate) fn definition<'a>(
        &'a self,
        current: &str,
        reference: &str,
    ) -> Result<&'a Definition> {
        let (owner, name) = self.owner(current, reference)?;
        self.libraries[owner]
            .types
            .get(name)
            .with_context(|| format!("unknown type {reference} in {current}"))
    }

    pub(crate) fn validate(&mut self) -> Result<()> {
        let mut pending: BTreeSet<_> = self.libraries.keys().cloned().collect();
        for (id, lib) in &self.libraries {
            for imported in lib.imports.values() {
                ensure!(
                    pending.contains(imported),
                    "{id}: missing imported library {imported}"
                );
            }
        }
        while !pending.is_empty() {
            let id = pending
                .iter()
                .find(|id| {
                    self.libraries[*id]
                        .imports
                        .values()
                        .all(|target| !pending.contains(target))
                })
                .cloned()
                .with_context(|| format!("cyclic IDL imports: {pending:?}"))?;
            let mut lib = self.libraries[&id].clone();
            let mut layouts = Layouts::new(self);
            for name in lib.types.keys() {
                if matches!(lib.types[name], Definition::Struct(_)) {
                    layouts.named(&id, name)?;
                }
            }
            for (name, def) in &mut lib.types {
                if let Definition::Struct(fields) = def {
                    *fields = layouts.fields.remove(&(id.clone(), name.clone())).unwrap();
                }
            }
            for (name, protocol) in &mut lib.protocols {
                for method in protocol.methods.values_mut() {
                    layouts
                        .method(&id, method)
                        .with_context(|| format!("{id}: {name}.{}", method.name))?;
                }
            }
            let imports: Vec<_> = lib
                .imports
                .values()
                .map(|target| &self.libraries[target].digest)
                .collect();
            lib.digest = digest(("glenda-idl-v1", &id, &lib, imports))?;
            pending.remove(&id);
            self.libraries.insert(id, lib);
        }
        Ok(())
    }
}

struct Layouts<'a> {
    catalog: &'a Catalog,
    active: BTreeSet<(String, String)>,
    fields: BTreeMap<(String, String), Vec<Field>>,
}

impl<'a> Layouts<'a> {
    fn new(catalog: &'a Catalog) -> Self {
        Self {
            catalog,
            active: BTreeSet::new(),
            fields: BTreeMap::new(),
        }
    }

    // Returns (encoded bytes, fits one scalar argument or result word).
    fn layout(&mut self, id: &str, ty: &Type) -> Result<(u32, bool)> {
        match ty {
            Type::Scalar(name) => Ok((scalar_size(name), true)),
            Type::Named(reference) => {
                let (owner, name) = self.catalog.owner(id, reference)?;
                self.named(owner, name)
            }
            Type::Array(item, n) => {
                let (size, _) = self.layout(id, item)?;
                Ok((size.checked_mul(*n).context("array size overflow")?, false))
            }
            _ => bail!("expected a value type"),
        }
    }

    fn named(&mut self, id: &str, name: &str) -> Result<(u32, bool)> {
        let fields = match self.catalog.definition(id, name)? {
            Definition::Enum(_) => return Ok((4, true)),
            Definition::Error(_) => bail!("error set {name} used as a value"),
            Definition::Struct(fields) => fields,
        };
        let key = (id.to_owned(), name.to_owned());
        if let Some(fields) = self.fields.get(&key) {
            let last = fields.last().context("empty struct")?;
            return Ok((last.offset + last.bytes, false));
        }
        ensure!(
            self.active.insert(key.clone()),
            "recursive layout of {name}"
        );
        ensure!(
            self.active.len() <= 64,
            "type nesting exceeds compiler capacity"
        );
        let mut fields = fields.clone();
        let mut offset = 0u32;
        for field in &mut fields {
            field.offset = offset;
            field.bytes = self.layout(id, &field.ty)?.0;
            offset = offset
                .checked_add(field.bytes)
                .context("struct size overflow")?;
        }
        self.active.remove(&key);
        self.fields.insert(key, fields);
        Ok((offset, false))
    }

    fn client(&self, id: &str, protocol: &str, rights: &str) -> Result<()> {
        let (owner, name) = self.catalog.owner(id, protocol)?;
        let proto = self.catalog.libraries[owner]
            .protocols
            .get(name)
            .with_context(|| format!("unknown client protocol {protocol}"))?;
        ensure!(
            proto.rights.contains_key(rights),
            "unknown rights {protocol}.{rights}"
        );
        Ok(())
    }

    fn method(&mut self, id: &str, method: &mut Method) -> Result<()> {
        if let Some(error) = &method.errors {
            ensure!(
                matches!(self.catalog.definition(id, error)?, Definition::Error(_)),
                "{error} is not an error set"
            );
        }
        let grant = matches!(method.result, Type::Grant { .. });
        method.operation_id = grant || method.retry == Retry::Deduplicated;
        let mut bytes: u32 = if method.operation_id { 16 } else { 0 };
        let mut scalar = !method.operation_id;
        let mut counts = BTreeSet::new();
        let mut cap_slot = 0;
        let mut buffer_slot = method
            .params
            .iter()
            .filter(|p| matches!(p.ty, Type::Client { .. } | Type::Cap { .. }))
            .count() as u32;
        ensure!(buffer_slot <= 16, "too many capability attachments");
        for param in &mut method.params {
            match &param.ty {
                Type::Buffer { count, .. } => {
                    ensure!(
                        counts.contains(count),
                        "length {count} must be an earlier u32 parameter"
                    );
                    param.offset = buffer_slot;
                    buffer_slot += 1;
                    ensure!(buffer_slot <= 64, "too many attachments");
                }
                Type::Client { protocol, rights } => {
                    self.client(id, protocol, rights)?;
                    param.offset = cap_slot;
                    cap_slot += 1;
                }
                Type::Cap { object, rights } => {
                    check_capability(object, rights)?;
                    param.offset = cap_slot;
                    cap_slot += 1;
                }
                ty => {
                    if matches!(ty, Type::Scalar(name) if name == "u32") {
                        counts.insert(param.name.clone());
                    }
                    let (size, word) = self.layout(id, ty)?;
                    scalar &= word;
                    param.offset = bytes;
                    param.bytes = size;
                    bytes = bytes.checked_add(size).context("request size overflow")?;
                    ensure!(bytes <= 64, "request exceeds 64 bytes");
                }
            }
            scalar &= !param.ty.resource();
        }
        method.request_bytes = bytes;
        method.reply_bytes = match &method.result {
            Type::Empty => 0,
            Type::Grant { protocol, rights } => {
                self.client(id, protocol, rights)?;
                16
            }
            ty => {
                let (size, word) = self.layout(id, ty)?;
                scalar &= word;
                if word { 0 } else { size }
            }
        };
        ensure!(method.reply_bytes <= 64, "response exceeds 64 bytes");
        method.short = scalar && method.params.len() <= 2;
        method.call = scalar && method.params.len() <= 3;
        Ok(())
    }
}

pub(crate) fn scalar_size(name: &str) -> u32 {
    match name {
        "bool" | "u8" | "i8" => 1,
        "u16" | "i16" => 2,
        "u32" | "i32" => 4,
        "u64" | "i64" => 8,
        _ => unreachable!("the parser accepts only built-in scalars"),
    }
}

// Intersection of object rights (core §6.2) and transient attachment rights (§8.2).
fn check_capability(object: &str, rights: &BTreeSet<String>) -> Result<()> {
    let allowed: &[&str] = match object {
        "Untyped" | "CSpace" => &[],
        "Frame" => &["R", "W", "X", "MAP"],
        "AddressSpace" => &["R", "W", "MAP"],
        "Thread" => &["R", "W", "SIGNAL", "WAIT"],
        "Endpoint" => &["SEND", "WAIT"],
        "Notification" => &["SIGNAL", "WAIT"],
        "PageTable" => &["MAP"],
        "VCPU" => &["R", "W", "SIGNAL"],
        _ => bail!("unknown capability object {object}"),
    };
    for right in rights {
        ensure!(
            right == "Q" || allowed.contains(&right.as_str()),
            "cannot borrow {object}.{right}"
        );
    }
    Ok(())
}
