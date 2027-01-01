//! Admission of one module, and the instructions that meter it.
//!
//! Each function gets the shape
//!
//! ```text
//! charge a frame                        ;; stack and frames
//! block (result ..)
//!   charge a segment                    ;; computation units
//!   ..instructions..
//!   charge a segment
//!   ..instructions..                    ;; `return` branches to the end of this block
//! end
//! give the frame back
//! ```
//!
//! A segment is a run of instructions that all run if the first does. Its whole cost is charged
//! before it starts. What an access of the memory costs beside it depends on where it goes, and is
//! charged right before it: see [`lines`](crate::lines). A counter that falls below zero stops the
//! call, and the host reads which one did.

use crate::error::ModuleError;
use crate::lines::{Access, LineLocals, Lines};
use crate::merges::{Meeting, Merges};
use crate::operators::{
    computes_float, control_points as control_points_of, cost, ends_segment, size,
};
use crate::profile::Profile;
use dashvm_abi::imports;
use platform_version::version::fee::smart_contract::FeeSmartContractUnits;
use platform_version::version::system_limits::smart_contracts::{
    SmartContractCompileUnits, SmartContractModuleLimits,
};
use std::collections::BTreeSet;
use std::ops::Range;
use wasm_encoder::reencode::{Reencode, RoundtripReencoder};
use wasm_encoder::{
    BlockType, CodeSection, ConstExpr, ExportKind, ExportSection, Function, GlobalSection,
    GlobalType, InstructionSink, MemorySection, MemoryType, RawSection, SectionId, ValType,
};
use wasmparser::{
    CompositeInnerType, DataKind, ElementItems, ElementKind, ExternalKind, FuncToValidate,
    FuncType, FuncValidatorAllocations, FunctionBody, Operator, Parser, Payload, TypeRef,
    ValidPayload, Validator, ValidatorResources, WasmFeatures,
};

/// The WebAssembly features a module may use: those the Rust compiler emits for
/// `wasm32-unknown-unknown`. A module has no reference types, SIMD, threads, tail calls,
/// exceptions, garbage collection, second memory or 64-bit memory.
const FEATURES: WasmFeatures = WasmFeatures::MUTABLE_GLOBAL
    .union(WasmFeatures::SATURATING_FLOAT_TO_INT)
    .union(WasmFeatures::SIGN_EXTENSION)
    .union(WasmFeatures::BULK_MEMORY_OPT)
    .union(WasmFeatures::CALL_INDIRECT_OVERLONG)
    .union(WasmFeatures::FLOATS);

const PAGE_BYTES: u64 = 65_536;

/// A module that was admitted and instrumented.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedModule {
    /// The instrumented module, which is what the engine compiles.
    pub wasm: Vec<u8>,
    /// How many instructions the original has.
    pub operators: u32,
    /// What compiling it may take, in the units of
    /// [`max_compile_units`](platform_version::version::system_limits::smart_contracts::SmartContractVersionLimits::max_compile_units).
    pub compile_units: u64,
    /// What loading its machine code costs a call, in computation units.
    pub load_units: u64,
    /// What creating an instance costs, in computation units.
    pub instance_units: u64,
    /// The exported functions the host can call: those that take the length of their encoded
    /// arguments and return nothing.
    pub entries: BTreeSet<String>,
}

/// Checks that a module may be deployed, and instruments it.
pub fn prepare_module(wasm: &[u8], profile: &Profile) -> Result<PreparedModule, ModuleError> {
    let mut preparation = Preparation::new(wasm, profile);
    let mut validator = Validator::new_with_features(FEATURES);
    for payload in Parser::new(0).parse_all(wasm) {
        let payload = payload?;
        if let ValidPayload::Func(function, body) = validator.payload(&payload)? {
            preparation.function_body(function, &body)?;
        } else {
            preparation.section(&payload)?;
        }
    }
    preparation.finish()
}

/// The indexes of the counters among the globals of the instrumented module.
#[derive(Clone, Copy)]
struct Counters {
    units: u32,
    stack: u32,
    frames: u32,
}

