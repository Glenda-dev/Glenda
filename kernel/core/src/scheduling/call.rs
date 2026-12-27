//! Adapter for the frozen 0410..0419 register contract. Extras are
//! protected platform inputs, never additional caller registers.
use super::*;
use crate::invoke::{ADMIN, INVOKE, NO_CALL, NO_METHOD, Request, UNSUPPORTED};

pub enum Input<'a> {
    None,
    Bind(Pages<'a>, [u64; 12]),
    Census(&'a Online),
    Fallback(bool),
}

impl<'a, const N: usize, const T: usize, const B: usize> Cpu<'a, N, T, B> {
    pub fn invoke<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        r: Request,
        input: Input<'a>,
        now: u64,
    ) -> Reply {
        self.call(c, r, input, now).unwrap_or_else(Reply::error)
    }
    fn call<const C: usize, const W: usize>(
        &mut self,
        c: &mut Context<C, W>,
        r: Request,
        input: Input<'a>,
        now: u64,
    ) -> Result<Reply> {
        if r.number != INVOKE {
            return Err(NO_CALL);
        }
        let op = r.method as u32;
        if !(0x410..=0x419).contains(&op) {
            return Err(NO_METHOD);
        }
        if r.method >> 32 != 0 || c.subject == 0 {
            return Err(INVALID);
        }
        if op >= 0x418 {
            if r.handle != ADMIN || !c.admin {
                return Err(DENIED);
            }
            right(c.space, ADMIN, 4, 16)?;
        } else {
            if r.handle != c.target {
                return Err(DENIED);
            }
            self.target(c)?;
        }
        let [a, b, d, e] = r.args;
        super::gateway::check_args(r)?;
        let pending = |ticket| Reply(-16, ticket, 0);
        let ok = |(a, b)| Reply(0, a, b);
        Ok(match op {
            0x410 => {
                let Input::Bind(pages, record) = input else {
                    return Err(UNSUPPORTED);
                };
                ok(self.bind(c, pages, record, now)?)
            }
            0x411 => ok(self.budget(c, r.args, now)?),
            0x412 => self.schedule(c, a, b, d, now),
            0x413 => ok(self.acknowledge(c, a, b)?),
            0x414 => pending(self.drop_budget(c, a)?),
            0x415 => pending(self.unbind(c, a, matches!(input, Input::Fallback(true)))?),
            0x416 => {
                let Input::Census(census) = input else {
                    return Err(UNSUPPORTED);
                };
                pending(self.cpu_control(c, a, b, census)?)
            }
            0x417 => ok(self.cpu_info(c)?),
            0x418 => {
                if b != u64::from(self.id) {
                    return Err(DENIED);
                }
                Reply(0, self.reserve_entry(c, a, d, e, now)?, 0)
            }
            0x419 => pending(self.unreserve(c, a, matches!(input, Input::Fallback(true)))?),
            _ => return Err(NO_METHOD),
        })
    }
}
