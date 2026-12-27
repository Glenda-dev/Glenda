//! Per-root launch restrictions. These come only from immutable, approved
//! archive members. A mutable file in the application's Unix view cannot
//! expand a capability or choose a different listening endpoint.
use super::Root;

#[derive(Clone, Copy)]
pub(super) struct Policy {
    denied: u64,
    listener: Option<u64>,
    pub(super) eventfd: bool,
    pub(super) identity_endpoint: bool,
    pub(super) thread_limit: Option<usize>,
}

type Result<T> = core::result::Result<T, &'static str>;

impl Policy {
    pub(super) fn load(root: Root<'_>) -> Result<Self> {
        Self::parse(
            root.get(b"etc/glenda/grants").ok(),
            root.get(b"etc/glenda/listeners").ok(),
        )
    }

    fn parse(grants: Option<&[u8]>, listeners: Option<&[u8]>) -> Result<Self> {
        let mut p = Self {
            denied: 0,
            listener: None,
            eventfd: true,
            identity_endpoint: false,
            thread_limit: None,
        };
        if let Some(data) = grants {
            let mut seen_clock = false;
            for item in lines(data)?.split(|b| *b == b'\n') {
                let mask = match item {
                    b"bind unix.process.identity" if !p.identity_endpoint => {
                        p.identity_endpoint = true;
                        continue;
                    }
                    b"deny rt.images" => 1 << 1,
                    b"deny rt.threads" => 1 << 2,
                    b"deny unix.process" => 1 << 3,
                    b"deny unix.clock" => 1 << 4,
                    b"deny unix.files" => (1 << 5) | (7 << 12),
                    b"deny unix.memory" => 1 << 6,
                    b"deny unix.wait" => 1 << 8,
                    b"deny unix.socket" => 1 << 9,
                    b"deny rt.signals" => 1 << 10,
                    b"deny unix.terminal" => 1 << 11,
                    b"deny rt.ports" => 1 << 15,
                    _ if item.starts_with(b"thread-limit ") && p.thread_limit.is_none() => {
                        let text = &item[b"thread-limit ".len()..];
                        if text.is_empty()
                            || text.len() > 2
                            || text[0] == b'0'
                            || !text.iter().all(u8::is_ascii_digit)
                        {
                            return Err("invalid native thread limit");
                        }
                        let limit = text
                            .iter()
                            .fold(0usize, |n, c| n * 10 + usize::from(*c - b'0'));
                        if limit > 64 {
                            return Err("invalid native thread limit");
                        }
                        p.thread_limit = Some(limit);
                        continue;
                    }
                    b"deny eventfd" if p.eventfd => {
                        p.eventfd = false;
                        continue;
                    }
                    b"clock-domain 1" if !seen_clock => {
                        seen_clock = true;
                        continue;
                    }
                    _ if item.starts_with(b"clock-domain ") => {
                        return Err("incompatible native clock domain");
                    }
                    _ => return Err("unknown native grant restriction"),
                };
                if p.denied & mask != 0 {
                    return Err("duplicate native grant restriction");
                }
                p.denied |= mask;
            }
        }
        if let Some(data) = listeners {
            let data = lines(data)?;
            let (addr, text) = if let Some(port) = data.strip_prefix(b"0.0.0.0:") {
                (0u64, port)
            } else if let Some(port) = data.strip_prefix(b"10.0.2.15:") {
                (0x0a00_020fu64, port)
            } else {
                return Err("invalid native listen address");
            };
            if text.is_empty()
                || text.len() > 5
                || text[0] == b'0'
                || !text.iter().all(u8::is_ascii_digit)
            {
                return Err("invalid native listen port");
            }
            let port = text.iter().fold(0u64, |n, c| n * 10 + u64::from(*c - b'0'));
            if port > u16::MAX.into() {
                return Err("invalid native listen port");
            }
            p.listener = Some((addr << 16) | port);
        }
        if p.identity_endpoint && !p.allows(3) {
            return Err("identity endpoint requires unix.process");
        }
        Ok(p)
    }
    pub(super) fn allows(self, h: u64) -> bool {
        // Wait registration is not a substitute for the original resource
        // rights. Check at use time as well as when publishing the directory.
        if matches!(h, 46..=49) && self.denied & ((1 << 8) | (1 << 15)) != 0 {
            return false;
        }
        if h == 49 && self.denied & (1 << 5) != 0 {
            return false;
        }
        let bit = if (0x10000..0x8000_0000).contains(&h) {
            15
        } else {
            h
        };
        bit < 64 && self.denied & (1u64 << bit) == 0
    }
    pub(super) fn permits_bind(self, addr: u64) -> bool {
        self.listener == Some(addr)
    }
    pub(super) fn permits_listen(self) -> bool {
        self.listener.is_some()
    }
}

fn lines(data: &[u8]) -> Result<&[u8]> {
    if data.len() > 1024 {
        return Err("native launch policy length");
    }
    data.strip_suffix(b"\n")
        .ok_or("unterminated native launch policy")
}
