//! Allocation-free IPv4 socket backend. The Go service is the sole caller,
//! serializes requests and owns the transport. No DMA addresses cross this ABI.
#![cfg_attr(target_os = "none", no_std)]

mod device;
use device::DeviceQueue;
use smoltcp::{
    iface::{Config, Interface, SocketHandle, SocketSet, SocketStorage},
    socket::{tcp, udp},
    time::{Duration, Instant},
    wire::{EthernetAddress, IpAddress, IpCidr, IpEndpoint, IpListenEndpoint, Ipv4Address},
};
use tcp::State;

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    // SAFETY: Stop at the supervisor's synchronous fault boundary on a
    // violated internal invariant, never continue with corrupted state.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("ud2", options(noreturn));
        #[cfg(target_arch = "aarch64")]
        core::arch::asm!("brk #0x428", options(noreturn));
        #[cfg(target_arch = "loongarch64")]
        core::arch::asm!("break 0", options(noreturn));
        #[cfg(target_arch = "riscv64")]
        core::arch::asm!("unimp", options(noreturn));
    }
}

const COUNT: usize = 64;
const BUFFER: usize = 60 * 1024;
const LOCAL: u32 = 0x7f000001;
const AGAIN: i64 = -11;
type Reply = Result<u64, i64>;

struct Buffers {
    rx: [u8; BUFFER],
    tx: [u8; BUFFER],
    rx_meta: [udp::PacketMetadata; 32],
    tx_meta: [udp::PacketMetadata; 32],
}
const _: () = assert!(size_of::<Buffers>() * COUNT <= 8 << 20);

#[derive(Clone, Copy, Default)]
struct Slot {
    id: u64,
    sock: SocketHandle,
    udp: bool,
    local: u64,
    peer: u64,
    parent: u64,
    backlog: u64,
    connecting: bool,
    established: bool,
    deadline: u64,
    retiring: bool,
    error: u64,
    shut: u8,
    nodelay: bool,
    keepalive: bool,
    ttl: u8,
}

struct Stack {
    iface: Interface,
    sockets: SocketSet<'static>,
    slots: [Slot; COUNT],
    pool: *mut Buffers,
    dev: &'static mut DeviceQueue,
    mac: u64,
    prefix: u8,
    router: u32,
    dns: u32,
    next_id: u64,
    ephemeral: u16,
    now: u64,
}

fn ip(x: u32) -> IpAddress {
    Ipv4Address::from(x).into()
}
fn host(ep: u64) -> u32 {
    (ep >> 16) as u32
}
fn endpoint(value: u64) -> IpEndpoint {
    IpEndpoint::new(ip(host(value)), value as u16)
}
fn local(value: u64) -> IpListenEndpoint {
    IpListenEndpoint {
        addr: (host(value) != 0).then(|| ip(host(value))),
        port: value as u16,
    }
}
fn pack(ep: IpEndpoint) -> u64 {
    let IpAddress::Ipv4(addr) = ep.addr;
    ((u32::from(addr) as u64) << 16) | ep.port as u64
}

impl Stack {
    fn configure(&mut self, addr: u64, prefix: u64, router: u64, dns: u64) -> Reply {
        let valid = |v: u64| v <= u32::MAX as u64 && v >> 24 != 127 && v >> 24 > 0 && v >> 24 < 224;
        if !(1..=30).contains(&prefix)
            || !valid(addr)
            || router != 0 && !valid(router)
            || dns > u32::MAX as u64
        {
            return Err(-22);
        }
        let mask = u32::MAX << (32 - prefix);
        let addr = addr as u32;
        let router = router as u32;
        let ordinary = |v: u32| v & !mask != 0 && v & !mask != !mask;
        if !ordinary(addr)
            || router != 0 && (!ordinary(router) || router == addr || ((router ^ addr) & mask) != 0)
        {
            return Err(-22);
        }
        if self.dev.ip != addr && self.slots.iter().any(|s| s.id != 0) {
            return Err(-16);
        }
        self.iface.update_ip_addrs(|addrs| {
            addrs.clear();
            let _ = addrs.push(IpCidr::new(ip(addr), prefix as u8));
            let _ = addrs.push(IpCidr::new(ip(LOCAL), 8));
        });
        self.iface.routes_mut().remove_default_ipv4_route();
        if router != 0 {
            self.iface
                .routes_mut()
                .add_default_ipv4_route(router.into())
                .map_err(|_| -105)?;
        }
        self.dev.ip = addr;
        self.dev.neighbor = 0;
        self.dev.neighbor_mac = 0;
        self.router = router;
        self.prefix = prefix as u8;
        self.dns = dns as u32;
        Ok(0)
    }

