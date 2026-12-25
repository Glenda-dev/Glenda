//! Closed-world Step diagnostic only. The generic ELF loader knows nothing
//! about these roles. The signer and the diagnostic gateway independently
//! match the reviewed, relocated RX page before enabling synchronous calls.
use super::{EM_AARCH64, EM_RISCV, EM_X86_64, Image, PAGE, Result, matches_digest};

pub const LLGO: &str = "36993b18d86e4b77221249972831fdeec2773038";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bound {
    // Local bytes in glenda_entry, glenda_handle and glenda_chain_call.
    frames: [u64; 3],
    link: u64,
}
impl Bound {
    pub fn frames(self) -> [u64; 3] {
        self.frames
    }
    /// The direct C callbacks enter the gateway with two live links.
    pub fn direct(self) -> u64 {
        self.frames[0] + 2 * self.link
    }
    /// The handler calls the adapter, which pops its own frame before
    /// tail-branching into Rust. A tail call by the handler drops its frame too.
    pub fn body(self) -> u64 {
        self.direct() + self.frames[1] + self.link
    }
    pub fn peak(self) -> u64 {
        self.body() + self.frames[2]
    }
}

struct Reviewed {
    entry: u64,
    rx: &'static str,
    frames: [u64; 3],
}

// Manual review v1: NewGen LLGo above, LLVM/Clang/LLD 23.1.7, Step v1
// shadow bridge. Only upgrade after reviewing the final disassembly, not
// by accepting fresh digests during a build.
#[rustfmt::skip]
const AARCH64: [Reviewed;4] = [
    Reviewed { entry: 0x12c8, rx: "76f435b518c7ab6f714a2a8dca049a91836db6e49c78c6ebbefd32928f25c4e7", frames: [64, 16, 0] },
    Reviewed { entry: 0x12e8, rx: "089773f867b4d7ed91d8c2b90216f9a62f2fd631bcea98bd4daf3e6fa653cdd7", frames: [64, 16, 0] },
    Reviewed { entry: 0x12cc, rx: "587bf92396f9cf7dee6ddd8d6d6ef9c4767836f981ecf1e7e23feb172385d0b6", frames: [64, 16, 0] },
    Reviewed { entry: 0x12bc, rx: "e8a8080daa5ee8d150d8e2a27f9354a31ee8472d692250098d1983792e2f3f6b", frames: [64, 16, 0] },
];
#[rustfmt::skip]
const RISCV64: [Reviewed;4] = [
    Reviewed { entry: 0x12f2, rx: "050c3e0c70c32671628e683d36c2c89a8ca29b53dbe0acbefdd4fd222ce656bc", frames: [48, 16, 0] },
    Reviewed { entry: 0x1308, rx: "c7306242cfb519a94ec775f5f3d249bff4654f353098f7f9c0a86bd348aebf80", frames: [64, 16, 0] },
    Reviewed { entry: 0x12f0, rx: "24fa1b5fdaa7200c291ca69ac9837acd095460a93f279a3601a8f49c615100d1", frames: [48, 16, 0] },
    Reviewed { entry: 0x12e6, rx: "8ffd761f65f728ca95c5a9cd3f2c8b2f64eeab094117b3bf67621a9fcc371a34", frames: [48, 16, 0] },
];
#[rustfmt::skip]
const X86_64: [Reviewed;4] = [
    Reviewed { entry: 0x12d0, rx: "e1ea4355fca2c18b5f9ef45640bcd56368d7977f35c52df91626a1dd07b5a7dd", frames: [56, 8, 8] },
    Reviewed { entry: 0x1300, rx: "1925cab09858f8120c73368195440cfcda25acb45ab0d727e3adb58a33307843", frames: [40, 24, 8] },
    Reviewed { entry: 0x12d0, rx: "e4093ab1631c1e5681fc154a8dad35b566ac954bae7368a468eb044aa9a21228", frames: [40, 8, 8] },
    Reviewed { entry: 0x12d0, rx: "c61ef91e65a1d6ebe973e7f54f7850213931c7c36a9dd048aad84d3ee82331bf", frames: [40, 24, 8] },
];

/// Apply only to authenticated, already materialized Step modules. Use
/// neither symbols, section headers nor module-provided stack metadata.
pub fn admit(machine: u16, role: usize, base: u64, image: &Image, memory: &[u8]) -> Result<Bound> {
    let (table, link) = match machine {
        EM_AARCH64 => (&AARCH64, 0),
        EM_RISCV => (&RISCV64, 0),
        EM_X86_64 => (&X86_64, 8),
        _ => return Err("Step ISA"),
    };
    let review = table.get(role).ok_or("Step role")?;
    let pages = [1, 5, 3, 3];
    if image.entry.checked_sub(base) != Some(review.entry)
        || image.segments.len() != pages.len()
        || image
            .segments
            .iter()
            .enumerate()
            .any(|(i, s)| s.offset != i as u64 * PAGE || s.bytes != PAGE || s.flags != pages[i])
        || memory.len() < 4 * PAGE as usize
        || !matches_digest(&memory[4096..8192], review.rx)
        || memory[12288..16384].iter().any(|&v| v != 0)
    {
        return Err("unreviewed Step image");
    }
    Ok(Bound {
        frames: review.frames,
        link,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_target_or_role_has_no_fallback() {
        let image = Image {
            entry: 4096,
            name: "",
            segments: arrayvec::ArrayVec::new(),
        };
        assert_eq!(admit(0, 0, 4096, &image, &[]), Err("Step ISA"));
        assert_eq!(admit(EM_AARCH64, 4, 4096, &image, &[]), Err("Step role"));
    }
    #[test]
    fn amd64_live_links_are_not_in_stack_size_records() {
        let b = Bound {
            frames: X86_64[1].frames,
            link: 8,
        };
        assert_eq!((b.direct(), b.body(), b.peak()), (56, 88, 96));
    }
}
