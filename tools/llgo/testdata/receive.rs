//! Freestanding single-carrier ABI test. Only this executable owns these
//! imports. There are no threads, interrupts or unwinding paths here.
#![no_std]
#![no_main]

use core::{mem::MaybeUninit, ptr};
use glenda_go_runtime::{
    Layout,
    collector::{Object, collect},
    lifecycle::{Delivery, Executor},
};

type Frame = [u64; 4];
#[repr(C)]
struct Tls {
    shadow: *mut u64,
    suspended: *mut Frame,
}

// All callbacks are synchronous on the single test carrier. No Rust
// reference to TLS or to a foreign stack slot crosses a generated call.
static mut TLS: Tls = Tls {
    shadow: ptr::null_mut(),
    suspended: ptr::null_mut(),
};
static mut PARENT: *mut Frame = ptr::null_mut();
static mut CHILD: *mut Frame = ptr::null_mut();
static mut PARAM: *const u64 = ptr::null();
static mut CHANNEL: u64 = 0;
static mut MESSAGE: Option<u64> = None;
static mut FREES: u32 = 0;
static mut ALLOCS: u32 = 0;
static mut ROOT: *mut *mut u64 = ptr::null_mut();

unsafe extern "C" {
    #[link_name = "glenda/tools/llgo/testdata.Receive"]
    fn receive(parameter: *const u64) -> MaybeUninit<u64>;
    #[link_name = "glenda/tools/llgo/testdata.Receive$resume"]
    fn resume(tls: *mut Tls, frame: *mut Frame, out: *mut u64) -> i32;
    #[link_name = "glenda/tools/llgo/testdata.input"]
    static mut INPUT: *mut u64;
    #[link_name = "glenda/tools/llgo/testdata.$registerGCRoots"]
    fn register();
    static glenda_receive_bitmap: *const u8;
    fn probe_fatal() -> !;
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { probe_fatal() }
}

#[unsafe(export_name = "runtime.gcRegisterRootTable")]
unsafe extern "C" fn register_roots(node: *const usize) {
    unsafe {
        assert!(ROOT.is_null() && *node.add(2) == 1);
        let entry = *node.add(1) as *const usize;
        assert!(*entry == (&raw mut INPUT).addr() && *entry.add(1) == 8);
        ROOT = *entry as *mut *mut u64;
    }
}

#[unsafe(export_name = "runtime.tlsPtr")]
extern "C" fn tls() -> *mut Tls {
    &raw mut TLS
}

unsafe fn push(t: *mut Tls, frame: *mut u64, n: usize) {
    unsafe {
        assert!(t == tls() && TLS.shadow.is_null());
        for i in 2..2 + n {
            assert!(*frame.add(i) == 0);
        }
        *frame = 0;
        *frame.add(1) = n as u64;
        TLS.shadow = frame;
    }
}

#[unsafe(export_name = "runtime.gcPush2")]
unsafe extern "C" fn push2(t: *mut Tls, frame: *mut u64) {
    unsafe { push(t, frame, 2) }
}
#[unsafe(export_name = "runtime.gcPush3")]
unsafe extern "C" fn push3(t: *mut Tls, frame: *mut u64) {
    unsafe { push(t, frame, 3) }
}
#[unsafe(export_name = "runtime.gcPop")]
unsafe extern "C" fn pop(t: *mut Tls, frame: *mut u64) {
    unsafe {
        assert!(t == tls() && TLS.shadow == frame);
        TLS.shadow = ptr::null_mut();
    }
}

#[unsafe(export_name = "runtime.chanrecvGo")]
unsafe extern "C" fn recv(channel: *mut u64, out: *mut u64, block: bool) -> bool {
    unsafe {
        assert!(block && channel == &raw mut CHANNEL && *ROOT == channel);
        assert!(
            *TLS.shadow.add(2) == PARAM.addr() as u64
                && *TLS.shadow.add(3) == channel.addr() as u64
        );
        if let Some(value) = MESSAGE {
            *out = value;
            return true;
        }
        *out = 0;
        *CHILD = [0, deliver as *const () as u64, (1 << 32) | 1, 0];
        TLS.suspended = CHILD;
        false
    }
}

fn collect_at(roots: &[u64]) {
    // The parameter is an interior pointer into a two-word live allocation.
    let base = unsafe { PARAM.sub(1) };
    let object = Object {
        base: base.addr() as u64,
        words: unsafe { core::slice::from_raw_parts(base, 2) },
        layout: Layout {
            bytes: 16,
            pointer_bytes: 0,
            bitmap: &[],
        },
    };
    assert!(collect(&[object], roots, &mut [0], |_| panic!()) == Ok(0));
}

