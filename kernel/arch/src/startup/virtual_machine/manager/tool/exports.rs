//! Native clients remain stopped with a delivered SQE during guest execution.
//! No manager call, borrowed space or hardware permit survives the hand-off.
use super::*;
use glenda_core::carrier::user_module::tool::{Client, FilePort, Flight, Port, Route};
mod disconnect;
mod packet;
use packet::Expected;

const ROOT: u64 = 0x100;
const CHILD: u64 = 0x101;
struct Grant {
    client: Client,
    tag: u64,
    proto: u64,
}
struct Pending {
    flight: Flight,
    index: usize,
    op: u32,
    expected: Option<Expected>,
}
struct Session {
    id: u64,
    principal: u64,
    epoch: u64,
    token: u64,
    serial: u64,
    proxy: Proxy,
    file: Option<FilePort>,
    grants: [Option<Grant>; 2],
    pending: Option<Pending>,
    replay: Option<([u8; 64], usize, [u8; 32])>,
    stash: [u8; 4096],
    len: usize,
    half: bool,
    denied: u64,
    completed: u64,
    calls: u64,
    duplicates: u64,
}
struct Active {
    mapping: Mapping,
    app: Native,
    frame: Frame,
    decision: u64,
    session: Session,
}
static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);
fn u64at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
fn endpoint<'a>(m: &'a mut Manager, file: Option<&'a FilePort>, id: u64) -> Core<Port<'a>> {
    match (id, &mut m.owner) {
        (4, Owner::User(u, _)) => Port::user(u, true),
        (4, Owner::Kernel(h, e)) => Port::kernel(h, e, true),
        (5, _) => Ok(file.ok_or(-5)?.receiver()),
        (6, Owner::User(u, _)) => Port::agent_user(u),
        (6, Owner::Kernel(h, e)) => Port::agent_kernel(h, e),
        _ => Err(-5),
    }
}
impl Session {
    fn command(&self, m: &mut Manager, op: u64, tag: u64, a: u64, b: u64, c: u64) -> Core<u64> {
        let mut w = [0; 32];
        w[..10].copy_from_slice(&[op, SUBJECT, SUPERVISOR, 7, 3, self.principal, tag, a, b, c]);
        let (rc, r) = m.exchange(w).map_err(|_| -50)?;
        if rc != 0 {
            return Err(rc as i64);
        }
        Ok(r[0])
    }
    fn grant(&mut self, m: &mut Manager, i: usize, proto: u64, tag: u64) -> Core<()> {
        if self.grants[i].is_some() || tag == 0 {
            return Err(-5);
        }
        let route = match self.id {
            4 => Route::Access,
            5 => Route::FileSystem,
            6 => Route::Agent,
            _ => return Err(-5),
        };
        let client = self
            .proxy
            .install(endpoint(m, self.file.as_ref(), self.id)?, tag, route)?;
        let result = (|| {
            if i == 1 {
                self.command(m, 17, tag, 0, 0, 0)?;
            }
            self.command(m, 15, tag, proto, if proto == 3 { 2 } else { 1 }, 0)?;
            self.proxy
                .verify(&client, endpoint(m, self.file.as_ref(), self.id)?)
        })();
        if let Err(e) = result {
            self.proxy.revoke(client)?;
            self.command(m, 18, tag, 0, 0, 0)?;
            return Err(e);
        }
        self.grants[i] = Some(Grant { client, tag, proto });
        Ok(())
    }
    fn close(&mut self, m: &mut Manager, i: usize) -> Core<()> {
        let g = self.grants[i].take().ok_or(-5)?;
        self.command(m, 18, g.tag, 0, 0, 0)?;
        self.proxy.revoke(g.client)
    }
    fn finish(&mut self, m: &mut Manager, mut p: Pending, a: Answer) -> Core<Answer> {
        let result = (|| {
            let g = self.grants[p.index].as_ref().ok_or(-5)?;
            self.command(m, 15, g.tag, g.proto, p.op as u64, 0)?;
            self.proxy.finish(
                &g.client,
                endpoint(m, self.file.as_ref(), self.id)?,
                &mut p.flight,
                a,
            )
        })();
        if result.is_err() {
            self.proxy.abandon(&mut p.flight)?
        }
        result
    }
    fn child(&mut self, m: &mut Manager, a: Answer, token: u64) -> Core<Answer> {
        let (input, _, _) = self.replay.as_ref().ok_or(-5)?;
        if self.token != 0
            || a.len != 16
            || a.value != 0
            || a.business != 0
            || input[8..24] != a.body[..16]
        {
            return Err(-55);
        }
        let g = self.grants[0].as_ref().ok_or(-5)?;
        let proto = g.proto;
        let tag = self.command(m, 16, g.tag, proto, if proto == 3 { 2 } else { 1 }, token)?;
        self.grant(m, 1, proto + 1, tag)?;
        self.token = token;
        Ok(Answer::value(CHILD))
    }
    fn dispatch(
        &mut self,
        m: &mut Manager,
        heap: &mut [u8],
        caller: u64,
        op: u32,
        b: &[u8],
    ) -> Core<Option<Answer>> {
        self.calls += 1;
        if caller != self.principal || b.len() < 8 || self.pending.is_some() {
            return Err(-5);
        }
        let i = match u64at(b, 0) {
            ROOT => 0,
            CHILD => 1,
            _ => return Ok(Some(Answer::error(-2))),
        };
        let Some(g) = &self.grants[i] else {
            return Ok(Some(Answer::error(7)));
        };
        let proto = g.proto;
        if let Err(e) = self.command(m, 15, g.tag, proto, op as u64, 0) {
            if e == 2 {
                self.denied += 1;
                return Ok(Some(Answer::error(e)));
            }
            return Err(e);
        }
        let body = &b[8..];
        let mut data = [0u8; 4224];
        let mut clean = [0u8; 56];
        clean[..body.len()].copy_from_slice(body);
        let mut expected = None;
        let mut size = 0;
        if matches!((proto, op), (3, 2) | (5, 1)) {
            if body.len() != if proto == 3 { 24 } else { 36 }
                || u64at(body, 0) != self.epoch
                || u64at(body, 8) == 0
            {
                return Err(-5);
            }
            if proto == 3 && u64at(body, 16) != self.id {
                self.denied += 1;
                return Ok(Some(Answer::error(2)));
            }
            let mut digest = [0; 32];
            if proto == 5 {
                if u64at(body, 20) != 1 {
                    return Err(-5);
                }
                let n = u32::from_le_bytes(body[16..20].try_into().unwrap()) as usize;
                let off = u64at(body, 28) as usize;
                if n == 0 || n > heap.len() || off > heap.len() - n {
                    return Err(-5);
                }
                digest = Sha256::digest(&heap[off..off + n]).into();
            }
            if let Some((prev, n, hash)) = &self.replay {
                if *n != b.len() || prev[..*n] != *b || *hash != digest {
                    return Ok(Some(Answer::error(8)));
                }
                let Some(child) = &self.grants[1] else {
                    return Ok(Some(Answer::error(7)));
                };
                self.command(m, 15, child.tag, child.proto, 1, 0)?;
                self.proxy
                    .verify(&child.client, endpoint(m, self.file.as_ref(), self.id)?)?;
                self.duplicates += 1;
                return Ok(Some(Answer::value(CHILD)));
            }
            let mut request = [0; 64];
            request[..b.len()].copy_from_slice(b);
            self.replay = Some((request, b.len(), digest));
        }
        if proto >= 5 {
            let session = if i == 0 { 1 } else { self.token };
            let seq = self.serial.checked_add(1).ok_or(-5)?;
            match Expected::build(self.id, session, seq, proto, op, body, heap, &mut data) {
                Ok((proof, n)) => {
                    size = n;
                    expected = Some(proof);
                    self.serial = seq
                }
                Err(2) => {
                    self.denied += 1;
                    return Ok(Some(Answer::error(2)));
                }
                Err(e) => return Err(e),
            }
            match (proto, op) {
                (5, 1) => clean[20..28].fill(0),
                (6, 1) => clean[12..20].fill(0),
                (7, 1) => {
                    clean[16..24].fill(0);
                    clean[36..44].fill(0)
                }
                _ => {}
            }
        }
        let immediate = match (proto, op) {
            (3, 2) => Answer::words(&[self.epoch, u64at(body, 8)])?,
            (4, 1 | 2) => {
                let (off, n) = packet::stream(body)?;
                clean[4..12].fill(0);
                if op == 2 {
                    if self.half {
                        return Ok(Some(Answer::error(7)));
                    }
                    size = n;
                    data[..n].copy_from_slice(&heap[off..off + n]);
                    Answer::value(n as u64)
                } else {
                    let copied = n.min(self.len);
                    heap[off..off + copied].copy_from_slice(&self.stash[..copied]);
                    self.stash.copy_within(copied..self.len, 0);
                    self.len -= copied;
                    Answer::value(copied as u64)
                }
            }
            (3, 3) | (4, 3 | 4) if body.is_empty() => Answer::value(0),
            (5..=7, _) => Answer::value(0),
            _ => return Err(-5),
        };
        let flight = self.proxy.begin(
            &g.client,
            endpoint(m, self.file.as_ref(), self.id)?,
            caller,
            op,
            &clean[..body.len()],
        )?;
        let mut pending = Pending {
            flight,
            index: i,
            op,
            expected,
        };
        if size != 0 {
            if let Err(e) = channels::send(self.id, &data[..size]) {
                self.proxy.abandon(&mut pending.flight)?;
                return Err(e);
            }
            self.pending = Some(pending);
            return Ok(None);
        }
        let a = self.finish(m, pending, immediate)?;
        match (proto, op) {
            (3, 2) => return self.child(m, a, 2).map(Some),
            (4, 3) => self.half = true,
            (3, 3) | (4, 4) => self.close(m, i)?,
            _ => {}
        }
        Ok(Some(a))
    }
    fn complete(&mut self, m: &mut Manager, heap: &mut [u8], b: &[u8]) -> Core<Answer> {
        let mut p = self.pending.take().ok_or(-5)?;
        let i = p.index;
        let op = p.op;
        let proto = self.grants[i].as_ref().ok_or(-5)?.proto;
        let parsed = if let Some(e) = &p.expected {
            e.parse(proto, op, b)
        } else if self.id == 4 && b.len() <= self.stash.len() {
            Ok((Answer::value(b.len() as u64), 0, 0, 0))
        } else {
            Err(-60)
        };
        let (raw, token, off, count) = match parsed {
            Ok(v) => v,
            Err(e) => {
                self.proxy.abandon(&mut p.flight)?;
                return Err(e);
            }
        };
        let a = self.finish(m, p, raw)?;
        self.completed += 1;
        if a.business != 0 {
            return Ok(a);
        }
        if self.id == 4 {
            self.stash[..b.len()].copy_from_slice(b);
            self.len = b.len();
        }
        if count > 0 {
            heap[off..off + count].copy_from_slice(&b[b.len() - count..]);
        }
        if proto == 5 {
            return self.child(m, a, token);
        }
        if op == 2 && proto >= 6 {
            self.close(m, i)?;
            self.token = 0;
        }
        Ok(a)
    }
}
impl Active {
    #[inline(never)]
    fn start(
        m: &mut Manager,
        id: u64,
        boot: &BootInfo<'_>,
        elf: &[u8],
        pa: u64,
        tables: &mut Tables,
        reuse: bool,
    ) -> Result<Self> {
        let (mapping, app) = Mapping::load(boot, elf, pa, tables, reuse)?;
        let principal = app.principal();
        // SAFETY: newly allocated private GNA1 before RX publication.
        let gna = unsafe {
            core::slice::from_raw_parts_mut((mapping.direct + GNA) as *mut u8, PAGE as usize)
        };
        let epoch = u64at(gna, 8);
        let (scope, proto, name, protocol): (u64, u64, &[u8], &[u8]) = match id {
            4 => (7, 3, b"tunnel", b"glenda.chimera.Access@1.0.0"),
            5 => (10, 5, b"lookup", b"glenda.fs.FileSystem@1.0.0"),
            6 => (12, 7, b"execute", b"glenda.chimera.Agent@1.0.0"),
            _ => return Err("export slot"),
        };
        let mut session = Session {
            id,
            principal,
            epoch,
            token: 0,
            serial: 0,
            proxy: Proxy::new(&app, false).map_err(|_| "export proxy")?,
            file: if id == 5 {
                Some(FilePort::open().map_err(|_| "file endpoint")?)
            } else {
                None
            },
            grants: [None, None],
            pending: None,
            replay: None,
            stash: [0; 4096],
            len: 0,
            half: false,
            denied: 0,
            completed: 0,
            calls: 0,
            duplicates: 0,
        };
        let tag = session
            .command(m, 14, 0, scope, principal, 1)
            .map_err(|_| "export issue")?;
        session
            .grant(m, 0, proto, tag)
            .map_err(|_| "export grant")?;
        names(gna, &[(name, protocol, ROOT)]);
        mapping.publish(tables, elf)?;
        Ok(Self {
            mapping,
            app,
            frame: Frame::new(0, 0),
            decision: 0,
            session,
        })
    }
    fn drive(&mut self, m: &mut Manager, b: &[u8]) -> Core<()> {
        let Mapping {
            direct, win, root, ..
        } = self.mapping;
        // SAFETY: mutually disjoint, pinned window and heap of this stopped
        // thread. Do not retain a Rust reference while executing EL0.
        let page = |off, n| unsafe {
            core::slice::from_raw_parts_mut((direct + off) as *mut u8, n as usize)
        };
        let response = if b.is_empty() {
            None
        } else {
            let answer = self.session.complete(m, page(GNA + PAGE, PAGE), b)?;
            Some((answer, page(TX + win, win)))
        };
        self.app.drive(response, |s| {
            while self.decision < 64 {
                self.decision += 1;
                let d = self.decision;
                let initial = s.run(&INITIAL.lock(), root, d)?;
                run_user(&mut self.frame, initial, root, m.budget).map_err(|_| -44)?;
                let f = &self.frame.regs;
                s.save(d, self.frame.pc, f[31])?;
                let q = Request {
                    number: f[8],
                    handle: f[0],
                    method: f[1],
                    args: f[2..6].try_into().unwrap(),
                };
                let reply =
                    s.submit(q, page(TX, win), page(TX + win, win), |owner, op, data| {
                        self.session
                            .dispatch(m, page(GNA + PAGE, PAGE), owner, op, data)
                    })?;
                let Some(r) = reply else { return Ok(()) };
                self.frame.regs[..3].copy_from_slice(&[r.0 as u64, r.1, r.2]);
                if s.blocked() {
                    return Ok(());
                }
            }
            Err(-5)
        })
    }
}
impl Manager {
    #[inline(never)]
    pub(in crate::startup::virtual_machine) fn step_exports(
        &mut self,
        boot: &BootInfo<'_>,
        client: Option<(&[u8], u64)>,
        tables: &mut Tables,
    ) -> Result<()> {
        if self.seq != 3 {
            return Err("channel outside running phase");
        }
        let mut b = [0; 4224];
        let (id, event) = channels::poll(&mut b)?;
        let (elf, pa) = client.ok_or("missing export tool")?;
        if channels::disorder()
            && id == 5
            && disconnect::handle(self, boot, elf, pa, tables, &event, &b)?
        {
            return Ok(());
        }
        let n = match event {
            channels::Event::Demand => 0,
            channels::Event::Reply(n) => n,
            channels::Event::Posted => return Err("unowned posted request"),
        };
        let active = ACTIVE.lock().take();
        let mut a = match active {
            None if n == 0 => Active::start(self, id, boot, elf, pa, tables, true)?,
            Some(a) if n != 0 && a.session.id == id && a.app.waiting() => a,
            _ => return Err("unmatched export"),
        };
        if let Err(e) = a.drive(self, &b[..n]) {
            log(format_args!(
                "GLENDA:EXPORT error={e} slot={id} method={:x} arg={} calls={} completed={}",
                a.frame.regs[1], a.frame.regs[2], a.session.calls, a.session.completed
            ));
            // Admission has closed. Never release the private root or reuse
            // the guest token on an uncertain reply. Retain cleanup ownership
            // until this generation disconnects at fail-stop.
            if a.app.waiting() {
                let _ = a.app.disconnect();
            }
            *ACTIVE.lock() = Some(a);
            return Err("export client");
        }
        if a.app.waiting() {
            *ACTIVE.lock() = Some(a);
            return Ok(());
        }
        let mut s = a.session;
        if id == 5 {
            if channels::disorder() {
                disconnect::finished()?;
            }
            s.close(self, 0).map_err(|_| "file root")?;
            s.file
                .take()
                .ok_or("file provider")?
                .close()
                .map_err(|_| "file retire")?;
        }
        if s.pending.is_some()
            || s.grants.iter().any(Option::is_some)
            || s.completed != [1, 3, 2][id as usize - 4]
            || s.len != 0
        {
            return Err("live export");
        }
        a.mapping.close(a.app, tables, true)?;
        channels::advance(id)?;
        log(format_args!(
            "GLENDA:EXPORT el=0 slot={id} principal={} b2={} paired={} replay={} denied={} retired=1 image={:x}",
            s.principal,
            s.calls,
            s.completed,
            s.duplicates,
            s.denied,
            Sha256::digest(elf)
        ));
        Ok(())
    }
}
