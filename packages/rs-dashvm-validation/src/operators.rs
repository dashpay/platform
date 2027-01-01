//! The admitted instructions and what each costs. An instruction this match does not name is
//! refused, so an engine upgrade cannot admit one.

use platform_version::version::fee::smart_contract::FeeSmartContractUnits;
use wasmparser::Operator;

/// What an instruction costs, in computation units.
#[derive(Clone, Copy)]
pub(crate) struct Cost {
    /// Every time it runs. The part of `memory.grow`, `memory.copy` and `memory.fill` that depends
    /// on their operand is charged as they run.
    pub(crate) running: u32,
    /// Every time its module is loaded, which grows with the machine code it becomes.
    pub(crate) loading: u32,
}

/// The cost of an instruction, or `None` if it is not admitted.
pub(crate) fn cost(operator: &Operator, weights: &FeeSmartContractUnits) -> Option<Cost> {
    use Operator::*;
    let (small, medium, large) = (
        weights.loaded_operator,
        weights.loaded_medium_operator,
        weights.loaded_large_operator,
    );
    let (running, loading) = match operator {
        Nop
        | Block { .. }
        | Drop
        | Select
        | LocalGet { .. }
        | LocalSet { .. }
        | LocalTee { .. }
        | GlobalGet { .. }
        | GlobalSet { .. }
        | I32Const { .. }
        | F32Const { .. }
        | MemorySize { .. }
        | I32Eqz
        | I32Eq
        | I32Ne
        | I32LtS
        | I32LtU
        | I32GtS
        | I32GtU
        | I32LeS
        | I32LeU
        | I32GeS
        | I32GeU
        | I64Eqz
        | I64Eq
        | I64Ne
        | I64LtS
        | I64LtU
        | I64GtS
        | I64GtU
        | I64LeS
        | I64LeU
        | I64GeS
        | I64GeU
        | F32Eq
        | F32Ne
        | F32Lt
        | F32Gt
        | F32Le
        | F32Ge
        | F64Eq
        | F64Ne
        | F64Lt
        | F64Gt
        | F64Le
        | F64Ge
        | I32Add
        | I32Sub
        | I32And
        | I32Or
        | I32Xor
        | I32Shl
        | I32ShrS
        | I32ShrU
        | I32Rotl
        | I32Rotr
        | I64Add
        | I64Sub
        | I64And
        | I64Or
        | I64Xor
        | I64Shl
        | I64ShrS
        | I64ShrU
        | I64Rotl
        | I64Rotr
        | I32WrapI64
        | I64ExtendI32S
        | I64ExtendI32U
        | I32Extend8S
        | I32Extend16S
        | I64Extend8S
        | I64Extend16S
        | I64Extend32S
        | I32ReinterpretF32
        | I64ReinterpretF64
        | F32ReinterpretI32
        | F64ReinterpretI64 => (weights.simple, small),
        // The instructions that meter what follows add to these.
        Unreachable
        | Loop { .. }
        | If { .. }
        | Else
        | Br { .. }
        | BrIf { .. }
        | Return
        | I64Const { .. }
        | F64Const { .. }
        | I32Clz
        | I32Ctz
        | I64Clz
        | I64Ctz
        | F32Abs
        | F32Neg
        | F32Copysign
        | F64Abs
        | F64Neg
        | F64Copysign => (weights.simple, medium),
        I32Popcnt | I64Popcnt => (weights.simple, large),
        // It marks a place and does nothing.
        End => (0, medium),
        // A branch table is priced, and counted against the limits, by its targets.
        BrTable { targets } => {
            let ways = targets.len().checked_add(1)?;
            (
                weights.simple.checked_mul(ways.min(16))?,
                medium.checked_mul(ways)?,
            )
        }
        I32Mul | I64Mul => (weights.multiply, small),
        F32Add | F32Sub | F64Add | F64Sub => (weights.multiply, medium),
        F32Ceil | F32Floor | F32Trunc | F32Nearest | F64Ceil | F64Floor | F64Trunc | F64Nearest
        | F32Min | F32Max | F64Min | F64Max => (weights.multiply, large),
        I32Load { .. }
        | I64Load { .. }
        | F32Load { .. }
        | F64Load { .. }
        | I32Load8S { .. }
        | I32Load8U { .. }
        | I32Load16S { .. }
        | I32Load16U { .. }
        | I64Load8S { .. }
        | I64Load8U { .. }
        | I64Load16S { .. }
        | I64Load16U { .. }
        | I64Load32S { .. }
        | I64Load32U { .. }
        | I32Store { .. }
        | I64Store { .. }
        | F32Store { .. }
        | F64Store { .. }
        | I32Store8 { .. }
        | I32Store16 { .. }
        | I64Store8 { .. }
        | I64Store16 { .. }
        | I64Store32 { .. } => (weights.memory, medium),
        MemoryCopy { .. } => (weights.memory, large),
        MemoryFill { .. } => (weights.fill, large),
        I32DivS | I32DivU | I32RemS | I32RemU | I64DivS | I64DivU | I64RemS | I64RemU
        | F32ConvertI32S | F32ConvertI32U | F32ConvertI64S | F64ConvertI32S | F64ConvertI32U
        | F64ConvertI64S => (weights.divide, medium),
        I32TruncF32S | I32TruncF32U | I32TruncF64S | I32TruncF64U | I64TruncF32S | I64TruncF32U
        | I64TruncF64S | I64TruncF64U | I32TruncSatF32S | I32TruncSatF32U | I32TruncSatF64S
        | I32TruncSatF64U | I64TruncSatF32S | I64TruncSatF32U | I64TruncSatF64S
        | I64TruncSatF64U | F32ConvertI64U | F64ConvertI64U => (weights.divide, large),
        F32Mul | F64Mul | F32Div | F64Div => (weights.slow, medium),
        F32Sqrt | F64Sqrt | F32DemoteF64 | F64PromoteF32 => (weights.slow, large),
        MemoryGrow { .. } => (weights.grow, large),
        Call { .. } => (weights.call, medium),
        CallIndirect { .. } => (weights.call_indirect, large),
        _ => return None,
    };
    Some(Cost { running, loading })
}