struct Preparation<'a> {
    wasm: &'a [u8],
    limits: &'a SmartContractModuleLimits,
    weights: &'a FeeSmartContractUnits,
    compiling: &'a SmartContractCompileUnits,
    types: Vec<FuncType>,
    imports: u64,
    functions: Vec<u32>,
    globals: GlobalSection,
    exports: ExportSection,
    code: CodeSection,
    raw: Vec<(SectionId, Range<usize>)>,
    memory: Option<MemoryType>,
    memory_exported: bool,
    entries: BTreeSet<String>,
    table_entries: u64,
    segments: u64,
    data_bytes: u64,
    operators: u32,
    compile_units: u64,
    code_bytes: u64,
    /// What the machine code of the functions adds to the cost of loading.
    machine_code_units: u64,
    /// The functions something outside the code can name.
    callable: BTreeSet<u32>,
    allocations: FuncValidatorAllocations,
}

impl<'a> Preparation<'a> {
    fn new(wasm: &'a [u8], profile: &'a Profile) -> Self {
        Self {
            wasm,
            limits: &profile.module,
            weights: &profile.weights,
            compiling: &profile.bundle.compile_units,
            types: Vec::new(),
            imports: 0,
            functions: Vec::new(),
            globals: GlobalSection::new(),
            exports: ExportSection::new(),
            code: CodeSection::new(),
            raw: Vec::new(),
            memory: None,
            memory_exported: false,
            entries: BTreeSet::new(),
            table_entries: 0,
            segments: 0,
            data_bytes: 0,
            operators: 0,
            compile_units: 0,
            code_bytes: 0,
            machine_code_units: 0,
            callable: BTreeSet::new(),
            allocations: FuncValidatorAllocations::default(),
        }
    }