    fn route(&self, peer: u64, source: u64) -> Result<u32, i64> {
        let dst = host(peer);
        if peer >> 48 != 0 || peer as u16 == 0 || dst == 0 || dst >> 24 >= 224 {
            return Err(-22);
        }
        let local = if dst == LOCAL { LOCAL } else { self.dev.ip };
        if dst != LOCAL
            && (dst >> 24 == 127
                || self.router == 0 && (dst ^ self.dev.ip) >> (32 - self.prefix) != 0)
            || host(source) != 0 && host(source) != local
        {
            return Err(-101);
        }
        Ok(local)
    }

    fn create(&mut self, udp: bool) -> Result<usize, i64> {
        let i = self.slots.iter().position(|s| s.id == 0).ok_or(-23)?;
        // SAFETY: The page-aligned grant holds COUNT distinct buffers. A
        // free slot has no live socket, hence no outstanding buffer borrow.
        // Initialize the metadata before forming references to its enums.
        let ptr = unsafe { self.pool.add(i) };
        let (rx, tx) = unsafe {
            let rx = core::slice::from_raw_parts_mut((&raw mut (*ptr).rx).cast::<u8>(), BUFFER);
            let tx = core::slice::from_raw_parts_mut((&raw mut (*ptr).tx).cast::<u8>(), BUFFER);
            (rx, tx)
        };
        let sock = if udp {
            // SAFETY: Disjoint from the byte arrays and other slots above.
            let (rm, tm) = unsafe {
                (&raw mut (*ptr).rx_meta).write([udp::PacketMetadata::EMPTY; 32]);
                (&raw mut (*ptr).tx_meta).write([udp::PacketMetadata::EMPTY; 32]);
                ((*ptr).rx_meta.as_mut_slice(), (*ptr).tx_meta.as_mut_slice())
            };
            self.sockets.add(udp::Socket::new(
                udp::PacketBuffer::new(rm, rx),
                udp::PacketBuffer::new(tm, tx),
            ))
        } else {
            let mut tcp = tcp::Socket::new(tcp::SocketBuffer::new(rx), tcp::SocketBuffer::new(tx));
            tcp.set_congestion_control(tcp::CongestionControl::Reno);
            self.sockets.add(tcp)
        };
        self.next_id += 1;
        self.slots[i] = Slot {
            id: self.next_id,
            sock,
            udp,
            ttl: 64,
            ..Default::default()
        };
        Ok(i)
    }

    fn remove(&mut self, i: usize) {
        self.sockets.remove(self.slots[i].sock);
        self.slots[i] = Slot::default();
    }

    fn close(&mut self, i: usize) -> Reply {
        let s = self.slots[i];
        if s.backlog != 0 {
            for j in 0..COUNT {
                if self.slots[j].parent == s.id {
                    self.remove(j);
                }
            }
        }
        if !s.udp && s.established {
            self.sockets.get_mut::<tcp::Socket>(s.sock).close();
            self.slots[i].retiring = true;
            self.slots[i].deadline = self.now + 30_000_000_000;
        } else {
            self.remove(i);
        }
        Ok(0)
    }

    fn bind(&mut self, i: usize, addr: u64) -> Reply {
        let s = self.slots[i];
        if s.local != 0 || addr >> 48 != 0 {
            return Err(-22);
        }
        let ip = host(addr);
        if ip != 0 && ip != LOCAL && ip != self.dev.ip {
            return Err(-99);
        }
        let mut port = addr as u16;
        for _ in 0..=COUNT {
            if addr as u16 == 0 {
                self.ephemeral = 49152 | (self.ephemeral.wrapping_add(1) & 16383);
                port = self.ephemeral;
            }
            if self.slots.iter().any(|other| {
                other.id != 0
                    && other.udp == s.udp
                    && other.local as u16 == port
                    && (ip == 0 || host(other.local) == 0 || ip == host(other.local))
            }) {
                if addr as u16 != 0 {
                    return Err(-98);
                }
                continue;
            }
            let value = addr | port as u64;
            if s.udp {
                self.sockets
                    .get_mut::<udp::Socket>(s.sock)
                    .bind(local(value))
                    .map_err(|_| -22)?;
            }
            self.slots[i].local = value;
            return Ok(0);
        }
        Err(-98)
    }

