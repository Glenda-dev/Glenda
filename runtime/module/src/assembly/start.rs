//! Build GMS1 only from grants already installed in the destination space.
//! The host must hold the mapping and grant leases across this call and
//! publication. A successful write conveys no capability on its own.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grant {
    pub kind: u16,
    pub class: u16,
    pub index: u32,
    pub handle: u64,
    pub rights: u64,
    pub binding_gen: u64,
}

/// The trusted backend resolves (instance, generation, local H) against the
/// current binding, including partition, role and port. An absent, stale,
/// unauthorized or revoked installation must not return a match.
pub struct Installed {
    pub instance: u64,
    pub generation: u64,
    pub grant: Grant,
    pub admin: bool,
}

pub struct Start {
    pub instance: u64,
    pub generation: u64,
    pub table: u64,
    pub metadata: u64,
    pub tls_base: u64,
    pub tls_stride: u64,
}

impl Start {
    pub fn write(
        &self,
        out: &mut [u8],
        module: Module<'_>,
        plan: Instance,
        description: Description,
        grants: &[Grant],
        mut lookup: impl FnMut(u64) -> Option<Installed>,
    ) -> Result<usize> {
        let cap = description.cap_limit as u64;
        check(
            out.len() as u64 == 80 + 32 * cap
                && grants.len() as u64 <= cap
                && out.iter().all(|&v| v == 0),
            "GMS1 reservation",
        )?;
        check(
            self.instance != 0
                && self.generation != 0
                && self.table != 0
                && self.metadata != 0
                && self.table % 8 == 0
                && self.metadata % 8 == 0
                && plan.id == module.id
                && plan.threads != 0
                && u32::from(plan.role) == description.role
                && module
                    .contract
                    .machines()
                    .any(|v| v == description.abi.machine),
            "invalid start identity",
        )?;
        let user = module.contract.mode == 1;
        if user {
            check(
                self.tls_base == 0 && self.tls_stride == 0,
                "user TLS geometry",
            )?;
        } else {
            check(
                self.tls_base != 0
                    && self.tls_stride != 0
                    && self
                        .tls_stride
                        .checked_mul(plan.threads.into())
                        .and_then(|x| x.checked_add(self.tls_base))
                        .is_some(),
                "kernel TLS geometry",
            )?;
        }
        let mut life = false;
        for (i, &g) in grants.iter().enumerate() {
            let actual = lookup(g.handle).ok_or("uninstalled start grant")?;
            check(
                !actual.admin
                    && actual.instance == self.instance
                    && actual.generation == self.generation
                    && actual.grant == g
                    && g.handle != 0
                    && g.binding_gen != 0
                    && (1..=9).contains(&g.class)
                    && g.rights != 0
                    && g.rights >> 20 == 0,
                "unauthorized start grant",
            )?;
            check(
                grants[..i].iter().all(|p| {
                    p.handle != g.handle && (g.kind == 4 || (g.kind, g.index) != (p.kind, p.index))
                }),
                "duplicate start grant",
            )?;
            let index = g.index as usize;
            let endpoint = g.class == 6;
            let recv = endpoint && g.rights & (1 << 11) != 0;
            let valid = match g.kind {
                1 => {
                    life = true;
                    recv && index == 0
                }
                2 => {
                    endpoint
                        && g.rights & (1 << 10) != 0
                        && g.rights & ((1 << 11) | (1 << 15) | 16) == 0
                        && module
                            .contract
                            .imports()
                            .nth(index)
                            .is_some_and(|p| matches!(p.target, Target::Service(_)))
                }
                3 => recv && index < module.contract.exports().len(),
                4 => module
                    .contract
                    .imports()
                    .nth(index)
                    .is_some_and(|p| !matches!(p.target, Target::Service(_))),
                5 => true,
                _ => false,
            };
            check(valid, "grant does not match port")?;
        }
        check(!user || life, "user lifecycle receiver missing")?;
        let used = 80 + 32 * grants.len();
        let size = u32::try_from(used).map_err(|_| "start length overflow")?;
        out[..8].copy_from_slice(b"GMS1\x01\0\0\0");
        out[8..12].copy_from_slice(&size.to_le_bytes());
        out[12..16].copy_from_slice(&(grants.len() as u32).to_le_bytes());
        for (slot, value) in out[16..64].chunks_exact_mut(8).zip([
            self.instance,
            self.generation,
            self.table,
            self.metadata,
            self.tls_base,
            self.tls_stride,
        ]) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
        out[64..68].copy_from_slice(&plan.threads.to_le_bytes());
        out[68..72].copy_from_slice(&description.role.to_le_bytes());
        for (slot, g) in out[80..used].chunks_exact_mut(32).zip(grants) {
            slot[..2].copy_from_slice(&g.kind.to_le_bytes());
            slot[2..4].copy_from_slice(&g.class.to_le_bytes());
            slot[4..8].copy_from_slice(&g.index.to_le_bytes());
            slot[8..16].copy_from_slice(&g.handle.to_le_bytes());
            slot[16..24].copy_from_slice(&g.rights.to_le_bytes());
            slot[24..].copy_from_slice(&g.binding_gen.to_le_bytes());
        }
        Ok(used)
    }
}