    fn section(&mut self, payload: &Payload<'a>) -> Result<(), ModuleError> {
        match payload {
            Payload::Version { .. } | Payload::End(_) => {}
            Payload::CodeSectionStart { size, .. } => self.code_bytes = u64::from(*size),
            Payload::TypeSection(section) => {
                at_most("types", section.count(), self.limits.max_types)?;
                self.compile_units += u64::from(section.count()) * self.compiling.per_type;
                for group in section.clone() {
                    for ty in group?.into_types() {
                        let CompositeInnerType::Func(ty) = ty.composite_type.inner else {
                            return Err(ModuleError::Section("types other than functions"));
                        };
                        at_most(
                            "parameters",
                            length(ty.params()),
                            self.limits.max_parameters,
                        )?;
                        self.types.push(ty);
                    }
                }
                self.raw.push((SectionId::Type, section.range()));
            }
            Payload::ImportSection(section) => {
                for import in section.clone().into_imports() {
                    let import = import?;
                    let provided = match import.ty {
                        TypeRef::Func(ty) if import.module == imports::MODULE => self
                            .types
                            .get(ty as usize)
                            .is_some_and(|ty| is_host_function(import.name, ty)),
                        _ => false,
                    };
                    if !provided {
                        return Err(ModuleError::Import {
                            module: import.module.to_string(),
                            name: import.name.to_string(),
                        });
                    }
                    if let TypeRef::Func(ty) = import.ty {
                        self.functions.push(ty);
                    }
                }
                self.imports = length(&self.functions);
                at_most("imports", self.imports, self.limits.max_imports)?;
                self.raw.push((SectionId::Import, section.range()));
            }
            Payload::FunctionSection(section) => {
                at_most("functions", section.count(), self.limits.max_functions)?;
                for ty in section.clone() {
                    self.functions.push(ty?);
                }
                self.raw.push((SectionId::Function, section.range()));
            }
            Payload::TableSection(section) => {
                for table in section.clone() {
                    self.table_entries = table?.ty.initial;
                }
                at_most(
                    "table entries",
                    self.table_entries,
                    self.limits.max_table_entries,
                )?;
                self.raw.push((SectionId::Table, section.range()));
            }
            Payload::MemorySection(section) => {
                for memory in section.clone() {
                    let memory = memory?;
                    at_most("memory pages", memory.initial, self.limits.max_memory_pages)?;
                    let limit = u64::from(self.limits.max_memory_pages);
                    self.memory = Some(MemoryType {
                        minimum: memory.initial,
                        maximum: Some(memory.maximum.map_or(limit, |own| own.min(limit))),
                        memory64: false,
                        shared: false,
                        page_size_log2: None,
                    });
                }
            }
            Payload::GlobalSection(section) => {
                at_most("globals", section.count(), self.limits.max_globals)?;
                RoundtripReencoder
                    .parse_global_section(&mut self.globals, section.clone())
                    .map_err(|error| ModuleError::Instrument(error.to_string()))?;
            }
            Payload::ExportSection(section) => {
                at_most("exports", section.count(), self.limits.max_exports)?;
                for export in section.clone() {
                    let export = export?;
                    if export.name.starts_with(imports::RESERVED_PREFIX) {
                        return Err(ModuleError::ReservedExport(export.name.to_string()));
                    }
                    let kind = match export.kind {
                        ExternalKind::Func => {
                            self.callable.insert(export.index);
                            if self.function_type(export.index).is_some_and(is_entry) {
                                self.entries.insert(export.name.to_string());
                            }
                            ExportKind::Func
                        }
                        ExternalKind::Memory => {
                            self.memory_exported |= export.name == imports::MEMORY;
                            ExportKind::Memory
                        }
                        ExternalKind::Global => ExportKind::Global,
                        ExternalKind::Table => ExportKind::Table,
                        _ => return Err(ModuleError::Section("exports of this kind")),
                    };
                    self.exports.export(export.name, kind, export.index);
                }
            }
            Payload::ElementSection(section) => {
                at_most(
                    "element segments",
                    section.count(),
                    self.limits.max_element_segments,
                )?;
                self.segments += u64::from(section.count());
                for element in section.clone() {
                    let element = element?;
                    let ElementKind::Active { offset_expr, .. } = element.kind else {
                        return Err(ModuleError::Section("passive element segments"));
                    };
                    let ElementItems::Functions(functions) = element.items else {
                        return Err(ModuleError::Section("element expressions"));
                    };
                    let end = constant(&offset_expr)? + u64::from(functions.count());
                    for function in functions {
                        self.callable.insert(function?);
                    }
                    if end > self.table_entries {
                        return Err(ModuleError::Section(
                            "element segments past the end of the table",
                        ));
                    }
                }
                self.raw.push((SectionId::Element, section.range()));
            }
            Payload::DataSection(section) => {
                at_most(
                    "data segments",
                    section.count(),
                    self.limits.max_data_segments,
                )?;
                self.segments += u64::from(section.count());
                let memory = self.memory.map_or(0, |memory| memory.minimum) * PAGE_BYTES;
                for data in section.clone() {
                    let data = data?;
                    let DataKind::Active { offset_expr, .. } = data.kind else {
                        return Err(ModuleError::Section("passive data segments"));
                    };
                    let bytes = data.data.len() as u64;
                    if constant(&offset_expr)? + bytes > memory {
                        return Err(ModuleError::Section(
                            "data segments past the end of the memory",
                        ));
                    }
                    self.data_bytes += bytes;
                }
                self.raw.push((SectionId::Data, section.range()));
            }
            Payload::StartSection { .. } => return Err(ModuleError::Section("a start function")),
            Payload::CustomSection(_) => return Err(ModuleError::Section("custom sections")),
            _ => return Err(ModuleError::Section("this kind of section")),
        }
        Ok(())
    }

    fn function_type(&self, function: u32) -> Option<&FuncType> {
        let ty = self.functions.get(function as usize)?;
        self.types.get(*ty as usize)
    }

    fn counters(&self) -> Counters {
        let units = self.globals.len();
        Counters {
            units,
            stack: units + 1,
            frames: units + 2,
        }
    }