#[unsafe(export_name = "runtime.coroAllocFrame")]
unsafe extern "C" fn alloc(bytes: usize) -> *mut Frame {
    unsafe {
        assert!(bytes == 32 && TLS.suspended == CHILD && *TLS.shadow.add(1) == 2);
        assert!(*TLS.shadow.add(3) == CHILD.addr() as u64);
        collect_at(&[*TLS.shadow.add(2)]);
        ALLOCS += 1;
        PARENT
    }
}
#[unsafe(export_name = "runtime.coroSuspend")]
unsafe extern "C" fn suspend(state: i32, frame: *mut Frame) {
    unsafe {
        assert!(state == 1 && frame == PARENT && frame == TLS.suspended);
        assert!(*TLS.shadow.add(2) == frame.addr() as u64 && *TLS.shadow.add(3) == 0);
    }
}
#[unsafe(export_name = "runtime.coroFreeFrame")]
unsafe extern "C" fn free(frame: *mut Frame) {
    unsafe {
        // Reclamation is deferred until after the generated root pop.
        assert!(frame == CHILD && (*PARENT)[0] == 0 && FREES == 0);
        FREES += 1;
    }
}
unsafe extern "C" fn deliver(t: *mut Tls, frame: *mut Frame, out: *mut u64) -> i32 {
    unsafe {
        assert!(t == tls() && frame == CHILD && *TLS.shadow.add(1) == 3);
        assert!(
            *TLS.shadow.add(2) == PARENT.addr() as u64 && *TLS.shadow.add(4) == frame.addr() as u64
        );
        if let Some(value) = MESSAGE {
            *out = value;
            *out.add(1) = 1;
            return 0;
        }
        1
    }
}

unsafe fn slots(parent: &mut Frame, child: &mut Frame) {
    unsafe {
        PARENT = parent;
        CHILD = child;
        assert!(TLS.shadow.is_null() && TLS.suspended.is_null());
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn check() -> i32 {
    let pair = [0, 11_u64];
    let p = unsafe { pair.as_ptr().add(1) };
    let mut pool = [[0; 4]; 2];
    let mut executor = Executor::<1>::new(&mut pool, 1, resume as *const () as u64).unwrap();
    executor.bind_channel(deliver as *const () as u64).unwrap();
    unsafe {
        assert!(*glenda_receive_bitmap == 0x09);
        PARAM = p;
        INPUT = &raw mut CHANNEL;
        register();
    }
    for immediate in [true, false] {
        let task = executor.spawn().unwrap();
        assert!(executor.enter(task).unwrap().is_none());
        let start = executor
            .receive(task, p.addr() as u64, |parent, child| unsafe {
                slots(parent, child);
                MESSAGE = immediate.then_some(31);
                let value = receive(p);
                assert!(TLS.shadow.is_null());
                if TLS.suspended.is_null() {
                    Some(value.assume_init())
                } else {
                    assert!(TLS.suspended == PARENT);
                    None
                }
            })
            .unwrap();
        if immediate {
            assert!(start == Delivery::Complete(42) && unsafe { ALLOCS == 0 });
        } else {
            let Delivery::Waiting(mut wait) = start else {
                panic!()
            };
            unsafe { TLS.suspended = ptr::null_mut() };
            assert!(!executor.drain());
            for message in [None, Some(31)] {
                collect_at(executor.roots(&mut [0]).unwrap());
                assert!(executor.signal(wait, message.unwrap_or(0)).unwrap());
                assert!(executor.signal(wait, 99).is_err());
                let outcome = executor
                    .resume_receive(task, |parent, child, value| unsafe {
                        slots(parent, child);
                        MESSAGE = message.map(|_| value);
                        let mut output = 0;
                        let status = resume(tls(), PARENT, &mut output);
                        assert!(TLS.suspended.is_null() && TLS.shadow.is_null());
                        match status {
                            1 if FREES == 0 => None,
                            0 if FREES == 1 => Some(output),
                            _ => panic!(),
                        }
                    })
                    .unwrap();
                assert!(executor.signal(wait, 99).is_err());
                match (outcome, message) {
                    (Delivery::Waiting(next), None) => wait = next,
                    (Delivery::Complete(42), Some(31)) => (),
                    _ => panic!(),
                }
            }
        }
        executor.exit(task).unwrap();
    }
    assert!(executor.drain() && unsafe { ALLOCS == 1 && FREES == 1 });
    0
}