    fn connect(&mut self, i: usize, peer: u64) -> Reply {
        let s = self.slots[i];
        if !s.udp {
            if s.connecting {
                return Err(-114);
            }
            if s.established {
                return Err(-106);
            }
            if s.backlog != 0 {
                return Err(-22);
            }
        } else if peer == 0 {
            self.slots[i].peer = 0;
            return Ok(0);
        }
        let src = self.route(peer, s.local)?;
        if s.local == 0 {
            self.bind(i, 0)?;
        }
        let slot = &mut self.slots[i];
        if !s.udp {
            self.sockets
                .get_mut::<tcp::Socket>(s.sock)
                .connect(self.iface.context(), endpoint(peer), local(slot.local))
                .map_err(|_| -99)?;
            slot.connecting = true;
            slot.deadline = self.now + 30_000_000_000;
            slot.local |= (src as u64) << 16;
        }
        slot.peer = peer;
        slot.error = 0;
        if s.udp { Ok(0) } else { Err(-115) }
    }

    fn replenish(&mut self, i: usize) {
        let server = self.slots[i];
        let n = self.slots.iter().filter(|s| s.parent == server.id).count();
        for _ in n..server.backlog as usize {
            let Ok(j) = self.create(false) else { break };
            let child = &mut self.slots[j];
            child.parent = server.id;
            child.local = server.local;
            let socket = self.sockets.get_mut::<tcp::Socket>(child.sock);
            if socket.listen(local(server.local)).is_err() {
                self.remove(j);
                break;
            }
        }
    }

    fn ready(&self, id: u64) -> Option<usize> {
        self.slots.iter().position(|s| {
            s.parent == id
                && matches!(
                    self.sockets.get::<tcp::Socket>(s.sock).state(),
                    State::Established | State::CloseWait
                )
        })
    }

    fn listen(&mut self, i: usize, backlog: u64) -> Reply {
        let s = self.slots[i];
        if s.udp {
            return Err(-95);
        }
        if s.peer != 0 {
            return Err(-22);
        }
        if s.local == 0 {
            self.bind(i, 0)?;
        }
        self.slots[i].backlog = backlog.clamp(1, 8);
        self.replenish(i);
        if !self.slots.iter().any(|child| child.parent == s.id) {
            self.slots[i].backlog = 0;
            return Err(-23);
        }
        Ok(0)
    }

    fn accept(&mut self, i: usize) -> Reply {
        let s = self.slots[i];
        if s.backlog == 0 {
            return Err(-22);
        }
        let j = self.ready(s.id).ok_or(AGAIN)?;
        let child = &mut self.slots[j];
        let socket = self.sockets.get::<tcp::Socket>(child.sock);
        child.peer = pack(socket.remote_endpoint().ok_or(-103)?);
        child.local = pack(socket.local_endpoint().ok_or(-103)?);
        child.parent = 0;
        child.established = true;
        let id = child.id;
        self.replenish(i);
        Ok(id)
    }

    fn send(&mut self, i: usize, bytes: &[u8], dest: u64, flags: u64) -> Reply {
        let s = self.slots[i];
        if flags & !(0x40 | 0x4000 | 0x8000) != 0 {
            return Err(-95);
        }
        if s.shut & 2 != 0 {
            return Err(-32);
        }
        if s.error != 0 {
            return Err(-(s.error as i64));
        }
        if s.udp {
            let peer = if dest != 0 { dest } else { s.peer };
            if peer == 0 {
                return Err(-89);
            }
            self.route(peer, s.local)?;
            if bytes.len() > 4068 {
                return Err(-90);
            }
            if s.local == 0 {
                self.bind(i, 0)?;
            }
            self.sockets
                .get_mut::<udp::Socket>(s.sock)
                .send_slice(bytes, endpoint(peer))
                .map_err(|_| AGAIN)?;
            return Ok(bytes.len() as u64);
        }
        if s.connecting {
            return Err(AGAIN);
        }
        if !s.established {
            return Err(-107);
        }
        self.route(s.peer, s.local)?;
        let socket = self.sockets.get_mut::<tcp::Socket>(s.sock);
        let n = socket.send_slice(bytes).map_err(|_| -32)?;
        if n == 0 && !bytes.is_empty() {
            Err(AGAIN)
        } else {
            Ok(n as u64)
        }
    }