    fn function_body(
        &mut self,
        function: FuncToValidate<ValidatorResources>,
        body: &FunctionBody<'a>,
    ) -> Result<(), ModuleError> {
        let result = self
            .function_type(function.index)
            .and_then(|ty| ty.results().first().copied());
        let allocations = std::mem::take(&mut self.allocations);
        let mut validator = function.into_validator(allocations);

        let parameters = validator.len_locals();
        let mut locals = Vec::new();
        let mut reader = body.get_locals_reader()?;
        for _ in 0..reader.get_count() {
            let offset = reader.original_position();
            let (count, ty) = reader.read()?;
            validator.define_locals(offset, count, ty)?;
            at_most("locals", validator.len_locals(), self.limits.max_locals)?;
            locals.push((count, value_type(ty)?));
        }
        let own_locals = validator.len_locals();

        // The first pass validates the function and measures its segments.
        let mut reader = body.get_operators_reader()?;
        let mut segments = Vec::new();
        let mut segment = u64::from(self.weights.local) * u64::from(own_locals - parameters);
        let mut operators = 0u32;
        let mut control_points = 0u32;
        let mut floats = 0u32;
        let mut operands = 0u32;
        let mut loading = 0u64;
        let mut line_locals = LineLocals::default();
        let lines = Lines::new(self.weights, self.counters().units);
        let mut merges = Merges::new(own_locals);
        while !reader.eof() {
            let (operator, offset) = reader.read_with_offset()?;
            let cost = cost(&operator, self.weights).ok_or(ModuleError::Operator(offset as u64))?;
            segment += u64::from(cost.running);
            loading += u64::from(cost.loading) + self.argument_units(&operator);
            if let Some(access) = lines.and(Access::of(&operator)) {
                line_locals.note(access);
                loading += u64::from(access.lookups()) * u64::from(self.weights.loaded_line_lookup);
            }
            validator.op(offset, &operator)?;
            operands = operands.max(validator.operand_stack_height());
            operators = operators.saturating_add(size(&operator));
            at_most(
                "instructions of a function",
                operators,
                self.limits.max_operators_per_function,
            )?;
            floats += u32::from(computes_float(&operator));
            control_points = control_points.saturating_add(control_points_of(&operator));
            at_most(
                "blocks and branches of a function",
                control_points,
                self.limits.max_control_points_per_function,
            )?;
            at_most(
                "nested blocks",
                validator.control_stack_height(),
                self.limits.max_nesting,
            )?;
            if ends_segment(&operator) {
                segments.push(std::mem::take(&mut segment));
            }
            if let Some(meeting) = merges.pass(&operator, segments.len(), loading) {
                *segments.get_mut(meeting.segment).unwrap_or(&mut segment) +=
                    self.meeting_units(&meeting);
            }
        }
        reader.finish()?;
        self.allocations = validator.into_allocations();
        self.operators = self
            .operators
            .checked_add(operators)
            .ok_or(ModuleError::Instrument("too many instructions".to_string()))?;
        // Metering adds a local, and the body leaves through one more block. A local may hold
        // another value on every way into a block, and so may what the block leaves.
        let merged_values = (u64::from(own_locals) + 2) * (u64::from(control_points) + 1);
        at_most(
            "values merged by a function",
            merged_values,
            self.limits.max_merged_values_per_function,
        )?;
        self.machine_code_units += loading
            + merges
                .values()
                .saturating_mul(self.weights.loaded_merged_value.into());
        self.compile_units = self.compile_units.saturating_add(self.compile_units_of(
            operators,
            floats,
            control_points,
            merged_values,
            line_locals.lookups(),
            own_locals.saturating_add(operands),
        ));

        // Every value the machine code may keep in its frame is a local, an operand, the result
        // of an instruction or what ways bring that meet, and it may keep each of them in a place
        // of its own. So this bounds the stack of any engine.
        let scratch = own_locals;
        locals.push((1, ValType::I32));
        let added = line_locals.declare(scratch + 1);
        let added_locals: u32 = added.iter().map(|(count, _)| count).sum();
        locals.extend(added);
        let frame = u64::from(self.weights.frame_bytes)
            + 8 * (u64::from(own_locals) + u64::from(added_locals) + u64::from(operands))
            + u64::from(operators)
            + u64::from(line_locals.lookups())
            + u64::from(control_points)
            + merges.values_once();
        let frame = i32::try_from(frame)
            .map_err(|_| ModuleError::Instrument("a frame is too large".to_string()))?;

        // The second pass writes it out.
        let counters = self.counters();
        let maximum_pages = self.memory.and_then(|memory| memory.maximum);
        let maximum_pages = i64::try_from(maximum_pages.unwrap_or_default()).unwrap_or_default();
        let mut output = Function::new(locals);
        enter_frame(&mut output.instructions(), counters, frame);
        output.instructions().block(match result {
            Some(ty) => BlockType::Result(value_type(ty)?),
            None => BlockType::Empty,
        });
        let mut segments = segments.into_iter();
        let mut depth = 0u32;
        let mut starts_segment = true;
        let mut reader = body.get_operators_reader()?;
        while !reader.eof() {
            let start = reader.original_position();
            let operator = reader.read()?;
            let end = reader.original_position();
            if std::mem::take(&mut starts_segment) {
                charge(
                    &mut output.instructions(),
                    counters,
                    segments.next().unwrap_or_default(),
                )?;
            }
            if let Some((lines, access)) = lines.zip(Access::of(&operator)) {
                lines.charge(&mut output.instructions(), &line_locals, access);
            }
            match operator {
                Operator::Block { .. } | Operator::Loop { .. } | Operator::If { .. } => depth += 1,
                // The last one closes the block around the body.
                Operator::End => depth = depth.saturating_sub(1),
                Operator::MemoryGrow { .. } => charge_operand(
                    &mut output.instructions(),
                    counters,
                    scratch,
                    self.weights.memory_page,
                ),
                Operator::MemoryCopy { .. } | Operator::MemoryFill { .. } => charge_operand(
                    &mut output.instructions(),
                    counters,
                    scratch,
                    self.weights.copied_byte,
                ),
                _ => {}
            }
            if matches!(operator, Operator::Return) {
                output.instructions().br(depth);
            } else if matches!(operator, Operator::MemoryGrow { .. }) {
                grow(&mut output.instructions(), scratch, maximum_pages);
            } else {
                let bytes = self.wasm.get(start..end).ok_or(ModuleError::Instrument(
                    "an instruction is out of range".into(),
                ))?;
                output.raw(bytes.iter().copied());
            }
            starts_segment = ends_segment(&operator);
        }
        leave_frame(&mut output.instructions(), counters, frame);
        self.code.function(&output);
        Ok(())
    }

