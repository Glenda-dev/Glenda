//! Tree-local resident ABI. Module file IDs are sorted by name, while
//! call slots and their admissible directions are stable in this ABI.
use crate::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const ROLES: [&str; 25] = [
    "",
    "execution",
    "memory",
    "ext4",
    "vfs",
    "storage",
    "virtio-blk",
    "console",
    "unix-process",
    "unix-files",
    "unix-terminal",
    "communication",
    "unix-wait",
    "unix-socket",
    "time",
    "network",
    "linux-persona",
    "system",
    "device",
    "virtio-net",
    "domain",
    "event",
    "partition",
    "resource",
    "views",
];

/// Compiled matching data, restricted to approved roles at publication.
/// The bus bits follow GVD1. These rows contain no platform addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Driver {
    pub name: &'static str,
    pub id: u16,
    pub transports: u8,
}

pub const DRIVERS: &[Driver] = include!(concat!(env!("OUT_DIR"), "/drivers.rs"));

/// Publish the driver rows present in this product into a private control
/// page. Role zero is reserved. Revision 7 assigns no explicit priority.
/// The registry rejects equally ranked candidates for a single provider.
pub fn catalog(approved: u64, output: &mut [u64; 64]) {
    output[0] = 0;
    for driver in DRIVERS {
        if let Some(role) = ROLES.iter().position(|&name| name == driver.name)
            && role != 0 && approved & (1 << role) != 0
        {
            output[0] += 1;
            output[output[0] as usize] = role as u64
                | u64::from(driver.transports) << 8 | u64::from(driver.id) << 32;
        }
    }
}

/// Sorted by caller, then callee. Concrete method masks come from the
/// IDL rights on the explicitly bound product ports.
pub const LINKS: [(u64, u64); 27] = [
    (4, 3),
    (5, 6),
    (9, 4),
    (9, 8),
    (9, 10),
    (9, 11),
    (9, 13),
    (9, 24),
    (10, 7),
    (12, 9),
    (12, 14),
    (12, 21),
    (13, 15),
    (15, 19),
    (16, 1),
    (16, 4),
    (16, 8),
    (16, 9),
    (16, 10),
    (16, 12),
    (16, 13),
    (17, 18),
    (17, 20),
    (17, 22),
    (17, 23),
    (24, 8),
    (24, 13),
];

pub type Routes = [[u64; 3]; LINKS.len()];

#[derive(Deserialize, Serialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct Policy<'a> {
    /// SHA-256 of the resolved ports, protocol versions, schema digests and method sets.
    pub catalog: &'a str,
    pub routes: Routes,
}

impl Policy<'_> {
    /// The host and target enforce the same shape. Privileged transport
    /// methods and bootstrap edges cannot be widened by configuration.
    pub fn validate(&self) -> Result<()> {
        for (&[from, to, methods], pair) in self.routes.iter().zip(LINKS) {
            if (from, to) != pair || methods == 0 || methods & 1 != 0 {
                return Err("invalid resident binding");
            }
            let constraint = match (from, to) {
                (17, 18 | 22) => 0x1e,
                (17, 20) => 0x3e,
                (17, 23) => 0x7e,
                (5, 6) => 0x70,
                (15, 19) => 0x2e,
                (10, 7) => 0x1c,
                _ => continue,
            };
            if methods != constraint {
                return Err("invalid privileged method set");
            }
        }
        Ok(())
    }

    pub(super) fn digest(&self) -> Result<[u8; 32]> {
        self.validate()?;
        let mut descriptor = [0; 32];
        hex::decode_to_slice(self.catalog, &mut descriptor).map_err(|_| "binding digest")?;
        let mut digest = Sha256::new();
        digest.update(descriptor);
        for word in self.routes.as_flattened() {
            digest.update(word.to_le_bytes());
        }
        Ok(digest.finalize().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_slot_is_unique_and_names_an_approved_module() {
        let mut names = [""; crate::NAMES.len()];
        names.copy_from_slice(&ROLES[1..]);
        names.sort_unstable();
        assert_eq!(names, crate::NAMES);
        assert!(LINKS.is_sorted() && LINKS.windows(2).all(|v| v[0] != v[1]));
        for (from, to) in LINKS {
            for index in [from, to] {
                assert!((1..ROLES.len()).contains(&(index as usize)));
            }
            assert_ne!(from, to);
        }
    }
}

#[test]
fn driver_personalities_are_limited_to_approved_roles() {
    let mut rows=[0;64];
    catalog(0,&mut rows);
    assert_eq!(rows[0],0);
    for (role,id) in [(6,2),(19,1)] {
        catalog(1<<role,&mut rows);
        assert_eq!(&rows[..2],&[1, role | 3<<8 | id<<32]);
    }
    catalog((1<<6)|(1<<19), &mut rows);
    assert_eq!(rows[0],2);
}
