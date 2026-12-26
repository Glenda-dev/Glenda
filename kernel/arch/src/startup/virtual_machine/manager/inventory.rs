//! Resource supervisor for VM products. View methods are real RPCs and
//! private decisions execute on the signed LLGo management carrier.
use super::*;
const SNAPSHOT: u64 = 8;
const RESERVE: u64 = 9;
const PUBLISH: u64 = 10;
const OPEN: u64 = 11;
const RELEASE: u64 = 12;
const SETTLE: u64 = 13;

impl Manager {
    pub(super) fn snapshot(&mut self, version: u64, mask: u64) -> Result<()> {
        let epoch = self.provider.enumerate(&mut self.owner, version, mask)?;
        let mut w = [0; 32];
        w[..7].copy_from_slice(&[SNAPSHOT, SUBJECT, SUPERVISOR, 0, 0, version, mask]);
        w[7..10].copy_from_slice(&epoch);
        if self.exchange(w)?.0 != 0 {
            return Err("resource snapshot");
        }
        self.words[24..28].copy_from_slice(&[7, mask, 1, 1]);
        if version == 1 {
            log(format_args!(
                "GLENDA:VIEW partition=1 version=1 resources={mask} stale=denied transport=0510"
            ));
        }
        Ok(())
    }

    fn device(&mut self, op: u64, id: [u64; 2], args: [u64; 4], expected: u64) -> Result<u64> {
        let mut w = [0; 32];
        w[..5].copy_from_slice(&[op, SUBJECT, SUPERVISOR, id[0], id[1]]);
        w[5..9].copy_from_slice(&args);
        let (rc, result) = self.exchange(w)?;
        if rc != expected
            || result[1..] != [0; 3]
            || (op == RESERVE && expected == 0) != (result[0] != 0)
        {
            log(format_args!("resource op={op} rc={rc} expected={expected}"));
            return Err("unexpected resource decision");
        }
        Ok(result[0])
    }

    // Optional, explicitly signed boot workload. Two resource owners on the
    // same virtual disk, before the VM takes its actual live assignment.
    pub(super) fn resource_probe(&mut self) -> Result<()> {
        let a = [7, 2];
        let b = [8, 2];
        let first = self.device(RESERVE, a, [1, 1, 3, 1], 0)?;
        if first != self.device(RESERVE, a, [1, 1, 3, 1], 0)? {
            return Err("duplicate reserve");
        }
        self.device(RESERVE, b, [1, 1, 3, 1], 8)?;
        self.snapshot(2, 6)?;
        self.device(PUBLISH, a, [2, first, 0, 0], 4)?;
        self.device(OPEN, a, [2, first, 1, 0], 7)?;
        self.snapshot(3, 7)?;
        self.device(RESERVE, b, [3, 1, 3, 3], 8)?;
        self.device(SETTLE, a, [0, first, 0, 1], 0)?;
        let second = self.device(RESERVE, b, [3, 1, 3, 3], 0)?;
        self.device(PUBLISH, b, [3, second, 0, 0], 0)?;
        self.device(OPEN, b, [3, second, 3, 0], 0)?;
        self.device(SETTLE, b, [0, second, 8, 1], 5)?;
        self.device(RELEASE, b, [0, second, 0, 0], 0)?;
        self.device(SETTLE, b, [0, second, 8, 1], 5)?;
        self.snapshot(4, 7)?;
        self.device(RESERVE, a, [4, 1, 3, 4], 8)?;
        self.device(SETTLE, b, [0, second, 0, 1], 0)?;
        let fresh = self.device(RESERVE, a, [4, 1, 3, 4], 0)?;
        if second == first || fresh == second || fresh == first {
            return Err("recycled device token");
        }
        self.device(PUBLISH, a, [4, fresh, 0, 0], 0)?;
        self.device(RELEASE, b, [0, second, 0, 0], 4)?;
        self.device(SETTLE, b, [0, second, 0, 1], 4)?;
        self.device(SETTLE, a, [0, fresh, 0, 0], 0)?;
        let (code, info) = self.provider.call(&mut self.owner, 1, 0, 0)?;
        if code != 0 || info != [1, 4, 1, 3, 0, 0, 0, 0] {
            return Err("lost shared view");
        }
        log(format_args!(
            "GLENDA:RESOURCE virtual_volume=1 owners=2 versions=4 conflict=3 blocked=2 late=2 view=alive"
        ));
        Ok(())
    }
}