    /// What it costs to go on where control flow meets.
    fn meeting_units(&self, meeting: &Meeting) -> u64 {
        let weights = self.weights;
        let jump = meeting.skipped.div_ceil(weights.skipped_code.max(1).into());
        let far = meeting.skipped / u64::from(weights.far_code.max(1));
        meeting.values / u64::from(weights.merged_values.max(1))
            + jump.min(weights.long_jump.into())
            + far.min(weights.far_jump.into())
    }

    /// What passing the arguments of a call adds to the cost of loading.
    fn argument_units(&self, operator: &Operator) -> u64 {
        let ty = match operator {
            Operator::Call { function_index } => self.function_type(*function_index),
            Operator::CallIndirect { type_index, .. } => self.types.get(*type_index as usize),
            _ => None,
        };
        let arguments = ty.map_or(0, |ty| ty.params().len() as u64);
        arguments.saturating_mul(self.weights.loaded_operator.into())
    }

    fn compile_units_of(
        &self,
        operators: u32,
        floats: u32,
        control_points: u32,
        merged_values: u64,
        line_lookups: u32,
        kept_values: u32,
    ) -> u64 {
        let (operators, control_points) = (u64::from(operators), u64::from(control_points));
        let line_lookups = u64::from(line_lookups);
        let units = self.compiling;
        let live_values = operators * control_points / units.live_values_divisor.max(1);
        [
            units.per_function,
            operators.saturating_mul(units.per_operator),
            u64::from(floats).saturating_mul(units.per_computed_float),
            control_points.saturating_mul(units.per_control_point),
            merged_values.saturating_mul(units.per_merged_value),
            line_lookups.saturating_mul(units.per_line_lookup),
            line_lookups * u64::from(kept_values) / units.kept_values_divisor.max(1),
            live_values,
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }

    /// Loading is reading and checking the machine code, and setting up what the module holds. How
    /// long the machine code is differs between processors, so this has to tell from the module.
    fn load_units(&self) -> u64 {
        let weights = self.weights;
        let type_values: usize = self
            .types
            .iter()
            .map(|ty| ty.params().len() + ty.results().len())
            .sum();
        let callable_values: usize = self
            .callable
            .iter()
            .filter_map(|function| self.function_type(*function))
            .map(|ty| ty.params().len() + ty.results().len())
            .sum();
        let items = self.imports
            + u64::from(self.exports.len())
            + u64::from(self.globals.len())
            + self.segments;
        [
            (1, weights.loaded_module),
            (
                (self.wasm.len() as u64).saturating_sub(self.code_bytes),
                weights.copied_byte,
            ),
            (self.types.len() as u64, weights.loaded_type),
            (type_values as u64, weights.loaded_type_value),
            (self.code.len().into(), weights.loaded_function),
            (self.callable.len() as u64, weights.loaded_callable),
            (callable_values as u64, weights.loaded_callable_value),
            (items, weights.loaded_item),
            (self.table_entries, weights.loaded_table_entry),
        ]
        .into_iter()
        .map(|(count, weight)| count.saturating_mul(weight.into()))
        .fold(self.machine_code_units, u64::saturating_add)
    }

    fn finish(mut self) -> Result<PreparedModule, ModuleError> {
        let memory = self.memory.ok_or(ModuleError::MemoryNotExported)?;
        if !self.memory_exported {
            return Err(ModuleError::MemoryNotExported);
        }
        let instance_units = memory
            .minimum
            .saturating_mul(u64::from(self.weights.memory_page))
            .saturating_add(
                self.data_bytes
                    .saturating_mul(u64::from(self.weights.copied_byte)),
            )
            .saturating_add(
                self.table_entries
                    .saturating_mul(u64::from(self.weights.table_entry)),
            )
            .saturating_add(
                u64::from(self.globals.len()).saturating_mul(u64::from(self.weights.simple)),
            )
            .saturating_add(u64::from(self.weights.instance))
            .saturating_add(
                self.segments
                    .saturating_mul(u64::from(self.weights.segment)),
            );
        let load_units = self.load_units();

        let counters = self.counters();
        for (name, index, val_type, initial) in [
            (
                imports::UNITS_GLOBAL,
                counters.units,
                ValType::I64,
                ConstExpr::i64_const(0),
            ),
            (
                imports::STACK_GLOBAL,
                counters.stack,
                ValType::I32,
                ConstExpr::i32_const(0),
            ),
            (
                imports::FRAMES_GLOBAL,
                counters.frames,
                ValType::I32,
                ConstExpr::i32_const(0),
            ),
        ] {
            let ty = GlobalType {
                val_type,
                mutable: true,
                shared: false,
            };
            self.globals.global(ty, &initial);
            self.exports.export(name, ExportKind::Global, index);
        }

        let mut memories = MemorySection::new();
        memories.memory(memory);
        if let Some(lines) = Lines::new(self.weights, counters.units) {
            let pages = lines.pages().into();
            let table = memories.len();
            memories.memory(MemoryType {
                minimum: pages,
                maximum: Some(pages),
                ..memory
            });
            self.exports
                .export(imports::LINES_MEMORY, ExportKind::Memory, table);
        }
        let mut module = wasm_encoder::Module::new();
        self.copy(&mut module, SectionId::Type);
        self.copy(&mut module, SectionId::Import);
        self.copy(&mut module, SectionId::Function);
        self.copy(&mut module, SectionId::Table);
        module.section(&memories);
        module.section(&self.globals);
        module.section(&self.exports);
        self.copy(&mut module, SectionId::Element);
        if !self.code.is_empty() {
            module.section(&self.code);
        }
        self.copy(&mut module, SectionId::Data);
        let wasm = module.finish();
        at_most(
            "bytes once instrumented",
            wasm.len() as u64,
            self.limits.max_instrumented_bytes,
        )?;
        Ok(PreparedModule {
            wasm,
            operators: self.operators,
            compile_units: self.compile_units,
            load_units,
            instance_units,
            entries: self.entries,
        })
    }

    fn copy(&self, module: &mut wasm_encoder::Module, id: SectionId) {
        for (own, range) in &self.raw {
            if u8::from(*own) == u8::from(id) {
                if let Some(data) = self.wasm.get(range.clone()) {
                    module.section(&RawSection {
                        id: id.into(),
                        data,
                    });
                }
            }
        }
    }
}

fn enter_frame(output: &mut InstructionSink, counters: Counters, frame: i32) {
    output
        .global_get(counters.stack)
        .i32_const(frame)
        .i32_sub()
        .global_set(counters.stack)
        .global_get(counters.frames)
        .i32_const(1)
        .i32_sub()
        .global_set(counters.frames)
        .global_get(counters.stack)
        .global_get(counters.frames)
        .i32_or()
        .i32_const(0)
        .i32_lt_s()
        .if_(BlockType::Empty)
        .unreachable()
        .end();
}

fn leave_frame(output: &mut InstructionSink, counters: Counters, frame: i32) {
    output
        .global_get(counters.stack)
        .i32_const(frame)
        .i32_add()
        .global_set(counters.stack)
        .global_get(counters.frames)
        .i32_const(1)
        .i32_add()
        .global_set(counters.frames)
        .end();
}

fn charge(output: &mut InstructionSink, counters: Counters, units: u64) -> Result<(), ModuleError> {
    if units == 0 {
        return Ok(());
    }
    let units = i64::try_from(units)
        .map_err(|_| ModuleError::Instrument("a segment costs too much".to_string()))?;
    output
        .global_get(counters.units)
        .i64_const(units)
        .i64_sub()
        .global_set(counters.units);
    stop_when_spent(output, counters);
    Ok(())
}

/// Charges for the unsigned operand on top of the stack, and leaves it there. The product fits:
/// both factors are below 2^32, and the weight is below 2^31. The counter may be a little below zero
/// before, by what the lines of the accesses since the last charge cost.
fn charge_operand(output: &mut InstructionSink, counters: Counters, scratch: u32, weight: u32) {
    output
        .local_set(scratch)
        .global_get(counters.units)
        .local_get(scratch)
        .i64_extend_i32_u()
        .i64_const(i64::from(weight.min(i32::MAX as u32)))
        .i64_mul()
        .i64_sub()
        .global_set(counters.units);
    stop_when_spent(output, counters);
    output.local_get(scratch);
}

/// Grows the memory by the operand in `scratch`, or answers -1 if it would pass its maximum. A
/// growth that reaches the engine is one the limits allow, so if it fails, the node failed.
fn grow(output: &mut InstructionSink, scratch: u32, maximum: i64) {
    output
        .local_set(scratch)
        .local_get(scratch)
        .i64_extend_i32_u()
        .memory_size(0)
        .i64_extend_i32_u()
        .i64_add()
        .i64_const(maximum)
        .i64_gt_u()
        .if_(BlockType::Result(ValType::I32))
        .i32_const(-1)
        .else_()
        .local_get(scratch)
        .memory_grow(0)
        .end();
}

fn stop_when_spent(output: &mut InstructionSink, counters: Counters) {
    output
        .global_get(counters.units)
        .i64_const(0)
        .i64_lt_s()
        .if_(BlockType::Empty)
        .unreachable()
        .end();
}

fn at_most(
    what: &'static str,
    actual: impl Into<u64>,
    limit: impl Into<u64>,
) -> Result<(), ModuleError> {
    let (actual, limit) = (actual.into(), limit.into());
    if actual > limit {
        return Err(ModuleError::TooMany {
            what,
            actual,
            limit,
        });
    }
    Ok(())
}

fn length<T>(items: &[T]) -> u64 {
    items.len() as u64
}

fn is_entry(ty: &FuncType) -> bool {
    ty.params() == [wasmparser::ValType::I32] && ty.results().is_empty()
}

fn is_host_function(name: &str, ty: &FuncType) -> bool {
    use wasmparser::ValType::I32;
    let (parameters, results): (&[_], &[_]) = match name {
        imports::CALL => (&[I32, I32], &[I32]),
        imports::READ => (&[I32], &[]),
        imports::RETURN => (&[I32, I32], &[]),
        imports::REJECT => (&[I32, I32, I32], &[]),
        _ => return false,
    };
    ty.params() == parameters && ty.results() == results
}

fn value_type(ty: wasmparser::ValType) -> Result<ValType, ModuleError> {
    match ty {
        wasmparser::ValType::I32 => Ok(ValType::I32),
        wasmparser::ValType::I64 => Ok(ValType::I64),
        wasmparser::ValType::F32 => Ok(ValType::F32),
        wasmparser::ValType::F64 => Ok(ValType::F64),
        _ => Err(ModuleError::Section("values that are not numbers")),
    }
}

/// The value of the offset of a segment. The admitted features leave it no other form.
fn constant(expression: &wasmparser::ConstExpr) -> Result<u64, ModuleError> {
    let mut reader = expression.get_operators_reader();
    match (reader.read()?, reader.read()?) {
        (Operator::I32Const { value }, Operator::End) => Ok(u64::from(value as u32)),
        _ => Err(ModuleError::Section("computed segment offsets")),
    }
}

impl From<wasmparser::Error> for ModuleError {
    fn from(error: wasmparser::Error) -> Self {
        ModuleError::Invalid {
            offset: error.offset() as u64,
            message: error.message().to_string(),
        }
    }
}
