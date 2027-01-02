use crate::error::Failure;

/// What a call may still use. Everything that runs for one transaction shares one budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Computation units.
    pub units: u64,
    /// Bytes of logical stack.
    pub stack: u32,
    /// Activation frames.
    pub frames: u32,
    /// Pages of 64 KiB of memory.
    pub pages: u32,
    /// Modules that may be loaded beside those that are.
    pub instances: u32,
}

impl Budget {
    /// Uses computation units. If they are not all there, the rest is spent too.
    pub fn charge(&mut self, units: u64) -> Result<(), Failure> {
        match self.units.checked_sub(units) {
            Some(left) => {
                self.units = left;
                Ok(())
            }
            None => {
                self.units = 0;
                Err(Failure::OutOfUnits)
            }
        }
    }
}