    fn recv(&mut self, i: usize, loan: &mut [u8], len: usize, flags: u64) -> Reply {
        if flags & !(2 | 32 | 64 | 256) != 0 {
            return Err(-95);
        }
        let s = self.slots[i];
        let peek = flags & 2 != 0;
        let (out, tail) = loan.split_at_mut(len);
        tail[..8].copy_from_slice(&s.peer.to_le_bytes());
        if s.shut & 1 != 0 {
            return Ok(0);
        }
        if s.udp {
            let socket = self.sockets.get_mut::<udp::Socket>(s.sock);
            let (data, meta) = socket.peek().map_err(|_| AGAIN)?;
            let n = data.len().min(len);
            out[..n].copy_from_slice(&data[..n]);
            tail[..8].copy_from_slice(&pack(meta.endpoint).to_le_bytes());
            let count = if flags & 32 != 0 { data.len() } else { n };
            if !peek {
                let _ = socket.recv();
            }
            return Ok(count as u64);
        }
        if s.connecting {
            return Err(AGAIN);
        }
        let socket = self.sockets.get_mut::<tcp::Socket>(s.sock);
        if !socket.can_recv() && s.error != 0 {
            return Err(-(s.error as i64));
        }
        if !s.established {
            return Err(-107);
        }
        if !socket.may_recv() || len == 0 {
            return Ok(0);
        }
        if !socket.can_recv() {
            return Err(AGAIN);
        }
        let n = if peek {
            socket.peek_slice(out)
        } else {
            socket.recv_slice(out)
        };
        n.map(|v| v as u64).map_err(|_| -104)
    }

    fn poll(&self, s: Slot, mask: u64) -> Reply {
        if s.error != 0 {
            return Ok(8 | 16 | (mask & 5));
        }
        if s.backlog != 0 {
            return Ok(if self.ready(s.id).is_some() {
                mask & 1
            } else {
                0
            });
        }
        let mut bits = 0;
        if s.udp {
            let socket = self.sockets.get::<udp::Socket>(s.sock);
            if socket.can_send() {
                bits |= 4
            }
            if socket.can_recv() {
                bits |= 1
            }
        } else if s.established {
            let socket = self.sockets.get::<tcp::Socket>(s.sock);
            if socket.can_send() {
                bits |= 4
            }
            if socket.can_recv() {
                bits |= 1
            }
            if !socket.may_recv() {
                bits |= 1 | 0x2000;
            }
            if !socket.may_recv() && !socket.may_send() {
                bits |= 16;
            }
        }
        if s.shut & 1 != 0 {
            bits |= 1 | 0x2000
        }
        Ok(bits & (mask | 24))
    }

    fn option(&mut self, i: usize, key: u64, set: Option<u64>) -> Reply {
        let s = &mut self.slots[i];
        match key {
            1 if !s.udp => {
                if let Some(v) = set {
                    s.nodelay = v != 0;
                    self.sockets
                        .get_mut::<tcp::Socket>(s.sock)
                        .set_nagle_enabled(!s.nodelay);
                }
                Ok(s.nodelay as u64)
            }
            2 if !s.udp => {
                if let Some(v) = set {
                    s.keepalive = v != 0;
                    self.sockets
                        .get_mut::<tcp::Socket>(s.sock)
                        .set_keep_alive(s.keepalive.then(|| Duration::from_secs(60)));
                }
                Ok(s.keepalive as u64)
            }
            3 => {
                if let Some(v) = set {
                    if !(1..=255).contains(&v) {
                        return Err(-22);
                    }
                    s.ttl = v as u8;
                    if s.udp {
                        self.sockets
                            .get_mut::<udp::Socket>(s.sock)
                            .set_hop_limit(Some(s.ttl));
                    } else {
                        self.sockets
                            .get_mut::<tcp::Socket>(s.sock)
                            .set_hop_limit(Some(s.ttl));
                    }
                }
                Ok(s.ttl as u64)
            }
            // Native long-lived transports opt in explicitly. Both idle
            // connections and connections with unacknowledged data must
            // notice a disappeared peer. This conveys no ownership change.
            4 if !s.udp && s.established => {
                let socket = self.sockets.get_mut::<tcp::Socket>(s.sock);
                if let Some(seconds) = set {
                    if !(3..=600).contains(&seconds) {
                        return Err(-22);
                    }
                    socket.set_keep_alive(Some(Duration::from_secs(seconds / 3)));
                    socket.set_timeout(Some(Duration::from_secs(seconds)));
                    s.keepalive = true;
                }
                Ok(socket.timeout().map_or(0, |time| time.secs()))
            }
            _ => Err(-92),
        }
    }

