use bincode::{Decode, Encode};

pub mod v1;

/// What the code of a contract costs to admit and to run (protocol version 17).
///
/// Every earlier schedule carries the same group; it is unread there because no contract has
/// code before protocol version 17. Fee versions are stored by number only, so the group touches
/// no stored format.
#[derive(Clone, Debug, Encode, Decode, Default, PartialEq, Eq)]
pub struct FeeSmartContractVersion {
    /// Credits a computation unit costs.
    pub unit_price: u64,
    /// Credits a module costs to admit, beside its storage.
    pub module_base_fee: u64,
    /// Credits each byte of a module costs to admit.
    pub module_byte_fee: u64,
    /// Credits each instruction of a module costs to admit.
    pub module_operator_fee: u64,
    /// Units every call to the host costs, beside what the host does for it.
    pub host_call_units: u32,
    /// Units each number, length, tag, text and array of bytes in a request costs, beside the bytes.
    /// A few bytes can stand for a map that takes hundreds.
    pub request_item_units: u32,
    /// Units entering a module costs, beside creating its instance. The lines it used last are
    /// forgotten then, and so are those of the module that called it once it returns.
    pub module_entry_units: u32,
    /// Credits the poll about a deployed version costs its deployer. The evonodes vote for free.
    pub version_poll_fee: u64,
    /// Credits scheduling a call costs, which pays for removing it later, whoever removes it.
    pub job_removal_fee: u64,
    /// Credits storing a receipt that expires costs beside its bytes, which pays for removing it.
    pub receipt_removal_fee: u64,
    pub units: FeeSmartContractUnits,
    pub schema: FeeSmartContractSchemaUnits,
}

/// The computation units it costs to check a document that code writes against the schema of its
/// type, by the most work that may take: which patterns are compiled already, and how fast one
/// matches, a node finds out only by doing it.
#[derive(Clone, Copy, Debug, Encode, Decode, Default, PartialEq, Eq)]
pub struct FeeSmartContractSchemaUnits {
    /// Each value of the document for each schema that applies to it.
    pub value: u32,
    /// Each property the schema lists, for each object it applies to.
    pub property: u32,
    /// Each property such an object has, which is looked for among those.
    pub entry: u32,
    /// Each name or value another one is compared with: a property the schema requires, an element
    /// of a list, one of a few allowed values.
    pub compared: u32,
    /// Each value that is put into a set or looked up in one, of a list whose elements have to
    /// differ and of many allowed values. Beside that, once each value a schema allows.
    pub collected: u32,
    /// How many bytes of a text are read for a unit, to compare it or to count its characters.
    pub read_bytes: u32,
    /// Each byte of a text that has a format.
    pub format_byte: u32,
    /// How many pairs of such bytes cost a unit more where the format is `regex`.
    pub regex_pairs: u32,
    /// Each byte of a text another text is generated from.
    pub generated_byte: u32,
    /// Each property a rule of the type reads, beside what it holds.
    pub rule_read: u32,
    /// Each pattern the texts of the document are matched against.
    pub pattern: u32,
    /// Each property of Unicode such a pattern names.
    pub pattern_property: u32,
    /// Each character in the ranges of such a pattern where it ignores case.
    pub folded_character: u32,
    /// How many bytes of a text compiling such a pattern counts as, beside the above.
    pub compiled_as_bytes: u32,
    /// Each byte of a text that is matched against a pattern.
    pub text_byte: u32,
    /// Each such byte for each class of the pattern: whatever accepts more than one character, or
    /// looks at the characters beside it.
    pub class_byte: u32,
    /// Each such byte for each other step of the pattern.
    pub step_byte: u32,
}

/// The computation units each kind of WebAssembly instruction costs.
#[derive(Clone, Copy, Debug, Encode, Decode, Default, PartialEq, Eq)]
pub struct FeeSmartContractUnits {
    /// Constants, locals, integer arithmetic, comparisons and control.
    pub simple: u32,
    /// Integer multiplication and floating point addition and rounding.
    pub multiply: u32,
    /// Loads, stores and starting to copy, of what a cache of the processor holds.
    pub memory: u32,
    /// What a load or a store costs beside that if it starts in a line that is none of those the
    /// module used last, and so do the source and the target of a copy or a fill. The line comes from no
    /// cache then. Copies between a module and the host always pay it once.
    pub far_memory: u32,
    /// How many lines count as used last: a power of two, small enough for the cache a core of any
    /// evonode has to itself. If it is 0, all accesses cost the same.
    pub near_lines: u32,
    /// Bytes of a line, a power of two.
    pub line_bytes: u32,
    /// Starting to fill memory, beside its bytes. Some libraries of C take longer for it than for
    /// starting to copy.
    pub fill: u32,
    /// Integer division, remainders and conversions between floats and integers.
    pub divide: u32,
    /// What a processor takes much longer for when a number is very close to zero: floating point
    /// multiplication, division, square roots and conversions between the two float types.
    pub slow: u32,
    /// Growing a memory, beside its pages. Growing it by none asks the engine as well.
    pub grow: u32,
    /// Calls, whose function may be in no cache of the processor either, and the counters that
    /// each keeps.
    pub call: u32,
    /// Calls through the table, which read it and what the entry stands for.
    pub call_indirect: u32,
    /// Each local a function sets to zero on entry.
    pub local: u32,
    /// How many values a unit pays for that a way brings to a place where control flow meets.
    pub merged_values: u32,
    /// How much code a jump passes over for a unit, in the units it costs to load. Less than that costs
    /// a unit as well. What it leads to is in no cache of the processor if it is far away.
    pub skipped_code: u32,
    /// The most units a jump costs for that.
    pub long_jump: u32,
    /// How much code a jump passes over for a unit on top of that, in the same units.
    pub far_code: u32,
    /// The most units it costs on top.
    pub far_jump: u32,
    /// Each byte that is copied or filled, in a module or between a module and the host.
    pub copied_byte: u32,
    /// Each entry of the table of an instance, which is filled when a call first goes through it.
    pub table_entry: u32,
    /// Each page of 64 KiB of memory.
    pub memory_page: u32,
    /// An instance of a module, beside its memory and what fills it.
    pub instance: u32,
    /// Each data and element segment of an instance.
    pub segment: u32,
    /// Each module a call loads, beside its bytes and what it holds.
    pub loaded_module: u32,
    /// Each type of a loaded module, which the engine shares between modules.
    pub loaded_type: u32,
    /// Each parameter and result of such a type.
    pub loaded_type_value: u32,
    /// Each function of a loaded module.
    pub loaded_function: u32,
    /// Each function of it that is exported or in the table, which gets a second way in.
    pub loaded_callable: u32,
    /// Each parameter and result of such a function.
    pub loaded_callable_value: u32,
    /// Each instruction of a loaded module, by the size of its machine code: at most about 10
    /// bytes, 40 bytes and 170 bytes. An argument of a call counts as a small one.
    pub loaded_operator: u32,
    pub loaded_medium_operator: u32,
    pub loaded_large_operator: u32,
    /// Each value a function brings to a place where its control flow meets.
    pub loaded_merged_value: u32,
    /// Each line an instruction of a loaded module looks up among those used last.
    pub loaded_line_lookup: u32,
    /// Each import, export, global and segment of a loaded module.
    pub loaded_item: u32,
    /// Each entry of the table of a loaded module.
    pub loaded_table_entry: u32,
    /// The bytes of logical stack every frame takes, beside those for what the function may keep
    /// in it.
    pub frame_bytes: u32,
}
