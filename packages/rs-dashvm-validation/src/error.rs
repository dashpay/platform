use dashvm_abi::codec::CodecError;
use dashvm_abi::manifest::Capability;
use thiserror::Error;

/// Why a module is refused.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ModuleError {
    /// It is not a valid module of the admitted features.
    #[error("invalid WebAssembly at byte {offset}: {message}")]
    Invalid {
        /// Where.
        offset: u64,
        /// Why.
        message: String,
    },
    /// It holds more of something than allowed.
    #[error("{what}: {actual} is more than the {limit} allowed")]
    TooMany {
        /// What.
        what: &'static str,
        /// How many it holds.
        actual: u64,
        /// How many it may hold.
        limit: u64,
    },
    /// It uses a section a contract may not have.
    #[error("a contract module may not have {0}")]
    Section(&'static str),
    /// It uses an instruction that is not admitted.
    #[error("the instruction at byte {0} is not admitted")]
    Operator(u64),
    /// It imports something the host does not provide.
    #[error("the host provides no import {module}.{name} of this type")]
    Import {
        /// The module name of the import.
        module: String,
        /// Its name.
        name: String,
    },
    /// It exports a name instrumentation uses.
    #[error("the export name {0} is reserved")]
    ReservedExport(String),
    /// It does not export its memory.
    #[error("the memory must be exported as \"memory\"")]
    MemoryNotExported,
    /// Instrumentation could not rebuild it.
    #[error("the module cannot be instrumented: {0}")]
    Instrument(String),
}

/// Why a version is refused.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum BundleError {
    /// The manifest cannot be decoded, or is not in its canonical form.
    #[error("the manifest is malformed: {0}")]
    Codec(CodecError),
    /// It is built against an interface this protocol version does not provide.
    #[error("ABI version {actual} is not supported, expected {expected}")]
    AbiVersion {
        /// The version it names.
        actual: u16,
        /// The supported one.
        expected: u16,
    },
    /// It holds more of something than allowed.
    #[error("{what}: {actual} is more than the {limit} allowed")]
    TooMany {
        /// What.
        what: &'static str,
        /// How many it holds.
        actual: u64,
        /// How many it may hold.
        limit: u64,
    },
    /// It holds nothing where it needs something.
    #[error("the version has no {0}")]
    Empty(&'static str),
    /// A name is empty, too long or uses characters other than letters, digits, `_`, `-` and `.`.
    #[error("{0:?} is not a valid name")]
    Name(String),
    /// A list is out of order or repeats an entry.
    #[error("the {0} are not in strictly ascending order")]
    Order(&'static str),
    /// Something names a module the version does not have.
    #[error("{by} names the module {module}, which the version does not have")]
    UnknownModule {
        /// What names it.
        by: String,
        /// The module.
        module: String,
    },
    /// Something names a function its module does not export with the type of an entry.
    #[error("module {module} exports no entry function {export}")]
    UnknownExport {
        /// The module.
        module: String,
        /// The function.
        export: String,
    },
    /// The modules depend on each other in a circle.
    #[error("module {0} depends on itself")]
    Cycle(String),
    /// The bytes of a module are missing.
    #[error("the code of module {0} is missing")]
    MissingCode(String),
    /// The bytes of a module are not those its hash names.
    #[error("the code of module {0} does not match its hash")]
    CodeHash(String),
    /// Code was supplied that no module names.
    #[error("the version supplies code no module names")]
    UnusedCode,
    /// It declares a capability this protocol version does not provide.
    #[error("the capability {0:?} is not available")]
    Capability(Capability),
    /// It takes in an asset it declares no capability to move.
    #[error("the version takes in deposits without declaring the capability {0:?}")]
    Undeclared(Capability),
    /// A value of the policy is outside its range.
    #[error("{0} is out of range")]
    OutOfRange(&'static str),
    /// A module is refused.
    #[error("module {module}: {error}")]
    Module {
        /// The module.
        module: String,
        /// Why.
        error: ModuleError,
    },
}