    fn advance(&mut self, now: u64) {
        self.now = now;
        let timestamp = Instant::from_micros((now / 1000) as i64);
        self.dev.budget = 128;
        for _ in 0..16 {
            self.iface.poll(timestamp, self.dev, &mut self.sockets);
            if !self.dev.pending() || self.dev.budget == 0 {
                break;
            }
        }
        for i in 0..COUNT {
            let s = self.slots[i];
            if s.id == 0 {
                continue;
            }
            if s.udp {
                if s.peer != 0 {
                    let socket = self.sockets.get_mut::<udp::Socket>(s.sock);
                    while socket.peek().is_ok_and(|(_, m)| pack(m.endpoint) != s.peer) {
                        let _ = socket.recv();
                    }
                }
                continue;
            }
            if s.backlog != 0 {
                self.replenish(i);
                continue;
            }
            let socket = self.sockets.get_mut::<tcp::Socket>(s.sock);
            if s.retiring {
                if !socket.is_open() || now >= s.deadline {
                    self.remove(i);
                }
                continue;
            }
            if s.parent != 0 {
                if socket.state() == State::Closed {
                    let _ = socket.listen(local(s.local));
                }
                continue;
            }
            let slot = &mut self.slots[i];
            if s.connecting {
                if matches!(socket.state(), State::Established | State::CloseWait) {
                    slot.connecting = false;
                    slot.established = true;
                } else if socket.state() == State::Closed || now >= s.deadline {
                    slot.error = if now >= s.deadline { 110 } else { 111 };
                    slot.connecting = false;
                    socket.abort();
                }
            } else if s.established && socket.state() == State::Closed && s.shut & 2 == 0 {
                slot.error = 104;
                slot.established = false;
            }
        }
    }

    fn status(&self, key: u64) -> Reply {
        Ok(match key {
            1 => self.mac,
            2 => self.dev.ip as u64,
            3 => self.prefix as u64,
            4 => self.router as u64,
            5 => self.dns as u64,
            6 => self.dev.rx_count,
            7 => self.dev.tx_count,
            8 => self.dev.neighbor as u64,
            9 => self.dev.neighbor_mac,
            10 => self.dev.dropped,
            11 => self.dev.local,
            12 => 1500,
            13 => self.dev.requests,
            // The local queue is always attached. Report it up only while
            // the actual stack contains the exact IPv4 loopback prefix.
            19 => {
                if self.iface.ip_addrs().contains(&IpCidr::new(ip(LOCAL), 8)) {
                    0x10049 // LOWER_UP | RUNNING | LOOPBACK | UP
                } else {
                    0x8 // LOOPBACK
                }
            }
            _ => return Err(-22),
        })
    }

