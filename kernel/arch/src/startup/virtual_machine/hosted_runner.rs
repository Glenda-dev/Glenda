//! One LLGo monitor executor. The service has no live native frame while
//! the KHP1 carrier runs. A managed root remembers the first permit number
//! for each activation, independently of how many IRQ slices it consumes.
use super::*;
use glenda_go_runtime::{
    Error,
    handoff::{Carrier, Machine, Ticket},
};

pub(super) struct Runner<'a> {
    carrier: Carrier<'a, Service>,
    continuation: guest_ram::Continuation<'a>,
    owner: Machine,
    last: Option<Ticket>,
    completed: u64,
    interrupts: u64,
    count: &'a mut u64,
}

impl<'a> Runner<'a> {
    pub(super) fn new(
        service: Service,
        owner: Machine,
        frames: &'a mut [[u64; 4]; 1],
        span: &'a mut [[u64; 4]; 3],
        count: &'a mut u64,
    ) -> Result<Self> {
        let carrier = Carrier::new(service, frames, owner.execution, service.entry)
            .map_err(|_| "KHP1 Go registration")?;
        let continuation = guest_ram::Continuation::new(span, owner.execution)
            .map_err(|_| "KHP1 Go continuation")?;
        Ok(Self {
            carrier,
            continuation,
            owner,
            last: None,
            completed: 0,
            interrupts: 0,
            count,
        })
    }

    pub(super) fn activate(
        &mut self,
        account: &mut hosted::Account,
        execute: impl FnOnce(&mut hosted::Account) -> Result<u64>,
    ) -> Result<u64> {
        let next = account
            .permits
            .checked_add(1)
            .ok_or("KHP1 permit overflow")?;
        let irq = account.interrupts;
        let ticket = self
            .carrier
            .suspend(self.owner, |_, ticket| {
                self.continuation.publish(ticket, next)
            })
            .map_err(|_| "KHP1 suspend")?;
        self.carrier.stop_mutators();
        self.continuation
            .scan(&self.carrier)
            .map_err(|_| "KHP1 stopped roots")?;
        let status = execute(account)?;
        self.carrier
            .complete(ticket, account.permits)
            .map_err(|_| "KHP1 exit receipt")?;
        if self.carrier.with_permit(|_| ()) != Err(Error::State)
            || self.carrier.resume(self.owner, ticket, |_, _, _| ()) != Err(Error::State)
        {
            return Err("KHP1 monitor ran during STW");
        }
        self.carrier.resume_mutators();
        self.carrier
            .resume(self.owner, ticket, |_, last, root| {
                let first = self.continuation.consume(ticket, root)?;
                if first != next
                    || last != account.permits
                    || last < first
                    || last - first != account.interrupts - irq
                {
                    return Err(Error::State);
                }
                Ok(())
            })
            .map_err(|_| "KHP1 monitor resume")?
            .map_err(|_| "KHP1 activation accounting")?;
        self.last = Some(ticket);
        self.completed += 1;
        self.interrupts += account.interrupts - irq;
        Ok(status)
    }

    pub(super) fn call(&mut self, words: &mut [u64]) -> Result<()> {
        *self.count += 1;
        self.carrier
            .with_permit(|service| service.call(words))
            .map_err(|_| "KHP1 monitor permit")?
    }

    pub(super) fn retire(&mut self, b: &mut Binding) -> Result<()> {
        let last = self.last.take().ok_or("KHP1 missing terminal receipt")?;
        let entries = self
            .carrier
            .retire()
            .map_err(|_| "KHP1 executor retirement")?;
        if entries != self.completed
            || self.carrier.complete(last, 1) != Err(Error::Stale)
            || self.carrier.with_permit(|_| ()) != Err(Error::State)
            || b.carrier.access().is_ok()
            || b.carrier.enter(&INITIAL.lock()).is_ok()
        {
            return Err("KHP1 stale activation");
        }
        self.continuation
            .retire(&self.carrier)
            .map_err(|_| "KHP1 terminal roots")?;
        log(format_args!(
            "GLENDA:KHI hosted STW entries={} irq={} reachable=2 reclaimed=1 released=2 stale=1 denied=1",
            entries, self.interrupts
        ));
        Ok(())
    }
}
