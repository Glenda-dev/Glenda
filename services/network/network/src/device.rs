//! Separate queues for wire ingress, local delivery and driver backpressure.
//! Both local and remote frames pass through smoltcp's protocol machinery.

use smoltcp::{
    phy::{self, Device, DeviceCapabilities},
    time::Instant,
};

const SIZE: usize = 64;
const BYTES: usize = 1536;

#[derive(Clone, Copy)]
pub struct Frame {
    bytes: [u8; BYTES],
    len: usize,
}

impl Frame {
    const EMPTY: Self = Self {
        bytes: [0; BYTES],
        len: 0,
    };
    fn data(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn addresses(&self) -> Option<(u32, u32)> {
        let b = self.data();
        let (s, d) = match b.get(12..14)? {
            [8, 0] if self.len >= 34 => (26, 30),
            [8, 6] if self.len >= 42 => (28, 38),
            _ => return None,
        };
        Some((
            u32::from_be_bytes(b[s..s + 4].try_into().ok()?),
            u32::from_be_bytes(b[d..d + 4].try_into().ok()?),
        ))
    }
}

struct Queue {
    frames: [Frame; SIZE],
    head: usize,
    n: usize,
}
impl Queue {
    const EMPTY: Self = Self {
        frames: [Frame::EMPTY; SIZE],
        head: 0,
        n: 0,
    };
    fn push(&mut self, frame: Frame) -> bool {
        if self.n == SIZE {
            return false;
        }
        self.frames[(self.head + self.n) % SIZE] = frame;
        self.n += 1;
        true
    }
    fn front(&self) -> Option<&Frame> {
        (self.n != 0).then(|| &self.frames[self.head])
    }
    fn pop(&mut self) -> Option<Frame> {
        let f = *self.front()?;
        self.n -= 1;
        self.head = (self.head + 1) % SIZE;
        Some(f)
    }
}

pub struct DeviceQueue {
    rx: Queue,
    tx: Queue,
    pub budget: usize,
    pub ip: u32,
    pub rx_count: u64,
    pub tx_count: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub local_bytes: u64,
    pub tx_dropped: u64,
    pub local_dropped: u64,
    pub dropped: u64,
    pub local: u64,
    pub neighbor: u32,
    pub neighbor_mac: u64,
    pub requests: u64,
}

impl DeviceQueue {
    pub const EMPTY: Self = Self {
        rx: Queue::EMPTY,
        tx: Queue::EMPTY,
        budget: 0,
        ip: 0,
        rx_count: 0,
        tx_count: 0,
        rx_bytes: 0,
        tx_bytes: 0,
        local_bytes: 0,
        tx_dropped: 0,
        local_dropped: 0,
        dropped: 0,
        local: 0,
        neighbor: 0,
        neighbor_mac: 0,
        requests: 0,
    };
    pub fn ingest(&mut self, data: &[u8]) {
        self.rx_count += 1;
        self.rx_bytes += data.len() as u64;
        if !(14..=BYTES).contains(&data.len()) {
            self.dropped += 1;
            return;
        }
        let mut frame = Frame::EMPTY;
        frame.len = data.len();
        frame.bytes[..frame.len].copy_from_slice(data);
        if let Some((src, dst)) = frame.addresses() {
            // A frame arriving from the physical link cannot be local traffic.
            if src >> 24 == 127 || dst >> 24 == 127 || src == self.ip {
                self.dropped += 1;
                return;
            }
            if dst == self.ip
                && data[12..14] == [8, 6]
                && data[14..22] == [0, 1, 8, 0, 6, 4, 0, 2]
                && data[6..12] == data[22..28]
                && data[22] & 1 == 0
            {
                self.neighbor = src;
                let mut mac = [0; 8];
                mac[..6].copy_from_slice(&data[22..28]);
                self.neighbor_mac = u64::from_le_bytes(mac);
            }
        }
        if !self.rx.push(frame) {
            self.dropped += 1;
        }
    }
    pub fn output(&self, loan: &mut [u8]) -> usize {
        let Some(frame) = self.tx.front() else {
            return 0;
        };
        loan[..frame.len].copy_from_slice(frame.data());
        frame.len
    }
    pub fn ack(&mut self) {
        if let Some(frame) = self.tx.pop() {
            self.tx_bytes += frame.len as u64;
            self.tx_count += 1;
        }
    }
    pub fn pending(&self) -> bool {
        self.rx.n != 0
    }
}

impl Device for DeviceQueue {
    type RxToken<'a> = Frame;
    type TxToken<'a> = Transmit<'a>;
    fn receive(&mut self, _: Instant) -> Option<(Frame, Transmit<'_>)> {
        if self.budget == 0 || self.tx.n == SIZE {
            return None;
        }
        let frame = self.rx.pop()?;
        self.budget -= 1;
        Some((frame, Transmit(self)))
    }
    fn transmit(&mut self, _: Instant) -> Option<Transmit<'_>> {
        (self.tx.n < SIZE).then_some(Transmit(self))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.max_transmission_unit = 1514;
        caps
    }
}

impl phy::RxToken for Frame {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(self.data())
    }
}

pub struct Transmit<'a>(&'a mut DeviceQueue);
impl phy::TxToken for Transmit<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = Frame::EMPTY;
        frame.len = len;
        let result = f(&mut frame.bytes[..len]);
        let dev = self.0;
        if let Some((src, dst)) = frame.addresses() {
            if dst == dev.ip || dst == 0x7f000001 {
                if dev.rx.push(frame) {
                    dev.local += 1;
                    dev.local_bytes += len as u64;
                } else {
                    dev.local_dropped += 1;
                }
                return result;
            }
            if src >> 24 == 127 || dst >> 24 == 127 {
                dev.tx_dropped += 1;
                return result;
            }
            if frame.bytes[12..14] == [8, 6] && frame.bytes[20..22] == [0, 1] {
                dev.requests += 1;
            }
        }
        if !dev.tx.push(frame) {
            dev.tx_dropped += 1;
        }
        result
    }
}
