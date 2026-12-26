use super::*;

#[derive(Debug, Clone, Copy)]
pub struct Module<'a> {
    pub id: u32,
    pub size: u64,
    pub file: Hash,
    pub record: Hash,
    pub contract: Contract<'a>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Instance {
    pub number: u32,
    pub id: u32,
    pub role: u16,
    pub flags: u16,
    pub threads: u32,
    pub plan: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub consumer: u32,
    pub input: u32,
    pub provider: u32,
    pub output: u32,
}
pub struct Index<'a> {
    bytes: &'a [u8],
    development: bool,
    core: Hash,
    count: u32,
    modules: Reader<'a>,
    instances: &'a [u8],
    links: &'a [u8],
}

impl<'a> Reader<'a> {
    fn module(&mut self) -> Result<Module<'a>> {
        let id = self.u32()?;
        let len = self.u32()?;
        let size = self.u64()?;
        let file = self.array()?;
        let record = self.array()?;
        let contract = Contract::parse(self.take(len as usize)?)?;
        Ok(Module {
            id,
            size,
            file,
            record,
            contract,
        })
    }
    fn instance(&mut self) -> Result<Instance> {
        Ok(Instance {
            number: self.u32()?,
            id: self.u32()?,
            role: self.u16()?,
            flags: self.u16()?,
            threads: self.u32()?,
            plan: self.u64()?,
        })
    }
    fn link(&mut self) -> Result<Link> {
        Ok(Link {
            consumer: self.u32()?,
            input: self.u32()?,
            provider: self.u32()?,
            output: self.u32()?,
        })
    }
}

impl<'a> Index<'a> {
    /// Structure only. Empty products still require explicit minimal approval.
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader(bytes);
        r.header(b"GMI1")?;
        let flags = r.u32()?;
        let count = r.u32()?;
        let n = r.u32()?;
        let b = r.u32()?;
        check(
            flags <= 1 && r.u32()? == 0 && (count == 0) == (n == 0),
            "invalid index flags or counts",
        )?;
        let core = r.array()?;
        let modules = r;
        let mut last = 0;
        for _ in 0..count {
            let m = r.module()?;
            check(
                m.id > last && m.size > 0 && m.contract.digest() == m.record,
                "invalid module entry",
            )?;
            check(
                flags == 1 || m.contract.machines().len() >= 2,
                "single-machine production module",
            )?;
            last = m.id;
        }
        let instances = r.fixed(n, 24)?;
        let links = r.fixed(b, 16)?;
        check(r.0.is_empty(), "trailing index bytes")?;
        let index = Self {
            bytes,
            development: flags != 0,
            core,
            count,
            modules,
            instances,
            links,
        };
        for (i, m) in index.modules().enumerate() {
            check(
                index
                    .modules()
                    .take(i)
                    .all(|v| v.file != m.file && v.record != m.record),
                "duplicate payload",
            )?;
        }
        let mut roles = 0;
        last = 0;
        for i in index.instances() {
            check(
                i.number > last
                    && i.plan != 0
                    && i.threads > 0
                    && i.role <= 2
                    && i.flags < 8
                    && i.flags & 6 != 6,
                "invalid instance",
            )?;
            last = i.number;
            let m = index.module(i.id)?;
            if i.role != 0 {
                check(
                    m.contract.mode == 2 && i.flags == 3 && roles & (1 << i.role) == 0,
                    "invalid resident role",
                )?;
                roles |= 1 << i.role;
            }
        }
        check(count == 0 || roles == 6, "missing execution or memory role")?;
        let mut links = index.links();
        for i in index.instances() {
            let c = index.module(i.id)?.contract;
            for (slot, p) in c.imports().enumerate() {
                let Target::Service(s) = p.target else {
                    continue;
                };
                let l = links.next().ok_or("missing binding")?;
                check(
                    l.consumer == i.number && l.input == slot as u32,
                    "misordered binding",
                )?;
                if l.provider == 0 {
                    check(p.optional && l.output == 0, "missing required provider")?;
                } else {
                    let dest = index.instance(l.provider)?;
                    let provider = index.module(dest.id)?.contract;
                    let out = provider
                        .exports()
                        .nth(l.output as usize)
                        .ok_or("unknown output")?;
                    check(
                        out.protocol == s.selected && out.snapshot == s.snapshot,
                        "provider identity mismatch",
                    )?;
                    check(
                        !p.startup || i.flags & 2 == 0 || dest.flags & 2 != 0,
                        "late startup dependency",
                    )?;
                }
            }
        }
        check(links.next().is_none(), "extra binding")?;
        Ok(index)
    }
    pub fn modules(&self) -> impl ExactSizeIterator<Item = Module<'a>> + 'a {
        let mut r = self.modules;
        (0..self.count as usize).map(move |_| r.module().expect("validated module"))
    }
    pub fn module(&self, id: u32) -> Result<Module<'a>> {
        self.modules().find(|m| m.id == id).ok_or("unknown module")
    }
    pub fn instance(&self, number: u32) -> Result<Instance> {
        self.instances()
            .find(|i| i.number == number)
            .ok_or("unknown instance")
    }
    pub fn instances(&self) -> impl ExactSizeIterator<Item = Instance> + 'a {
        self.instances
            .chunks_exact(24)
            .map(|v| Reader(v).instance().expect("fixed instance"))
    }
    pub fn links(&self) -> impl ExactSizeIterator<Item = Link> + 'a {
        self.links
            .chunks_exact(16)
            .map(|v| Reader(v).link().expect("fixed binding"))
    }
    pub fn development(&self) -> bool {
        self.development
    }
    pub fn core(&self) -> Hash {
        self.core
    }
    pub fn digest(&self) -> Hash {
        hash(self.bytes)
    }
    /// The deployer supplies the witness in initialization order. A cycle
    /// cannot have such a witness, including a required startup self edge.
    pub fn verify_order(&self, order: &[u32]) -> Result<()> {
        check(
            order.len() == self.instances().len(),
            "incomplete startup order",
        )?;
        for (pos, &number) in order.iter().enumerate() {
            let i = self.instance(number)?;
            check(!order[..pos].contains(&number), "duplicate startup slot")?;
            let c = self.module(i.id)?.contract;
            for l in self
                .links()
                .filter(|l| l.consumer == number && l.provider != 0)
            {
                let p = c.imports().nth(l.input as usize).ok_or("unknown input")?;
                check(
                    !p.startup || order[..pos].contains(&l.provider),
                    "startup cycle or provider after consumer",
                )?;
            }
        }
        Ok(())
    }
}

