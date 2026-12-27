//! One private self-test owner, no grant in the machine's boot directory.
//! No tasks run concurrently. Space and all mappings die with the test.
use super::*;
use glenda_core::{
    cspace::{AGAIN, STALE, Space},
    dma::{
        Caller, DOMAIN, Drain, Fault, Group, Hardware, Key, Mapping, Phase, QUARANTINED, READ,
        Root, WRITE,
    },
    invoke::{INVOKE, Reply, Request, UNSUPPORTED},
    ipc::{Control, Notification, Wait},
};

type Core<T> = core::result::Result<T, i64>;
const GROUP: u64 = 101;
const ROOT: u64 = 202;
const NOTIFY: u64 = 303;

struct Adapter<'a> {
    host: &'a Host,
    key: Option<Key>,
    index: u64,
    version: u64,
    armed: bool,
    pending: Option<Fault>,
    resolved: u64,
    syncs: u64,
}
impl Adapter<'_> {
    fn idle(&self) -> bool {
        read::<u16>(CFG + 4) == 0x402 && read::<u64>(EDU + 0x98) & 1 == 0
    }
    fn valid(&self, key: Key) -> Core<()> {
        if self.key == Some(key) {
            Ok(())
        } else {
            Err(STALE)
        }
    }
}
impl Hardware for Adapter<'_> {
    fn root(&self, oid: u64) -> Core<Root> {
        if oid != ROOT {
            return Err(STALE);
        }
        Ok(Root {
            oid,
            authority: GROUP,
            domain: 2,
            bits: 32,
            shift: 12,
            version: self.version,
        })
    }
    fn mapping(&self, r: Root, id: u64) -> Core<Mapping> {
        if r != self.root(ROOT)? || id != self.version {
            return Err(STALE);
        }
        Ok(Mapping {
            root: r.oid,
            id,
            base: self.host.iova,
            bytes: PAGE,
            access: if self.index == 8 { READ } else { READ | WRITE },
        })
    }
    fn attach(&mut self, k: Key, r: Root) -> Core<()> {
        if self.key.is_some()
            || k.root != ROOT
            || k.group != self.host.sid
            || r != self.root(ROOT)?
            || !self.idle()
            || read::<u64>(self.host.context()) != 0
            || read::<u32>(REG + 28) & TE == 0
        {
            return Err(UNSUPPORTED);
        }
        self.key = Some(k);
        Ok(())
    }
    fn start(&mut self, k: Key, r: Root) -> Core<()> {
        self.valid(k)?;
        if !self.armed || !self.idle() {
            return Err(STALE);
        }
        let m = self.mapping(r, self.version)?;
        self.host
            .attach(self.index, m.access >> 5)
            .map_err(|_| QUARANTINED)
    }
    fn block(&mut self, k: Key) -> Core<()> {
        self.valid(k)?;
        self.host.pci(0x402).map_err(|_| QUARANTINED)
    }
    fn drain(&mut self, k: Key, op: Drain) -> Core<()> {
        self.valid(k)?;
        if !self.idle() {
            return Err(AGAIN);
        }
        if self.pending.is_some() {
            return Err(QUARANTINED);
        }
        match op {
            Drain::Stop => Ok(()),
            Drain::Detach => {
                self.host.detach().map_err(|_| QUARANTINED)?;
                self.key = None;
                Ok(())
            }
            Drain::Reset => Err(UNSUPPORTED),
        }
    }
    fn sync(&mut self, r: Root, m: Mapping, offset: u64, bytes: u64, p: Phase) -> Core<()> {
        if m != self.mapping(r, self.version)?
            || offset != 0
            || bytes != COUNT
            || !self.idle()
            || self.armed == (p == Phase::Device)
        {
            return Err(STALE);
        }
        flush(self.host.va + self.index * PAGE, bytes);
        self.armed = p == Phase::Device;
        self.syncs += 1;
        Ok(())
    }
    fn resolve(&mut self, k: Key, event: Fault, retry: bool, version: u64) -> Core<()> {
        self.valid(k)?;
        if self.pending != Some(event) || retry || version != self.version {
            return Err(STALE);
        }
        self.host.acknowledge().map_err(|_| QUARANTINED)?;
        self.pending = None;
        self.resolved += 1;
        Ok(())
    }
}

