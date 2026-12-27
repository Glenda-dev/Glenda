//! A single Group 1 SPI on an initialized, non-secure GICv3. The host
//! configures the CPU interface with combined EOI and deactivation.
use arm_gic::{
    IntId, InterruptGroup, Trigger,
    gicv3::{GicCpuInterface, GicDistributor, Group},
};
use core::arch::asm;
type Result<T> = core::result::Result<T, &'static str>;
pub struct Route<'a> {
    distributor: GicDistributor<'a>,
    id: IntId,
}

impl<'a> Route<'a> {
    /// The distributor's boot default is disabled, level-triggered Group 1NS.
    /// The caller has exclusive ownership of this SPI until retirement.
    pub fn bind(mut distributor: GicDistributor<'a>, intid: u32, mpidr: u64) -> Result<Self> {
        let spi = intid
            .checked_sub(32)
            .filter(|&n| n < distributor.typer().num_spis())
            .ok_or("invalid GIC SPI")?;
        let id = IntId::spi(spi);
        distributor
            .enable_interrupt(id, false)
            .map_err(|_| "mask SPI")?;
        distributor.wait_for_pending_write();
        distributor
            .set_group(id, Group::Group1NS)
            .map_err(|_| "SPI group")?;
        distributor
            .set_routing(id, Some(mpidr))
            .map_err(|_| "SPI affinity")?;
        distributor
            .set_trigger(id, Trigger::Edge)
            .map_err(|_| "SPI trigger")?;
        distributor
            .set_interrupt_priority(id, 0x80)
            .map_err(|_| "SPI priority")?;
        distributor
            .enable_interrupt(id, true)
            .map_err(|_| "enable SPI")?;
        distributor.wait_for_pending_write();
        Ok(Self { distributor, id })
    }
    /// The CPU interface is distinct from the distributor. The IRQ
    /// callback never needs a mutable borrow of the distributor mapping.
    pub fn endpoint(&self) -> Endpoint {
        Endpoint(self.id)
    }
}

#[derive(Clone, Copy)]
pub struct Endpoint(IntId);
impl Endpoint {
    /// Observe the highest pending INTID before reading IAR. This route
    /// cannot consume a timer PPI or a different device's interrupt.
    pub fn service(self, ack: impl FnOnce() -> Result<bool>) -> Result<bool> {
        let group = InterruptGroup::Group1;
        if GicCpuInterface::get_pending_interrupt(group) != Some(self.0) {
            return Ok(false);
        }
        let Some(id) = GicCpuInterface::get_and_acknowledge_interrupt(group) else {
            return Ok(false);
        };
        let result = if id == self.0 {
            ack()
        } else {
            Err("unexpected GIC interrupt")
        };
        // SAFETY: Complete the device write before EOI deactivates the SPI.
        unsafe { asm!("dsb sy", options(nostack)) }
        GicCpuInterface::end_interrupt(id, group);
        result
    }
}
impl Drop for Route<'_> {
    fn drop(&mut self) {
        let _ = self.distributor.enable_interrupt(self.id, false);
        self.distributor.wait_for_pending_write();
        let _ = self.distributor.set_trigger(self.id, Trigger::Level);
        self.distributor.wait_for_pending_write();
    }
}