/// Whether the instructions after this one may run without it having run, or run a different
/// number of times. A charge covers the instructions up to the next such point.
pub(crate) fn ends_segment(operator: &Operator) -> bool {
    matches!(
        operator,
        Operator::Loop { .. }
            | Operator::If { .. }
            | Operator::Else
            | Operator::End
            | Operator::Br { .. }
            | Operator::BrIf { .. }
            | Operator::BrTable { .. }
            | Operator::Return
            | Operator::Unreachable
    )
}

/// Whether the engine replaces another NaN than the canonical one that this instruction computes.
pub(crate) fn computes_float(operator: &Operator) -> bool {
    use Operator::*;
    matches!(
        operator,
        F32Add
            | F32Sub
            | F32Mul
            | F32Div
            | F32Min
            | F32Max
            | F32Sqrt
            | F32Ceil
            | F32Floor
            | F32Trunc
            | F32Nearest
            | F32DemoteF64
            | F64Add
            | F64Sub
            | F64Mul
            | F64Div
            | F64Min
            | F64Max
            | F64Sqrt
            | F64Ceil
            | F64Floor
            | F64Trunc
            | F64Nearest
            | F64PromoteF32
    )
}

/// How many instructions this one counts as against the limits.
pub(crate) fn size(operator: &Operator) -> u32 {
    match operator {
        Operator::BrTable { targets } => targets.len().saturating_add(1),
        _ => 1,
    }
}

/// How many places this instruction adds where control flow splits or meets, those of the
/// instructions that meter it included.
pub(crate) fn control_points(operator: &Operator) -> u32 {
    match operator {
        Operator::BrTable { targets } => targets.len().saturating_add(1),
        Operator::MemoryGrow { .. } => 3,
        Operator::MemoryCopy { .. } | Operator::MemoryFill { .. } => 2,
        Operator::Block { .. }
        | Operator::Loop { .. }
        | Operator::If { .. }
        | Operator::Else
        | Operator::Br { .. }
        | Operator::BrIf { .. }
        | Operator::Return
        | Operator::Unreachable
        | Operator::CallIndirect { .. } => 1,
        _ => 0,
    }
}