pub(super) struct Owner<'a> {
    group: Group<1, 1>,
    space: Space<4>,
    signal: Notification<1>,
    out: Control,
    hal: Adapter<'a>,
    tickets: u64,
    last: u64,
}
impl<'a> Owner<'a> {
    pub(super) fn new(host: &'a Host) -> Result<Self> {
        let mut space = Space::new(1);
        for (h, oid, ty, rights) in [
            (1, GROUP, 4, DOMAIN),
            (2, ROOT, 3, 16 | 256 | 32768),
            (3, NOTIFY, 7, 4096 | 8192),
        ] {
            space
                .install(h, oid, ty, rights, false)
                .map_err(|_| "test CSpace")?;
        }
        Ok(Self {
            group: Group::new(GROUP, host.sid, 39, PAGE, 0).map_err(|_| "test group")?,
            space,
            signal: Notification::new(NOTIFY),
            out: [0; 1024],
            tickets: 0,
            last: 0,
            hal: Adapter {
                host,
                key: None,
                index: 0,
                version: 0,
                armed: false,
                pending: None,
                resolved: 0,
                syncs: 0,
            },
        })
    }
    fn now(&self) -> u64 {
        (u128::from(crate::platform::elapsed_ticks()) * 1_000_000_000
            / u128::from(self.hal.host.hz)) as u64
    }
    fn call(&mut self, method: u64, args: [u64; 4]) -> Result<Reply> {
        let request = Request {
            number: INVOKE,
            handle: if method == 0x314 { 2 } else { 1 },
            method,
            args,
        };
        let ctx = Caller {
            now: self.now(),
            space: &mut self.space,
            subject: 1,
            notify: &self.signal,
            allowed: 1,
            out: &mut self.out,
        };
        let Wait::Ready(r) = self.group.invoke(ctx, request, &mut self.hal) else {
            return Err("unexpected sleeper");
        };
        require(
            r.0 == if matches!(method, 0x432 | 0x433) {
                -16
            } else {
                0
            },
            "DMA invocation",
        )?;
        Ok(r)
    }
    fn drain(&mut self, op: u64, args: [u64; 4]) -> Result<()> {
        let ticket = self.call(op, args)?.1;
        require(
            self.space.finish_reply(1, ticket) == Err(AGAIN),
            "early completion",
        )?;
        self.group
            .progress(&mut self.space, &mut self.hal)
            .map_err(|_| "hardware drain")?;
        require(
            self.space.finish_reply(1, ticket) == Ok(Reply(0, 0, 0)),
            "ticket result",
        )?;
        self.tickets += 1;
        Ok(())
    }
    fn fault(&mut self, key: Key, slot: u64, to_ram: bool, reason: u8) -> Result<()> {
        let h = self.hal.host;
        h.transfer(slot, to_ram, reason)?;
        // transfer has checked the entire live FRCD before returning.
        // Leave it pending until the matching non-replayable resolve.
        let record = read::<u64>(h.fault + 8);
        let f = Fault {
            requester: record & 65535,
            iova: read::<u64>(h.fault),
            access: if record & (1 << 62) != 0 { READ } else { WRITE },
            reason: if slot == 0 { 2 } else { 1 },
            replay: false,
            version: self.hal.version,
            time_ns: self.now(),
            cookie: record,
        };
        self.hal.pending = Some(f);
        self.group
            .record(&self.space, &mut self.signal, 1, key, f, &mut self.hal)
            .map_err(|_| "fault publication")?;
        let hint = self
            .signal
            .peek(&self.space, 3)
            .map_err(|_| "fault notification")?;
        require(
            hint.1 == 1
                && matches!(
                    self.signal.wait(&self.space, 3, hint.2, 1, 0, self.now()),
                    Ok(Wait::Ready(Reply(0, 1, _)))
                ),
            "missing fault notification",
        )?;
        let id = self.call(0x435, [key.binding, 0, 0, 0])?.1;
        let expected = [
            id,
            key.binding,
            key.generation,
            f.requester,
            f.iova,
            f.access,
            f.reason,
            0,
            f.version,
            f.time_ns,
        ];
        for (w, v) in self.out.as_chunks::<8>().0.iter().zip(expected) {
            require(u64::from_le_bytes(*w) == v, "DmaFault encoding")?;
        }
        self.call(0x436, [key.binding, id, 0, f.version])?;
        Ok(())
    }
    pub(super) fn session(&mut self, index: u64) -> Result<()> {
        let h = self.hal.host;
        self.hal.index = index;
        self.hal.version += 1;
        let id = self.hal.version;
        let r = self.call(0x430, [2, 3, 1, 0])?;
        let key = self.hal.key.ok_or("missing binding")?;
        require(
            r == Reply(0, key.binding, key.generation) && key.binding != self.last,
            "binding reuse",
        )?;
        self.last = key.binding;
        let args = [r.1, r.2, 0, 0];
        self.call(0x314, [id, 0, COUNT, 1])?;
        self.call(0x431, args)?;
        if index == 8 {
            self.fault(key, 0, true, 5)?;
            self.fault(key, 1, true, 5)?;
            self.fault(key, 1, false, 6)?;
        }
        h.transfer(0, index != 8, 0)?;
        self.drain(0x432, args)?;
        self.call(0x314, [id, 0, COUNT, 2])?;
        self.drain(0x433, args)
    }
    pub(super) fn finish(&self) -> Result<()> {
        require(
            self.hal.key.is_none() && !self.hal.armed && self.hal.pending.is_none(),
            "hardware still owned",
        )?;
        log(format_args!(
            "VTD core sessions={} sync={} tickets={} resolved={}",
            self.hal.version, self.hal.syncs, self.tickets, self.hal.resolved
        ));
        Ok(())
    }
}