    fn dispatch(&mut self, op: u64, [a, b, c, d]: [u64; 4], loan: &mut [u8]) -> Reply {
        match op {
            1 => {
                if !matches!(a, 1 | 2) {
                    return Err(-94);
                }
                let i = self.create(a == 2)?;
                return Ok(self.slots[i].id);
            }
            13 => return Ok(0),
            // The stack owns all fields in this little-endian snapshot.
            // Preserve the scalar key numbers so callers can use one schema.
            14 if a == 14 => {
                let words = loan
                    .as_chunks_mut::<8>()
                    .0
                    .first_chunk_mut::<18>()
                    .ok_or(-14)?;
                for (i, out) in words[..13].iter_mut().enumerate() {
                    *out = self.status(i as u64 + 1)?.to_le_bytes();
                }
                let counters = [
                    self.dev.rx_bytes,
                    self.dev.tx_bytes,
                    self.dev.local_bytes,
                    self.dev.tx_dropped,
                    self.dev.local_dropped,
                ];
                for (out, value) in words[13..].iter_mut().zip(counters) {
                    *out = value.to_le_bytes();
                }
                return Ok(18 * 8);
            }
            14 => return self.status(a),
            15 => return self.configure(a, b, c, d),
            101 => {
                self.dev.ingest(loan.get(..a as usize).ok_or(-14)?);
                return Ok(0);
            }
            102 => {
                self.advance(a);
                return Ok(0);
            }
            103 => return Ok(self.dev.output(loan) as u64),
            104 => {
                self.dev.ack();
                return Ok(0);
            }
            _ => (),
        }
        let i = self
            .slots
            .iter()
            .position(|s| s.id == a && a != 0 && !s.retiring && s.parent == 0)
            .ok_or(-9)?;
        let s = self.slots[i];
        match op {
            2 => self.close(i),
            3 => self.bind(i, b),
            4 => self.connect(i, b),
            5 => self.send(i, loan.get(..b as usize).ok_or(-14)?, c, d),
            6 => {
                if b > loan.len() as u64 - 8 {
                    Err(-14)
                } else {
                    self.recv(i, loan, b as usize, c)
                }
            }
            7 => self.poll(s, b),
            8 => {
                if b == 0 {
                    if s.udp && s.peer != 0 && host(s.local) == 0 {
                        let ip = if host(s.peer) == LOCAL {
                            LOCAL
                        } else {
                            self.dev.ip
                        };
                        Ok(s.local | ((ip as u64) << 16))
                    } else {
                        Ok(s.local)
                    }
                } else if s.peer == 0 || !s.udp && !s.established {
                    Err(-107)
                } else {
                    Ok(s.peer)
                }
            }
            9 => {
                self.slots[i].error = 0;
                Ok(s.error)
            }
            10 => {
                if b > 2 {
                    return Err(-22);
                }
                if s.peer == 0 || (!s.udp && !s.established) {
                    return Err(-107);
                }
                let shut = b as u8 + 1;
                self.slots[i].shut |= shut;
                if shut & 2 != 0 && !s.udp {
                    self.sockets.get_mut::<tcp::Socket>(s.sock).close();
                }
                Ok(0)
            }
            11 => self.listen(i, b),
            12 => self.accept(i),
            16 => self.option(i, b, Some(c)).map(|_| 0),
            17 => self.option(i, b, None),
            18 => {
                if s.udp {
                    Ok(self
                        .sockets
                        .get_mut::<udp::Socket>(s.sock)
                        .peek()
                        .map_or(0, |(data, _)| data.len() as u64))
                } else {
                    Ok(self.sockets.get::<tcp::Socket>(s.sock).recv_queue() as u64)
                }
            }
            _ => Err(-38),
        }
    }
}

static mut STATE: Option<Stack> = None;
static mut DEVICE: DeviceQueue = DeviceQueue::EMPTY;
static mut STORAGE: [SocketStorage<'static>; COUNT] = [const { SocketStorage::EMPTY }; COUNT];

/// # Safety
/// The resident service is non-reentrant. The exclusive initialized loan is
/// valid through this call. Operation 100 transfers a disjoint page-aligned
/// 8 MiB normal RAM grant for the service lifetime, prior to all other calls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn glenda_ip(
    op: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    loan: u64,
    cap: u64,
) -> i64 {
    if loan == 0 || !(1536..=4 << 20).contains(&cap) || loan.checked_add(cap).is_none() {
        return -14;
    }
    // SAFETY: The gateway serializes this service and no callback is made
    // from the stack. The loan belongs exclusively to this invocation.
    let ptr = &raw mut STATE;
    let state = unsafe { &mut *ptr };
    let data = unsafe { core::slice::from_raw_parts_mut(loan as *mut u8, cap as usize) };
    if op == 100 {
        if state.is_some()
            || c == 0
            || c & 4095 != 0
            || d < 8 << 20
            || c.checked_add(d).is_none()
            || c < loan + cap && loan < c + d
            || a == 0
            || a >> 48 != 0
            || a & 1 != 0
        {
            return -22;
        }
        // SAFETY: These initially empty module-owned objects are transferred
        // once to the persistent stack, before any socket is created.
        let ptr = &raw mut DEVICE;
        let dev = unsafe { &mut *ptr };
        let ptr = &raw mut STORAGE;
        let storage = unsafe { &mut *ptr };
        let mut mac = [0; 6];
        mac.copy_from_slice(&a.to_le_bytes()[..6]);
        let mut config = Config::new(EthernetAddress(mac).into());
        config.random_seed = b;
        let iface = Interface::new(config, dev, Instant::from_millis(0));
        let mut stack = Stack {
            iface,
            sockets: SocketSet::new(&mut storage[..]),
            slots: [Slot::default(); COUNT],
            pool: c as *mut Buffers,
            dev,
            mac: a,
            prefix: 0,
            router: 0,
            dns: 0,
            next_id: 0,
            ephemeral: b as u16,
            now: 0,
        };
        if let Err(e) = stack.configure(0x0a00020f, 24, 0x0a000202, 0x0a000203) {
            return e;
        }
        *state = Some(stack);
        return 0;
    }
    let Some(stack) = state else { return -100 };
    match stack.dispatch(op, [a, b, c, d], data) {
        Ok(value) => value as i64,
        Err(error) => error,
    }
}