/// Already authenticated, immutable product policy. Never obtain this from
/// the GMI1 or package.toml being checked. The policy callback applies
/// local plan, feature, permission and visibility restrictions per instance.
pub struct Approval<'a> {
    pub index_id: u32,
    pub digest: Hash,
    pub core: Hash,
    pub development: bool,
    pub minimal: bool,
    pub order: &'a [u32],
}
pub struct Delivery<'a> {
    pub id: u32,
    pub kind: u32,
    pub delivered: bool,
    pub bytes: &'a [u8],
}
impl Approval<'_> {
    pub fn verify<'a>(
        &self,
        items: &[Delivery<'a>],
        kernel: &[u8],
        mut policy: impl FnMut(Instance, Module<'a>, &'a [u8]) -> Result<()>,
    ) -> Result<Index<'a>> {
        let get = |id, kind| {
            let mut found = items.iter().filter(|v| v.id == id);
            let item = found.next().ok_or("missing delivery")?;
            check(
                id != 0 && item.kind == kind && item.delivered && found.next().is_none(),
                "ambiguous delivery",
            )?;
            Ok(item.bytes)
        };
        let bytes = get(self.index_id, 2)?;
        check(
            hash(bytes) == self.digest && hash(kernel) == self.core,
            "unapproved index or kernel",
        )?;
        let index = Index::parse(bytes)?;
        check(
            index.core == self.core
                && index.development == self.development
                && self.minimal == (index.count == 0)
                && items.len() == 1 + index.count as usize,
            "unapproved product shape",
        )?;
        index.verify_order(self.order)?;
        for m in index.modules() {
            let file = get(m.id, 1)?;
            check(
                file.len() as u64 == m.size && hash(file) == m.file,
                "unapproved module bytes",
            )?;
        }
        for i in index.instances() {
            policy(i, index.module(i.id)?, get(i.id, 1)?)?;
        }
        Ok(index)
    }
}
