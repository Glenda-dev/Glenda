//! External pages have no ordinary frame index. The regular VM decoder
//! rejects their PA, preventing fork, COW, alias and permission conversion.
use super::*;
use crate::startup::fabric::{self, Permit, Window};
use glenda_module::assembly::fabric::FilePermit;

#[derive(Clone, Copy)]
pub(super) struct Mapping {
    pub(super) root: u64,
    start: u64,
    node: u64,
    window: Window,
}

impl Vm {
    pub(crate) fn admit_file(&mut self, root: u64, va: u64, file: &FilePermit) -> Result<u64, i64> {
        if root == 0 || root != self.current {
            return Err(-13);
        }
        if self.external.is_some() {
            return Err(-16);
        }
        let end = range(va, file.bytes)?;
        self.map_capacity(va, end, false)?;
        self.edit_root(root);
        for page in (va..end).step_by(PAGE as usize) {
            self.tables.prepare(root, page, false, 0)?;
        }
        let window = fabric::shared(
            file.node,
            Permit {
                manager_epoch: file.manager,
                alloc_gen: file.allocation,
                join_gen: file.join,
                offset: file.offset,
                bytes: file.bytes,
                write: file.access == 3,
            },
        )
        .map_err(|_| -13)?;
        self.external = Some(Mapping {
            root,
            start: va,
            node: file.node,
            window,
        });
        for i in (0..window.bytes).step_by(PAGE as usize) {
            let value = machine::leaf(window.pa + i, USER | file.access as u32, 0, false);
            if self.tables.set_leaf(root, va + i, value).is_err() {
                self.release_file(root, va, end)?;
                return Err(-12);
            }
        }
        crate::platform::log(format_args!(
            "GLENDA:PERSONA shared file admitted bytes={}",
            window.bytes
        ));
        Ok(va)
    }

    pub(super) fn release_file(&mut self, root: u64, start: u64, end: u64) -> Result<(), i64> {
        let Some(m) = self.external.filter(|m| m.root == root) else {
            return Ok(());
        };
        let high = m.start + m.window.bytes;
        if end <= m.start || start >= high {
            return Ok(());
        }
        if start > m.start || end < high {
            return Err(-22);
        }
        self.edit_root(root);
        for page in (m.start..high).step_by(PAGE as usize) {
            self.tables.set_leaf(root, page, 0)?;
        }
        // SAFETY: User translations were retired before editing. The
        // sole root holding this window now contains no surviving alias.
        unsafe { fabric::release(m.node, m.window) }.map_err(|_| -5)?;
        self.external = None;
        crate::platform::log(format_args!("GLENDA:PERSONA shared file retired"));
        Ok(())
    }
}

impl Vm {
    /// Ordinary copy_{to,from}_user only. File writeback and page population
    /// must never act on this external page. Keep no kernel alias between calls.
    pub(super) fn file_fragment(
        &self,
        va: u64,
        requested: usize,
        write: bool,
        copy: impl FnOnce(*mut u8, usize),
    ) -> Result<usize, i64> {
        let Some(m) = self
            .external
            .filter(|m| m.root == self.current && m.start <= va && va - m.start < m.window.bytes)
        else {
            return Ok(0);
        };
        let n = requested.min((PAGE - va % PAGE) as usize);
        fabric::with_range(&m.window, va - m.start, n as u64, write, |ptr| copy(ptr, n))
            .map_err(|_| -14)?;
        Ok(n)
    }
}

impl Vm {
    pub(crate) fn owns_data(&self, va: u64, n: u64) -> bool {
        self.external
            .is_some_and(|m| m.root == self.current && m.start == va && m.window.bytes == n)
    }
    pub(super) fn file_key(&self, va: u64) -> Option<(u64, u64)> {
        let m = self
            .external
            .filter(|m| m.root == self.current && va >= m.start && va - m.start < m.window.bytes)?;
        Some((m.window.child_oid, (va - m.start) / PAGE))
    }
}
