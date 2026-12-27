//! The non-heap handoff contains no pointer to a managed object. An
//! executor frame roots the private continuation, which retains the
//! monitor's resume word through a typed pointer. Read only with a P.
use glenda_go_runtime::{
    Error, Layout,
    handoff::{Carrier, Ticket},
    heap::{Allocation, Heap},
};

const SCALARS: Layout<'static> = Layout {
    bytes: 32,
    pointer_bytes: 0,
    bitmap: &[],
};
const RECORD: Layout<'static> = Layout {
    bytes: 32,
    pointer_bytes: 8,
    bitmap: &[1],
};

pub(in crate::startup::virtual_machine) struct Continuation<'a> {
    heap: Heap<'a, 3, 4>,
    resume: Allocation,
    link: Allocation,
    previous: Option<Allocation>,
}
impl<'a> Continuation<'a> {
    pub(in crate::startup::virtual_machine) fn new(
        span: &'a mut [[u64; 4]; 3],
        epoch: u64,
    ) -> Result<Self, Error> {
        let mut heap = Heap::new(span, epoch)?;
        let resume = heap.allocate(RECORD)?;
        let link = heap.allocate(SCALARS)?;
        // Before publication the frame refers to an empty receipt. The
        // first real suspension replaces it with the live monitor record.
        let initial = heap.allocate(SCALARS)?;
        heap.link(resume, 0, Some(initial))?;
        Ok(Self {
            heap,
            resume,
            link,
            previous: Some(initial),
        })
    }
    pub(in crate::startup::virtual_machine) fn publish(
        &mut self,
        ticket: Ticket,
        receipt: u64,
    ) -> Result<u64, Error> {
        if receipt == 0 {
            return Err(Error::State);
        }
        self.heap.scalar(self.resume, 1, ticket.sequence())?;
        self.heap.scalar(self.link, 0, receipt)?;
        self.heap.link(self.resume, 0, Some(self.link))?;
        self.heap.address(self.resume)
    }
    pub(in crate::startup::virtual_machine) fn scan<S>(
        &mut self,
        carrier: &Carrier<'_, S>,
    ) -> Result<(), Error> {
        let mut out = [0];
        let roots = carrier.roots(&mut out)?;
        let old = self.previous;
        if roots != [self.heap.address(self.resume)?]
            || self.heap.sweep(roots)? != usize::from(old.is_some())
            || self.heap.live_count() != 2
            || old.is_some_and(|prior| self.heap.read(prior) != Err(Error::Stale))
        {
            return Err(Error::State);
        }
        self.previous = None;
        Ok(())
    }
    pub(in crate::startup::virtual_machine) fn consume(
        &mut self,
        ticket: Ticket,
        root: u64,
    ) -> Result<u64, Error> {
        let data = self.heap.read(self.resume)?;
        if self.previous.is_some()
            || self.heap.address(self.resume)? != root
            || data[0] != self.heap.address(self.link)?
            || data[1] != ticket.sequence()
        {
            return Err(Error::Stale);
        }
        let receipt = self.heap.read(self.link)?[0];
        if receipt == 0 {
            return Err(Error::Stale);
        }
        self.heap.scalar(self.link, 0, 0)?;
        Ok(receipt)
    }
    pub(in crate::startup::virtual_machine) fn retire<S>(
        &mut self,
        carrier: &Carrier<'_, S>,
    ) -> Result<(), Error> {
        if !carrier.roots(&mut [])?.is_empty()
            || self.heap.sweep(&[])? != 2
            || self.heap.live_count() != 0
        {
            return Err(Error::State);
        }
        Ok(())
    }
}
