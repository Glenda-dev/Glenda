//! The approved partition instance owns the View receiver. Its call gate
//! accepts only a private owned record and never a manager-supplied pointer.
use super::*;
use glenda_core::carrier::user_module::ViewLink;
const VA: u64 = SERVICE_VA + 8 * BIG;

pub(super) struct Provider {
    host: Hosted,
    pub link: ViewLink,
    layout: chimera::Layout,
    pa: u64,
    win: u64,
}
fn enter(host: &mut Hosted, l: &chimera::Layout, method: usize) -> core::result::Result<u64, i64> {
    let e = host.enter(&INITIAL.lock())?;
    let args = match method {
        0 => e.args,
        6 => [32, e.tls + 256, 0, 0],
        _ => [8, 1, method as u64, 0],
    };
    // SAFETY: e owns the fixed stack and TLS until the matching leave.
    let result = unsafe { enter_kernel(VA + l.entries[method] as u64, e.sp, e.tls, args.as_ptr()) };
    host.leave(&INITIAL.lock())?;
    Ok(result)
}

fn work(
    host: &mut Hosted,
    l: &chimera::Layout,
    w: &mut [u64; 32],
) -> core::result::Result<u64, i64> {
    let packet = (VA + l.tls as u64 + 256) as *mut [u64; 32];
    // SAFETY: Only the stopped provider owns this extra RW runtime area.
    unsafe { packet.write_volatile(*w) };
    fence(Ordering::Release);
    let code = enter(host, l, 6)?;
    fence(Ordering::Acquire);
    // SAFETY: The provider returned to the supervisor without retaining the packet.
    *w = unsafe { packet.read_volatile() };
    Ok(code)
}
impl Provider {
    pub fn start(
        boot: &BootInfo<'_>,
        index: &assembly::Index<'_>,
        ram: &mut Ram,
        tables: &mut Tables,
    ) -> Result<Self> {
        let module = index.module(4)?;
        let pa = ram.take(3 * BIG, BIG)?;
        let win = boot.window_bytes();
        if win < PAGE || win > BIG / 2 {
            return Err("view windows");
        }
        let direct = machine::DIRECT + pa;
        // SAFETY: The aligned lease is private and not yet executable.
        let stage = unsafe { core::slice::from_raw_parts_mut(direct as *mut u8, BIG as usize) };
        let l = chimera::inspect(
            module.contract,
            payload(boot, 4, 1)?,
            index.development().then_some(183),
            183,
            Some(stage),
        )?;
        if boot.features() & l.description.required != l.description.required {
            return Err("view features");
        }
        let (code, ro, data) = (l.rx as u64, l.ro as u64, l.rw as u64);
        let table = &mut stage[l.table..l.table + 48];
        table[..16].copy_from_slice(b"GHT1\x01\0\0\0\x30\0\0\0\0\0\0\0");
        table[16..].copy_from_slice(&l.description.runtime);
        let c = HostedConfig {
            code: [VA, code],
            ro: [VA + code, ro],
            data: [VA + code + ro, data],
            stack: [VA + STACK, STACK_LEN],
            tx: VA + TX,
            rx: VA + TX + win,
            tls: VA + l.tls as u64,
            entry: VA + l.entries[0] as u64,
            invoke_va: denied as *const () as u64,
        };
        // SAFETY: Separate private RX allocation in the third grant.
        let rx = unsafe {
            core::slice::from_raw_parts_mut((direct + TX + win) as *mut u8, win as usize)
        };
        let mut host = Hosted::register(&mut INITIAL.lock(), boot, &c, [pa, pa + BIG, pa + TX], rx)
            .map_err(|_| "view 040A")?;
        let link = ViewLink::install(host.space_mut()).map_err(|_| "view endpoint")?;
        install(
            stage,
            module,
            index.instance(3)?,
            VA,
            &l,
            link.grants(host.space_mut()).map_err(|_| "view grants")?,
        )?;
        machine::publish_code(direct, code);
        for n in 0..3 {
            tables.withdraw_ram(pa + n * BIG)?;
        }
        for (off, len, f) in [
            (0, code, 5),
            (code, ro, 1),
            (code + ro, data, 3),
            (STACK, STACK_LEN, 3),
            (TX, win, 3),
            (TX + win, win, 1),
        ] {
            tables.map(tables.root, VA + off, pa + off, len, f, 0)?;
        }
        machine::activate(tables.root, tables.low);
        for method in 0..=2 {
            if enter(&mut host, &l, method).map_err(|_| "view lifecycle")? != 0 {
                return Err("view start");
            }
        }
        Ok(Self {
            host,
            link,
            layout: l,
            pa,
            win,
        })
    }

