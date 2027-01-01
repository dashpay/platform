//! What an access of the memory costs that no cache of the processor holds.
//!
//! The instrumented module has a second memory, which the module cannot name. It is a table of the
//! [`near_lines`](FeeSmartContractUnits::near_lines) lines used last: line `n` has the place
//! `n % near_lines`, which holds `n + 1`, or 0 before its first use. An access whose line is not
//! in its place puts it there and pays [`far_memory`](FeeSmartContractUnits::far_memory).
//!
//! An access that crosses into the next line pays for the one it starts in, as both come at the same
//! time. A copy pays for the lines both sides start in, and a fill for its one; the lines after them
//! come as fast as their bytes are paid for, and do not enter the table.
//!
//! The units are taken before the access. No check follows them: a counter that fell below zero ends the
//! call where the next segment starts, where the module calls a function or the host, or where it returns.
//! Until then a function runs once through a part of itself at most, so through no more operators than a
//! function may have: `max_operators_per_function` of the limits, which is 16,384.

use platform_version::version::fee::smart_contract::FeeSmartContractUnits;
use wasm_encoder::{BlockType, InstructionSink, MemArg, ValType};
use wasmparser::Operator;

const PAGE_BYTES: u32 = 65_536;
const PLACE_BYTES: u32 = 4;
/// The memory of the table, after the only one a module may have.
const TABLE: u32 = 1;

/// Bytes of the table, which start its memory. Whoever runs a module empties them.
pub fn line_table_bytes(weights: &FeeSmartContractUnits) -> u32 {
    weights.near_lines.saturating_mul(PLACE_BYTES)
}

/// Where an instruction accesses the memory.
#[derive(Clone, Copy)]
pub(crate) enum Access {
    Load { offset: u64 },
    Store { offset: u64, value: ValType },
    Fill,
    Copy,
}

impl Access {
    pub(crate) fn of(operator: &Operator) -> Option<Self> {
        use Operator::*;
        let store = |offset, value| Some(Access::Store { offset, value });
        match operator {
            I32Load { memarg }
            | I64Load { memarg }
            | F32Load { memarg }
            | F64Load { memarg }
            | I32Load8S { memarg }
            | I32Load8U { memarg }
            | I32Load16S { memarg }
            | I32Load16U { memarg }
            | I64Load8S { memarg }
            | I64Load8U { memarg }
            | I64Load16S { memarg }
            | I64Load16U { memarg }
            | I64Load32S { memarg }
            | I64Load32U { memarg } => Some(Access::Load {
                offset: memarg.offset,
            }),
            I32Store { memarg } | I32Store8 { memarg } | I32Store16 { memarg } => {
                store(memarg.offset, ValType::I32)
            }
            I64Store { memarg }
            | I64Store8 { memarg }
            | I64Store16 { memarg }
            | I64Store32 { memarg } => store(memarg.offset, ValType::I64),
            F32Store { memarg } => store(memarg.offset, ValType::F32),
            F64Store { memarg } => store(memarg.offset, ValType::F64),
            MemoryFill { .. } => Some(Access::Fill),
            MemoryCopy { .. } => Some(Access::Copy),
            _ => None,
        }
    }

    /// How many lines are looked up.
    pub(crate) fn lookups(self) -> u32 {
        match self {
            Access::Copy => 2,
            _ => 1,
        }
    }
}

/// The locals a function needs to look lines up. Each is written before it is read, so none carries
/// a value to where control flow meets.
#[derive(Clone, Copy, Default)]
pub(crate) struct LineLocals {
    first: u32,
    lookups: u32,
    /// The types of the values that are put aside while the address below them is looked up.
    stored: [bool; STORED.len()],
}

const STORED: [ValType; 4] = [ValType::I32, ValType::I64, ValType::F32, ValType::F64];
/// The address, its line and the place of the line. An operand of a fill or a copy takes the
/// place of the address.
const ADDRESS: u32 = 0;
const LINE: u32 = 1;
const PLACE: u32 = 2;
const OPERAND: u32 = 3;
const FIXED: u32 = 4;

impl LineLocals {
    pub(crate) fn note(&mut self, access: Access) {
        self.lookups = self.lookups.saturating_add(access.lookups());
        if let Access::Store { value, .. } = access {
            for (ty, stored) in STORED.iter().zip(&mut self.stored) {
                *stored |= *ty == value;
            }
        }
    }

    /// How many lines the function looks up.
    pub(crate) fn lookups(&self) -> u32 {
        self.lookups
    }

