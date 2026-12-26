use super::*;

#[derive(Debug, Clone, Copy)]
pub struct Contract<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub kind: u8,
    pub mode: u8,
    matching: Match,
    provides: u16,
    requires: u16,
    machines: &'a [u8],
    exports: Reader<'a>,
    imports: Reader<'a>,
    bytes: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    None,
    Pci(u32),
    Virtio { id: u32, transports: u32 },
}

#[derive(Debug, Clone, Copy)]
pub struct Export<'a> {
    pub name: &'a str,
    pub protocol: &'a str,
    pub snapshot: Hash,
}
#[derive(Debug, Clone, Copy)]
pub struct Import<'a> {
    pub name: &'a str,
    pub optional: bool,
    pub startup: bool,
    pub target: Target<'a>,
}
#[derive(Debug, Clone, Copy)]
pub enum Target<'a> {
    Service(Service<'a>),
    Mmio {
        access: u16,
        bar: Option<u32>,
        region: &'a str,
    },
    Irq {
        min: u32,
    },
    Dma {
        access: u16,
    },
}
#[derive(Debug, Clone, Copy)]
pub struct Service<'a> {
    pub requirement: &'a str,
    pub selected: &'a str,
    pub snapshot: Hash,
    pub rights: &'a str,
    methods: &'a [u8],
}
impl Service<'_> {
    pub fn methods(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.methods
            .chunks_exact(4)
            .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
    }
}
fn number(s: &str) -> bool {
    !s.is_empty() && (s == "0" || !s.starts_with('0')) && s.bytes().all(|c| c.is_ascii_digit())
}
fn suffix(s: &str, pre: bool) -> bool {
    s.split('.').all(|id| {
        !id.is_empty()
            && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && (!pre || !id.bytes().all(|c| c.is_ascii_digit()) || number(id))
    })
}
fn semver(mut s: &str) -> bool {
    if let Some((head, build)) = s.split_once('+') {
        if !suffix(build, false) {
            return false;
        }
        s = head;
    }
    if let Some((head, pre)) = s.split_once('-') {
        if !suffix(pre, true) {
            return false;
        }
        s = head;
    }
    s.split('.').count() == 3 && s.split('.').all(|n| number(n) && n.parse::<u64>().is_ok())
}
fn protocol(s: &str) -> Result<&str> {
    let (name, version) = s.split_once('@').ok_or("missing version")?;
    let (lib, proto) = name.rsplit_once('.').ok_or("missing library")?;
    check(
        lib.split('.').all(local)
            && proto.starts_with(|c: char| c.is_ascii_uppercase())
            && proto.bytes().all(|b| b.is_ascii_alphanumeric())
            && semver(version),
        "invalid protocol",
    )?;
    Ok(name)
}

impl<'a> Reader<'a> {
    fn export(&mut self) -> Result<Export<'a>> {
        let name = self.local()?;
        let value = self.str()?;
        protocol(value)?;
        Ok(Export {
            name,
            protocol: value,
            snapshot: self.array()?,
        })
    }
    fn import(&mut self, matching: Match) -> Result<Import<'a>> {
        let name = self.local()?;
        let kind = self.u8()?;
        let flags = self.u8()?;
        let access = self.u16()?;
        check(
            flags <= if kind == 1 { 3 } else { 1 },
            "invalid input flags",
        )?;
        let target = match (kind, access) {
            (1, 0) => {
                let requirement = self.str()?;
                let selected = self.str()?;
                let (required, range) = requirement.split_once('@').ok_or("missing requirement")?;
                // Range resolution is a catalog operation. The target must
                // additionally check this choice against the reviewed IDL.
                check(
                    required == protocol(selected)? && !range.is_empty() && !range.contains('@'),
                    "protocol mismatch",
                )?;
                let snapshot = self.array()?;
                let rights = self.local()?;
                let count = self.u32()?;
                let methods = self.fixed(count, 4)?;
                let service = Service {
                    requirement,
                    selected,
                    snapshot,
                    rights,
                    methods,
                };
                let mut prev = 0;
                for id in service.methods() {
                    check(id > prev, "unordered method IDs")?;
                    prev = id;
                }
                check(prev != 0, "empty methods")?;
                Target::Service(service)
            }
            (2, 1..=3) => {
                let bar = self.u32()?;
                let region = self.str()?;
                let bar = (bar != u32::MAX).then_some(bar);
                check(
                    if bar.is_some() {
                        region.is_empty() && !matches!(matching, Match::Virtio { .. })
                    } else {
                        local(region)
                    },
                    "invalid MMIO",
                )?;
                Target::Mmio {
                    access,
                    bar,
                    region,
                }
            }
            (3, 0) => {
                let min = self.u32()?;
                check(min > 0, "empty IRQ")?;
                Target::Irq { min }
            }
            (4, 1..=3) => Target::Dma { access },
            _ => return Err("invalid input type or access"),
        };
        Ok(Import {
            name,
            optional: flags & 1 != 0,
            startup: flags & 2 != 0,
            target,
        })
    }
}

