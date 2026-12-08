use std::fmt;
use thiserror::Error;

/// The part of a contract that a reader of its bytes at a protocol version does not hold as the
/// contract holds it ([`DataContractNotWholeError`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataContractPartNotWhole {
    /// The contract's tokens.
    Tokens,
    /// The contract's groups.
    Groups,
    /// The contract's keywords. A reader holds them in lower case.
    Keywords,
    /// The contract's description.
    Description,
    /// The config's `sizedIntegerTypes`: a reader without it holds every integer property as a
    /// 64-bit integer.
    SizedIntegerTypes,
    /// The config's moderation declaration.
    Moderation,
    /// The config's roles.
    Roles,
    /// Another part of the config, its generation included.
    Config,
    /// The contract structure: `held` is the structure the contract is held in, `read` the one
    /// the protocol version reads contracts into.
    StructureVersion {
        /// The structure version the contract is held in.
        held: u16,
        /// The structure version a reader holds it in.
        read: u16,
    },
    /// The set of document types.
    DocumentTypes,
    /// The document type of this name: a reader builds another type from what the contract
    /// declares than the one the contract holds.
    DocumentType(String),
    /// The contract's `$defs`.
    SchemaDefs,
    /// Another field: the id, the owner, the version or a time field.
    OtherField,
    /// The whole contract: its bytes do not read, with the reader's error.
    NotRead(String),
}

impl fmt::Display for DataContractPartNotWhole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DataContractPartNotWhole::Tokens => write!(f, "does not hold its tokens"),
            DataContractPartNotWhole::Groups => write!(f, "does not hold its groups"),
            DataContractPartNotWhole::Keywords => {
                write!(f, "does not hold its keywords as given")
            }
            DataContractPartNotWhole::Description => write!(f, "does not hold its description"),
            DataContractPartNotWhole::SizedIntegerTypes => write!(
                f,
                "does not hold its `sizedIntegerTypes`, and reads every integer property as a \
                 64-bit integer"
            ),
            DataContractPartNotWhole::Moderation => {
                write!(f, "does not hold its moderation declaration")
            }
            DataContractPartNotWhole::Roles => write!(f, "does not hold its roles"),
            DataContractPartNotWhole::Config => write!(f, "holds another config"),
            DataContractPartNotWhole::StructureVersion { held, read } => write!(
                f,
                "holds it in contract structure version {read}, where it is held in structure \
                 version {held}"
            ),
            DataContractPartNotWhole::DocumentTypes => {
                write!(f, "does not hold the same document types")
            }
            DataContractPartNotWhole::DocumentType(name) => write!(
                f,
                "builds document type `{name}` otherwise than the contract holds it"
            ),
            DataContractPartNotWhole::SchemaDefs => write!(f, "holds other `$defs`"),
            DataContractPartNotWhole::OtherField => {
                write!(f, "holds another id, owner, version or time field")
            }
            DataContractPartNotWhole::NotRead(error) => write!(f, "does not read it: {error}"),
        }
    }
}

/// A contract a client holds is not whole at a protocol version: a reader of the bytes it
/// writes there does not hold the same contract. Writing it would save, or sign, another
/// contract than the one held.
///
/// The way out is one of two: write the contract at a protocol version that carries it whole,
/// or rebuild it at this one first (`DataContract::rebuild_at`), which gives the contract a
/// reader there holds and refuses what that version cannot hold at all.
///
/// A client's error, never a consensus error: a node builds a contract from the bytes it is
/// given.
#[derive(Error, Debug, Clone, PartialEq, Eq)]
#[error(
    "the data contract is not whole at protocol version {protocol_version}: a reader of its \
     bytes there {part}. Write it at a protocol version that carries it whole, or rebuild it at \
     protocol version {protocol_version} first (`rebuild_at`, `rebuildAt` in JavaScript)"
)]
pub struct DataContractNotWholeError {
    protocol_version: u32,
    part: DataContractPartNotWhole,
}

impl DataContractNotWholeError {
    /// A contract not whole at `protocol_version` in `part`.
    pub fn new(protocol_version: u32, part: DataContractPartNotWhole) -> Self {
        Self {
            protocol_version,
            part,
        }
    }

    /// The protocol version the contract is not whole at.
    pub fn protocol_version(&self) -> u32 {
        self.protocol_version
    }

    /// The part a reader at that version does not hold as the contract holds it.
    pub fn part(&self) -> &DataContractPartNotWhole {
        &self.part
    }
}