    pub(super) fn directory(
        &mut self,
    ) -> core::result::Result<glenda_core::carrier::user_module::tool::Port<'_>, i64> {
        glenda_core::carrier::user_module::tool::Port::directory(&mut self.host, &self.link)
    }
    // Operation four is private to the protected supervisor. Service
    // operations use an independent principal and an issued child ID.
    pub(super) fn reader(
        &mut self,
        owner: u64,
        id: u64,
        method: u64,
        a: u64,
        b: u64,
    ) -> core::result::Result<(u64, [u64; 8]), i64> {
        self.link.grants(self.host.space_mut())?;
        let mut w = [0; 32];
        match method {
            4 => {
                w[..5].copy_from_slice(&[4, self.link.principal(), self.link.session(), owner, id])
            }
            1..=3 => w[..5].copy_from_slice(&[method, owner, id, a, b]),
            _ => return Err(-7),
        }
        let rc = work(&mut self.host, &self.layout, &mut w)?;
        Ok((rc, w[8..16].try_into().unwrap()))
    }
    pub(super) fn call(
        &mut self,
        owner: &mut Owner,
        method: u64,
        version: u64,
        after: u64,
    ) -> Result<(u64, [u64; 8])> {
        let l = &self.layout;
        match owner {
            Owner::Kernel(m, _) => {
                self.link
                    .call_kernel(m, &mut self.host, method, version, after, |h, w| {
                        work(h, l, w)
                    })
            }
            Owner::User(m, _) => {
                self.link
                    .call_user(m, &mut self.host, method, version, after, |h, w| {
                        work(h, l, w)
                    })
            }
        }
        .map_err(|_| "view channel")
    }

    pub fn enumerate(
        &mut self,
        owner: &mut Owner,
        version: u64,
        approved: u64,
    ) -> Result<[u64; 3]> {
        let mut w = [0; 32];
        w[..8].copy_from_slice(&[
            0,
            self.link.principal(),
            self.link.session(),
            version,
            1,
            1,
            if approved & 1 != 0 { VOLUME_BYTES } else { 0 },
            approved,
        ]);
        if work(&mut self.host, &self.layout, &mut w).map_err(|_| "view install")? != 0 {
            return Err("view setup");
        }
        let (rc, info) = self.call(owner, 1, 0, 0)?;
        if rc != 0 || info != [1, version, 1, u64::from(approved.count_ones()), 0, 0, 0, 0] {
            return Err("view identity");
        }
        if self.call(owner, 2, info[1] + 1, 0)? != (4, [0; 8]) {
            return Err("view stale acceptance");
        }
        let mut mask = 0;
        let mut after = 0;
        let mut epochs = [0; 3];
        for id in 1..=3 {
            if approved & (1 << (id - 1)) == 0 {
                continue;
            }
            let (rc, item) = self.call(owner, 2, info[1], after)?;
            if rc != 0
                || item[..4] != [id, info[1], id, if id == 1 { VOLUME_BYTES } else { 0 }]
                || item[4] == 0
            {
                return Err("unexpected resource");
            }
            epochs[id as usize - 1] = item[1];
            mask |= 1 << (item[2] - 1);
            after = item[0];
        }
        if self.call(owner, 2, info[1], after)? != (0, [0; 8]) {
            return Err("unexpected extra resources");
        }
        if mask != approved {
            return Err("resource mask");
        }
        Ok(epochs)
    }

    pub fn close(&mut self, owner: &mut Owner) -> Result<()> {
        if self.call(owner, 3, 0, 0)? != (0, [0; 8]) {
            return Err("view close");
        }
        Ok(())
    }

    pub fn retire(mut self, tables: &mut Tables) -> Result<()> {
        for n in 3..=5 {
            if enter(&mut self.host, &self.layout, n).map_err(|_| "view finish")? != 0 {
                return Err("view lifecycle failed");
            }
        }
        let (code, ro, data) = (
            self.layout.rx as u64,
            self.layout.ro as u64,
            self.layout.rw as u64,
        );
        for (off, len, f) in [
            (0, code, 5),
            (code, ro, 1),
            (code + ro, data, 3),
            (STACK, STACK_LEN, 3),
            (TX, self.win, 3),
            (TX + self.win, self.win, 1),
        ] {
            tables.withdraw_exact(VA + off, self.pa + off, len, f)?;
        }
        machine::activate(tables.root, tables.low);
        self.link
            .retire(self.host.space_mut())
            .map_err(|_| "view receiver retirement")?;
        self.host
            .retire(&mut INITIAL.lock())
            .map_err(|_| "view carrier retirement")?;
        for n in 0..3 {
            tables.map(
                tables.root,
                machine::DIRECT + self.pa + n * BIG,
                self.pa + n * BIG,
                BIG,
                3,
                0,
            )?;
        }
        machine::activate(tables.root, tables.low);
        // SAFETY: Both ends are retired and all executable mappings withdrawn.
        unsafe {
            core::ptr::write_bytes(
                (machine::DIRECT + self.pa) as *mut u8,
                0,
                (3 * BIG) as usize,
            )
        };
        log(format_args!("GLENDA:VIEW closed=1 retired=1"));
        Ok(())
    }
}
