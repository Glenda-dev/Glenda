//! Reference checks for canonical messages, used on the host for conformance.
//!
//! Attachments describe facts confirmed by a transport. No number in this
//! module grants access or replaces a runtime check of source and generation.

use super::*;
use crate::check::scalar_size;

#[derive(Clone, Debug)]
pub struct Attachment<'a> {
    /// The authenticated capability or buffer shape from the binding.
    pub kind: &'a Type,
    /// Available bytes. Must be zero for capabilities.
    pub capacity: u64,
    pub until: u64,
}

#[derive(Clone, Debug)]
pub struct Request<'a> {
    pub service_op: u32,
    pub length: usize,
    pub payload: &'a [u8; 64],
    pub attachments: &'a [Attachment<'a>],
    pub now: u64,
    pub deadline: u64,
}

#[derive(Clone, Debug)]
pub struct Reply<'a> {
    pub status: i64,
    pub business: i64,
    pub value: u64,
    pub length: usize,
    pub payload: &'a [u8; 64],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Core(i64),
    Protocol(i64),
    Business(u32),
    Success,
}

fn word(bytes: &[u8]) -> u64 {
    let mut repr = [0u8; 8];
    repr[..bytes.len()].copy_from_slice(bytes);
    u64::from_le_bytes(repr)
}

fn canonical(payload: &[u8; 64], length: usize, expected: u32) -> Result<()> {
    ensure!(
        length == expected as usize && length <= 64,
        "wrong payload length"
    );
    ensure!(
        payload[length..].iter().all(|b| *b == 0),
        "nonzero payload tail"
    );
    Ok(())
}

impl Catalog {
    fn check_value(&self, id: &str, ty: &Type, data: &[u8]) -> Result<usize> {
        match ty {
            Type::Scalar(name) => {
                let size = scalar_size(name) as usize;
                ensure!(data.len() >= size, "truncated scalar");
                ensure!(name != "bool" || data[0] <= 1, "invalid boolean");
                Ok(size)
            }
            Type::Named(reference) => {
                let (owner, _) = self.owner(id, reference)?;
                match self.definition(id, reference)? {
                    Definition::Enum(values) => {
                        let raw = word(data.get(..4).context("truncated enum")?);
                        ensure!(
                            values.values().any(|n| u64::from(*n) == raw),
                            "invalid enum member"
                        );
                        Ok(4)
                    }
                    Definition::Struct(fields) => {
                        let mut used = 0;
                        for field in fields {
                            used += self.check_value(owner, &field.ty, &data[used..])?;
                        }
                        Ok(used)
                    }
                    Definition::Error(_) => bail!("unexpected error type"),
                }
            }
            Type::Array(item, count) => {
                let mut used = 0;
                for _ in 0..*count {
                    used += self.check_value(id, item, &data[used..])?;
                }
                Ok(used)
            }
            _ => bail!("not a value"),
        }
    }

    fn lookup<'a>(&'a self, binding: &Binding, number: u32) -> Result<(String, &'a Method)> {
        let protocol = self.protocol(&binding.identity)?;
        let (lib, _, version) = split_interface(&binding.identity)?;
        let id = format!("{lib}@{version}");
        ensure!(
            binding.digest == self.libraries[&id].digest,
            "incompatible binding"
        );
        let method = protocol.methods.get(&number).context("unknown method")?;
        ensure!(binding.methods.contains(&number), "method not granted");
        Ok((id, method))
    }

    /// Verify a copied request before dispatch. A positive result only checks
    /// the IDL shape and subset, never the service's operation-specific rules.
    pub fn check_request(&self, binding: &Binding, req: &Request<'_>) -> Result<()> {
        let (id, method) = self.lookup(binding, req.service_op)?;
        canonical(req.payload, req.length, method.request_bytes)?;
        if method.operation_id {
            ensure!(
                word(&req.payload[..8]) != 0 && word(&req.payload[8..16]) != 0,
                "invalid operation identity"
            );
        }
        let count = method.params.iter().filter(|p| p.ty.resource()).count();
        ensure!(req.attachments.len() == count, "wrong attachment count");
        for param in &method.params {
            let offset = param.offset as usize;
            if !param.ty.resource() {
                self.check_value(&id, &param.ty, &req.payload[offset..req.length])?;
                continue;
            }
            let attachment = &req.attachments[offset];
            ensure!(
                *attachment.kind == param.ty,
                "wrong attachment for {}",
                param.name
            );
            ensure!(
                attachment.until > req.now
                    && attachment.until < u64::MAX
                    && attachment.until <= req.deadline,
                "invalid attachment expiry"
            );
            if let Type::Buffer { count, .. } = &param.ty {
                let length_field = method
                    .params
                    .iter()
                    .find(|p| p.name == *count)
                    .context("missing count parameter")?;
                let start = length_field.offset as usize;
                let requested = word(&req.payload[start..start + 4]);
                ensure!(
                    requested > 0 && requested <= attachment.capacity,
                    "invalid buffer length"
                );
            } else {
                ensure!(attachment.capacity == 0, "capability with buffer length");
            }
        }
        Ok(())
    }

    /// Inspect a terminal reply after distinguishing core failures. A valid
    /// grant echo is only a receipt, never an installed endpoint.
    pub fn check_reply(
        &self,
        binding: &Binding,
        op: u32,
        operation: Option<&[u8; 16]>,
        reply: &Reply<'_>,
    ) -> Result<Outcome> {
        let (id, method) = self.lookup(binding, op)?;
        if reply.status != 0 {
            return Ok(Outcome::Core(reply.status));
        }
        if reply.business != 0 {
            ensure!(reply.value == 0, "error reply contains a value");
            canonical(reply.payload, reply.length, 0)?;
            if (-5..=-1).contains(&reply.business) {
                return Ok(Outcome::Protocol(reply.business));
            }
            let code = u32::try_from(reply.business).context("unknown protocol error")?;
            let name = method
                .errors
                .as_ref()
                .context("method declares no business errors")?;
            let Definition::Error(errors) = self.definition(&id, name)? else {
                bail!("invalid error set")
            };
            ensure!(
                errors.values().any(|v| *v == code),
                "unknown business error"
            );
            return Ok(Outcome::Business(code));
        }
        canonical(reply.payload, reply.length, method.reply_bytes)?;
        if method.reply_bytes != 0 || matches!(method.result, Type::Empty) {
            ensure!(reply.value == 0, "unexpected result word");
        }
        match &method.result {
            Type::Empty => (),
            Type::Grant { .. } => {
                let expected = operation.context("missing grant identity")?;
                ensure!(
                    word(&expected[..8]) != 0
                        && word(&expected[8..]) != 0
                        && &reply.payload[..16] == expected,
                    "invalid grant receipt"
                );
            }
            ty if method.reply_bytes > 0 => {
                self.check_value(&id, ty, reply.payload)?;
            }
            ty => {
                let raw = reply.value.to_le_bytes();
                let width = self.check_value(&id, ty, &raw)?;
                let signed = matches!(ty, Type::Scalar(name) if name.starts_with('i'));
                let fill = if signed && raw[width - 1] & 0x80 != 0 {
                    0xff
                } else {
                    0
                };
                ensure!(
                    raw[width..].iter().all(|b| *b == fill),
                    "noncanonical scalar extension"
                );
            }
        }
        Ok(Outcome::Success)
    }
}
