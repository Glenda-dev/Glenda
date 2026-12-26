//! Signed opt-in scopes workload. No VM device grant is inferred from a
//! manager handle. The supervisor supplies independent approved branches.
use super::*;
const ISSUE: u64 = 14;
const CHECK: u64 = 15;
const STAGE: u64 = 16;
const CONFIRM: u64 = 17;
const REVOKE: u64 = 18;
impl Manager {
    pub(super) fn access_probe(&mut self) -> Result<()> {
        let mut call =
            |op: u64, owner: u64, h: u64, a: u64, b: u64, c: u64, want: u64| -> Result<u64> {
                let mut w = [0; 32];
                w[..10].copy_from_slice(&[op, SUBJECT, SUPERVISOR, 7, 3, owner, h, a, b, c]);
                let (rc, r) = self.exchange(w)?;
                if rc != want
                    || r[1..] != [0; 3]
                    || ((op == ISSUE || op == STAGE) && want == 0) != (r[0] != 0)
                {
                    return Err("scope check");
                }
                Ok(r[0])
            };
        call(CHECK, 40, u64::MAX, 1, 1, 0, 4)?;
        let audit = call(ISSUE, 40, 0, 1, 100, 1, 0)?;
        call(CHECK, 40, audit, 1, 2, 0, 2)?;
        call(CHECK, 40, audit, 1, 4, 0, 2)?;
        let observer = call(STAGE, 40, audit, 1, 3, 2, 0)?;
        call(CONFIRM, 40, observer, 0, 0, 0, 0)?;
        call(CHECK, 40, observer, 2, 1, 0, 0)?;
        call(CHECK, 40, observer, 2, 2, 0, 2)?;
        let terminal = call(ISSUE, 41, 0, 6, 101, 1, 0)?;
        call(CHECK, 41, terminal, 3, 2, 0, 2)?;
        let stream = call(STAGE, 41, terminal, 3, 1, 2, 0)?;
        call(CHECK, 41, stream, 4, 2, 0, 2)?;
        call(CONFIRM, 41, stream, 0, 0, 0, 0)?;
        call(CHECK, 41, stream, 4, 2, 0, 0)?;
        let tunnel = call(ISSUE, 42, 0, 7, 102, 1, 0)?;
        call(CHECK, 42, tunnel, 3, 1, 0, 2)?;
        call(CHECK, 42, tunnel, 3, 2, 0, 0)?;
        let lookup = call(ISSUE, 43, 0, 10, 103, 1, 0)?;
        let file = call(STAGE, 43, lookup, 5, 1, 2, 0)?;
        call(STAGE, 43, lookup, 5, 1, 2, 4)?;
        call(CONFIRM, 43, file, 0, 0, 0, 0)?;
        call(CHECK, 43, file, 6, 1, 0, 0)?;
        call(CHECK, 43, file, 4, 2, 0, 2)?;
        call(CHECK, 42, file, 6, 1, 0, 2)?;
        let pending = call(STAGE, 43, lookup, 5, 1, 3, 0)?;
        call(REVOKE, 43, lookup, 0, 0, 0, 0)?;
        call(CONFIRM, 43, pending, 0, 0, 0, 7)?;
        call(CHECK, 43, file, 6, 1, 0, 7)?;
        let agent = call(ISSUE, 44, 0, 12, 104, 1, 0)?;
        call(CHECK, 44, agent, 7, 1, 0, 0)?;
        call(CHECK, 44, agent, 3, 1, 0, 2)?;
        for (owner, h) in [(40, audit), (41, terminal), (42, tunnel), (44, agent)] {
            call(REVOKE, owner, h, 0, 0, 0, 0)?;
        }
        call(CHECK, 41, stream, 4, 2, 0, 7)?;
        log(format_args!(
            "GLENDA:SCOPES branches=5 grants=4 denied=9 stale=2 closed=3"
        ));
        Ok(())
    }
}
