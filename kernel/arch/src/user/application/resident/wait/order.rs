// One Native slot has at most one registration. Keep only slot numbers
// here, under the same lock as the authoritative task/address/deadline.
#[derive(Clone, Copy)]
pub(super) struct Order {
    slots: [u8; 64],
    len: usize,
}
impl Order {
    pub(super) const fn new() -> Self {
        Self {
            slots: [0; 64],
            len: 0,
        }
    }
    pub(super) fn entries(&self) -> &[u8] {
        &self.slots[..self.len]
    }
    pub(super) fn remove(&mut self, slot: usize) {
        if let Some(i) = self.entries().iter().position(|&s| usize::from(s) == slot) {
            self.slots.copy_within(i + 1..self.len, i);
            self.len -= 1;
        }
    }
    pub(super) fn append(&mut self, slot: usize) {
        assert!((1..=64).contains(&slot));
        self.remove(slot);
        self.slots[self.len] = slot as u8;
        self.len += 1;
    }
}