impl<'a> Contract<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader(bytes);
        r.header(b"GMA1")?;
        let kind = r.u8()?;
        let mode = r.u8()?;
        let count = r.u8()?;
        let tag = r.u8()?;
        let provides = r.u16()?;
        let requires = r.u16()?;
        let id = r.u32()?;
        let transports = r.u32()?;
        check(
            matches!(kind, 1 | 2)
                && matches!(mode, 1 | 2)
                && (1..=4).contains(&count)
                && r.u32()? == 0,
            "invalid contract header",
        )?;
        let matching = match (tag, id, transports) {
            (0, 0, 0) => Match::None,
            (1, 0..=0xffffff, 0) if kind == 1 => Match::Pci(id),
            (2, 1.., 1..=3) if kind == 1 => Match::Virtio { id, transports },
            _ => return Err("invalid match"),
        };
        let name = r.str()?;
        let version = r.str()?;
        check(
            name.split('.').all(local) && semver(version),
            "invalid package identity",
        )?;
        let machines = r.fixed(count.into(), 2)?;
        let mut prev = 0;
        for m in machine_list(machines) {
            check(machine(m) && m > prev, "invalid machine list")?;
            prev = m;
        }
        let exports = r;
        let mut last = "";
        for _ in 0..provides {
            let item = r.export()?;
            check(item.name > last, "unordered exports")?;
            last = item.name;
        }
        let imports = r;
        last = "";
        for _ in 0..requires {
            let item = r.import(matching)?;
            check(item.name > last, "unordered imports")?;
            last = item.name;
        }
        check(r.0.is_empty(), "trailing contract data")?;
        Ok(Self {
            name,
            version,
            kind,
            mode,
            matching,
            provides,
            requires,
            machines,
            exports,
            imports,
            bytes,
        })
    }
    pub fn matching(&self) -> Match {
        self.matching
    }
    pub fn machines(&self) -> impl ExactSizeIterator<Item = u16> + 'a {
        machine_list(self.machines)
    }
    pub fn digest(&self) -> Hash {
        hash(self.bytes)
    }
    pub fn exports(&self) -> impl ExactSizeIterator<Item = Export<'a>> + 'a {
        let mut r = self.exports;
        (0..self.provides).map(move |_| r.export().expect("validated export"))
    }
    pub fn imports(&self) -> impl ExactSizeIterator<Item = Import<'a>> + 'a {
        let mut r = self.imports;
        let matching = self.matching;
        (0..self.requires).map(move |_| r.import(matching).expect("validated import"))
    }
}
fn machine_list(bytes: &[u8]) -> impl ExactSizeIterator<Item = u16> + '_ {
    bytes
        .chunks_exact(2)
        .map(|v| u16::from_le_bytes([v[0], v[1]]))
}
