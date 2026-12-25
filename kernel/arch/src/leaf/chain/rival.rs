//! Transfer only B's protected receiver between two mutually exclusive
//! 040A activations. Neither worker can borrow the other worker's stack.
use super::*;
pub(super) static PEER: Mutex<Option<Loaded>> = Mutex::new(None);
pub(super) static CONTESTED: Mutex<Option<Target>> = Mutex::new(None);
static SENDER: Mutex<Option<EndpointClient>> = Mutex::new(None);

impl Chain {
    pub(super) fn publish_b(&mut self) {
        let b = self.services[1].target.take().unwrap();
        require(CONTESTED.try_lock().unwrap().replace(b).is_none());
    }
    pub(super) fn recover_b(&mut self) {
        let b = CONTESTED.try_lock().unwrap().take().unwrap();
        require(self.services[0].session == Some(b.route.session()));
        require(self.services[1].target.replace(b).is_none());
    }
}

pub(crate) fn register_contender(thread: &glenda_core::carrier::Carrier, local: &mut Space<4>) {
    let mut shared = CONTESTED.try_lock().unwrap();
    let route = &mut shared.as_mut().unwrap().route;
    local.install(4, endpoint(1), 6, SEND, false).unwrap();
    let sender = route
        .register_contender(thread, local, route.session())
        .unwrap();
    require(SENDER.lock().replace(sender).is_none());
}

pub(crate) fn compete(root: Root) {
    let peer_id = root.principal;
    let send = SENDER.lock().take().unwrap();
    let (entry, bounds) = {
        let specs = IMAGES.lock();
        let peer = PEER.lock();
        let a = peer.as_ref().unwrap();
        let images = specs.as_ref().unwrap();
        require(a.image.entry != images[0].image.entry);
        (
            a.image.entry,
            [a.bound, images[1].bound, images[2].bound, images[3].bound],
        )
    };
    let session = CONTESTED.lock().as_ref().unwrap().route.session();
    let mut state = Chain {
        gate,
        root,
        interruptions: 0,
        // No downstream route or session is delegated to this worker.
        // B's attempted C hop must reject the foreign SEND before commit.
        services: bounds.map(|bound| Service {
            bound,
            target: None,
            send,
            session: None,
        }),
        frames: core::array::from_fn(|_| None),
        depth: 0,
        active: [true, false, false, false],
        serial: 0,
        outer_sp: 0,
        samples: 0,
        frame_limit: 1,
        case: Case::Contended,
        trace: 0,
        effects: 0,
        busy: 0,
        rejected: false,
    };
    state.services[0].session = Some(session);
    for (busy, n) in [(true, 1), (false, 2)] {
        state.recover_b();
        state.trace = 0;
        state.rejected = false;
        state.case = if busy { Case::Contended } else { Case::Denied };
        shadow::scoped(Some(n), || {
            state.outer_sp = sp();
            require(stack_ok(
                root,
                state.outer_sp,
                root.lower,
                state.services[0].bound.peak(),
            ));
            let ptr = &raw mut state;
            let prior = CURRENT.swap(ptr, Ordering::AcqRel);
            require(if busy {
                !prior.is_null() && prior == FROZEN.load(Ordering::Acquire)
            } else {
                prior.is_null() && FROZEN.load(Ordering::Acquire).is_null()
            });
            // SAFETY: Separate authenticated A PIE in this running root.
            let outer = unsafe {
                core::mem::transmute::<u64, extern "C" fn(*mut Chain, u64) -> u64>(entry)
            };
            let reply = outer(ptr, 1);
            require(CURRENT.swap(prior, Ordering::AcqRel) == ptr && reply == 0);
            Ok(())
        })
        .unwrap();
        root.check(root.principal);
        require(
            state.rejected
                && state.depth == 0
                && state.frames.iter().all(Option::is_none)
                && state.active == [true, false, false, false],
        );
        if busy {
            require(
                state.busy == 1
                    && state.serial == 0
                    && state.trace == 1
                    && state.effects == 0
                    && state.samples == 4,
            );
            state.publish_b();
            log(format_args!(
                "GLENDA:CHAIN_CONTEND peer={peer_id} route=B result=busy commits=0 effects=0"
            ));
            crate::carrier::call::yield_route(true);
            root.check(root.principal);
        } else {
            require(
                state.serial == 1
                    && state.trace == 121
                    && state.effects == 1
                    && state.samples == 12,
            );
            state.services[1]
                .target
                .as_mut()
                .unwrap()
                .route
                .remove_contender(root.thread)
                .unwrap();
            root.space(|local| local.close(4)).unwrap();
            state.publish_b();
            log(format_args!(
                "GLENDA:CHAIN_RETRY peer={peer_id} route=B commits=1 effects=1 child=denied samples=12 live=0"
            ));
        }
    }
}