    /// Their types, once the index of the first of them is known.
    pub(crate) fn declare(&mut self, first: u32) -> Vec<(u32, ValType)> {
        self.first = first;
        if self.lookups == 0 {
            return vec![];
        }
        let stored = STORED.iter().zip(self.stored);
        let stored = stored.filter_map(|(ty, stored)| stored.then_some((1, *ty)));
        std::iter::once((FIXED, ValType::I32))
            .chain(stored)
            .collect()
    }

    fn value(&self, value: ValType) -> u32 {
        let before = STORED.iter().zip(self.stored);
        let before = before.take_while(|(ty, _)| **ty != value);
        self.first + FIXED + before.map(|(_, stored)| u32::from(stored)).sum::<u32>()
    }
}

/// The table of the lines used last.
#[derive(Clone, Copy)]
pub(crate) struct Lines {
    places: u32,
    line_bytes: u32,
    far_units: u32,
    /// The global that counts the units left.
    units: u32,
}

impl Lines {
    /// `None` if all accesses cost the same.
    pub(crate) fn new(weights: &FeeSmartContractUnits, units: u32) -> Option<Self> {
        (weights.near_lines > 0).then_some(Self {
            places: weights.near_lines,
            line_bytes: weights.line_bytes.max(1),
            far_units: weights.far_memory,
            units,
        })
    }

    /// Pages of 64 KiB the table takes.
    pub(crate) fn pages(&self) -> u32 {
        self.places.saturating_mul(PLACE_BYTES).div_ceil(PAGE_BYTES)
    }

    /// Charges for the lines an instruction accesses, whose operands are on the stack and stay there.
    pub(crate) fn charge(&self, output: &mut InstructionSink, locals: &LineLocals, access: Access) {
        let [address, operand] = [ADDRESS, OPERAND].map(|local| locals.first + local);
        match access {
            Access::Load { offset } => {
                output.local_set(address);
                self.look_up(output, locals, address, offset);
                output.local_get(address);
            }
            Access::Store { offset, value } => {
                let value = locals.value(value);
                output.local_set(value).local_set(address);
                self.look_up(output, locals, address, offset);
                output.local_get(address).local_get(value);
            }
            Access::Fill | Access::Copy => {
                // The length, then the byte or where the source starts, then where the target does.
                let target = locals.first + LINE;
                output.local_set(address).local_set(operand);
                output.local_tee(target);
                output.local_get(operand).local_get(address);
                // They stay on the stack below what looking up needs.
                self.look_up(output, locals, target, 0);
                if matches!(access, Access::Copy) {
                    self.look_up(output, locals, operand, 0);
                }
            }
        }
    }

    fn look_up(
        &self,
        output: &mut InstructionSink,
        locals: &LineLocals,
        address: u32,
        offset: u64,
    ) {
        let [line, place] = [LINE, PLACE].map(|local| locals.first + local);
        let table = MemArg {
            offset: 0,
            align: PLACE_BYTES.trailing_zeros(),
            memory_index: TABLE,
        };
        // Counted from 1. An address so large that this wraps is outside the memory.
        let from = (offset as u32).wrapping_add(self.line_bytes);
        output
            .local_get(address)
            .i32_const(from as i32)
            .i32_add()
            .i32_const(self.line_bytes.trailing_zeros() as i32)
            .i32_shr_u()
            .local_set(line);
        output
            .local_get(line)
            .i32_const(self.places.wrapping_sub(1) as i32)
            .i32_and()
            .i32_const(PLACE_BYTES.trailing_zeros() as i32)
            .i32_shl()
            .local_tee(place)
            .i32_load(table)
            .local_get(line)
            .i32_ne()
            .if_(BlockType::Empty)
            .local_get(place)
            .local_get(line)
            .i32_store(table)
            .global_get(self.units)
            .i64_const(self.far_units.into())
            .i64_sub()
            .global_set(self.units)
            .end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_version::version::PlatformVersion;

    /// Finding the line of an address and its place shifts and masks.
    #[test]
    fn should_have_powers_of_two_for_the_lines() {
        let weights = &PlatformVersion::latest().fee_version.smart_contract.units;
        assert!(weights.near_lines.is_power_of_two());
        assert!(weights.line_bytes.is_power_of_two());
        let lines = Lines::new(weights, 0).expect("the latest version looks lines up");
        assert_eq!(lines.pages(), 1);
    }
}
