//! A signed B-side volume cache page and loopback connection. The native
//! controller owns the upstream stream. Linux still owns all of its FDs.
use super::*;

pub(super) struct Relay {
    block: u64,
    cold: Option<u64>,
    fetching: bool,
    pub generation: u64,
    part: u64,
    socket: u64,
    pub accepting: bool,
    direct: bool,
}

impl Relay {
    pub fn new(data: &[u8], file: &FilePermit) -> Check<Self> {
        let block = u32::from_le_bytes(data.try_into().map_err(|_| "Linux cache descriptor")?)
            as u64
            * PAGE;
        if file.node != 2 || block == 0 || block >= SMALL || file.access != 3 {
            return Err("Linux cache grant");
        }
        Ok(Self {
            block,
            cold: None,
            fetching: false,
            generation: 0,
            part: 0,
            socket: 0,
            accepting: false,
            direct: false,
        })
    }

    pub fn with_cold(data: &[u8], file: &FilePermit, direct: bool) -> Check<Self> {
        let (page, last) = data.split_first_chunk::<4>().ok_or("missing first block")?;
        let mut r = Self::new(page, file)?;
        let offset =
            u32::from_le_bytes(last.try_into().map_err(|_| "cold descriptor")?) as u64 * PAGE;
        if offset == 0 || offset >= SMALL || offset == r.block {
            return Err("cold block");
        }
        r.direct = direct;
        r.cold = Some(offset);
        Ok(r)
    }
    pub fn fault(&mut self, tid: u64, f: &Frame, p: &mut Packet) -> Check<bool> {
        let arg = |i: usize| f.regs[machine::INPUTS[i]];
        if self.cold.is_none() || tid != 1 || f.regs[machine::NUMBER] != SYS_PREAD {
            return Ok(false);
        }
        if self.generation != 42
            || self.fetching
            || self.part != 0
            || arg(0) != 5
            || arg(2) != 4096
            || arg(3) != 16384
        {
            return Err("unexpected cold read");
        }
        self.fetching = true;
        p.fill(0);
        p[0] = u64::MAX - 5;
        log(format_args!(
            "GLENDA:COLD B trap tid=1 fd=5 offset=16384 bytes=4096"
        ));
        Ok(true)
    }
    pub fn validate(&self, pages: &[u8]) -> Check<()> {
        if let Some(block) = self.cold
            && !pages.chunks_exact(4100).any(|p| {
                u32::from_le_bytes(p[..4].try_into().unwrap()) as u64 * PAGE == block
                    && p[4..].iter().all(|b| *b == b'M')
            })
        {
            return Err("cold marker");
        }
        if pages.chunks_exact(4100).any(|p| {
            u32::from_le_bytes(p[..4].try_into().unwrap()) as u64 * PAGE == self.block
                && p[4..].iter().all(|b| *b == b'K')
        }) {
            Ok(())
        } else {
            Err("Linux cache marker")
        }
    }

    pub fn wait_for_aio(&self, op: u64) -> bool {
        op == if self.direct { 68 } else { 6 }
    }

    pub fn request(&mut self, h: &Host, p: &mut Packet) -> Check<u64> {
        let n = p[1];
        let data = p[4..].as_mut_ptr().cast::<u8>();
        if self.fetching && p[0] != 12 {
            return Err("cold load pending");
        }
        let result = match p[0] {
            // Methods above the 64-bit capability mask are private to the
            // embedded controller. No resident service can call them via gate.
            op @ 64..=71 if self.direct => {
                if matches!(op, 67 | 68) && !(1..=1024).contains(&n) {
                    return Err("stream proxy length");
                }
                if op == 67 {
                    // SAFETY: Same disjoint synchronous loan as relay send.
                    unsafe { core::ptr::copy_nonoverlapping(data, LOAN as *mut u8, n as usize) };
                }
                let status = h.call(15, op, [p[2], n, 0, 0]);
                if op == 68 && status > 0 {
                    if status > n as i64 {
                        return Err("stream proxy overflow");
                    }
                    // SAFETY: Copy only the initialized prefix into the packet.
                    unsafe {
                        core::ptr::copy_nonoverlapping(LOAN as *const u8, data, status as usize)
                    };
                }
                status
            }
            12 if self.fetching && n == self.part && n < 4 && p[2] == 42 => {
                let block = self.cold.ok_or("cold grant")?;
                let page = (h.layout.volume_va + block + n * 1024) as *mut u8;
                // SAFETY: the signed private volume page is disjoint from
                // the request. Linux cannot resume until all four chunks arrive.
                unsafe { core::ptr::copy_nonoverlapping(data, page, 1024) };
                self.part = (n + 1) % 4;
                if self.part == 0 {
                    self.cold = None;
                    self.fetching = false
                }
                1024
            }
            10 | 11 if n < 4 => {
                let page = (h.layout.volume_va + self.block + n * 1024) as *mut u8;
                if p[0] == 10 {
                    let wanted = match self.generation {
                        0 => 40,
                        40 => 42,
                        _ => return Err("cache epoch"),
                    };
                    if n != self.part || p[2] != wanted {
                        return Err("cache refresh order");
                    }
                    // SAFETY: The approved ext4 data block is in the private
                    // volume. No Linux CPU or service runs during this copy.
                    unsafe { core::ptr::copy_nonoverlapping(data, page, 1024) };
                    self.part = (n + 1) % 4;
                    if self.part == 0 {
                        self.generation = wanted;
                    }
                } else {
                    if self.generation != 42 {
                        return Err("readback before COMMIT");
                    }
                    // SAFETY: Same disjoint ranges as above, with reverse direction.
                    unsafe { core::ptr::copy_nonoverlapping(page, data, 1024) };
                }
                1024
            }
            1 if self.socket == 0 && self.accepting => {
                let id = h.call(15, 1, [1, 0, 0, 0]);
                if id <= 0 {
                    return Err("relay socket");
                }
                self.socket = id as u64;
                let status = h.call(15, 4, [self.socket, (0x7f000001 << 16) | 18080, 0, 0]);
                if status != 0 && status != -115 {
                    return Err("relay connect");
                }
                self.accepting = false;
                0
            }
            2 if self.socket != 0 => {
                let status = h.call(15, 2, [self.socket, 0, 0, 0]);
                self.socket = 0;
                status
            }
            op @ (5 | 6) if self.socket != 0 && (1..=1024).contains(&n) => {
                if op == 5 {
                    // SAFETY: A synchronous private service loan, separate
                    // from the controller packet. Both ranges cover n.
                    unsafe { core::ptr::copy_nonoverlapping(data, LOAN as *mut u8, n as usize) };
                }
                let status = h.call(15, op, [self.socket, n, 0, 0]);
                if status > n as i64 {
                    return Err("relay length");
                }
                if op == 6 && status > 0 {
                    // SAFETY: Only the initialized receive prefix is copied.
                    unsafe {
                        core::ptr::copy_nonoverlapping(LOAN as *const u8, data, status as usize)
                    };
                }
                status
            }
            _ => return Err("relay command"),
        };
        p[0] = result as u64;
        Ok(4)
    }

    pub fn runnable(&self) -> bool {
        self.generation != 0 && self.part == 0 && !self.fetching
    }
    pub fn retired(&self) -> bool {
        self.generation == 42 && self.socket == 0 && self.cold.is_none()
    }
}
