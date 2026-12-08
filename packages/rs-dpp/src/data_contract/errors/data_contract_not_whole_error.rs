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
    /// The generation of the config: a network at the protocol version registers no config
    /// below `minimum`, and the contract holds one of generation `held`. A generation 0 config,
    /// of a contract built at protocol version 1 to 8, is not registered from protocol
    /// version 12.
    ConfigGeneration {
        /// The generation of the config the contract holds.
        held: u16,
        /// The lowest generation the protocol version registers.
        minimum: u16,
    },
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
    /// declares than the one the contract holds, in the way `difference` says.
    DocumentType {
        /// The name of the document type.
        name: String,
        /// How the type a reader builds differs from the one held.
        difference: DocumentTypeBuiltOtherwise,
    },
    /// The contract's `$defs`.
    SchemaDefs,
    /// Another field: the id, the owner, the version or a time field.
    OtherField,
    /// The whole contract: its bytes do not read, with the reader's error.
    NotRead(String),
}

/// How the document type a reader builds differs from the one a contract holds
/// ([`DataContractPartNotWhole::DocumentType`]): the first difference found, from the ones a
/// client meets to the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentTypeBuiltOtherwise {
    /// The width the sums of the type's summed property are kept in, 64 or 128 bits. A node
    /// keeps them in the width its protocol version builds, and a proof of a sum is verified
    /// against that width.
    SummedValueWidth {
        /// The width, in bits, the contract holds the type's sums in.
        held: u16,
        /// The width, in bits, a reader keeps them in.
        read: u16,
    },
    /// The type a property's values are held as, by the names the protocol gives them
    /// (`u8`, `i64`, `string`, ...). Documents are written by these types.
    PropertyType {
        /// The property, by its path in the document.
        property: String,
        /// The type the contract holds it as.
        held: String,
        /// The type a reader holds it as.
        read: String,
    },
    /// The declaration itself: a reader holds another schema for the type than the contract
    /// does.
    Declaration,
    /// The bounds a string or a byte array property's values are held to: a size or a length
    /// a reader at the protocol version does not read from the declaration, such as
    /// `maxBytes` before protocol version 14.
    PropertyBounds {
        /// The property, by its path in the document.
        property: String,
    },
    /// What a property's value must refer to, where the type of the property is the same:
    /// a `refersTo` a reader at the protocol version does not read from the declaration,
    /// such as a reference to an identity before protocol version 14.
    PropertyReference {
        /// The property, by its path in the document.
        property: String,
    },
    /// Another rule a property's values are held to, where the type of the property is the
    /// same and neither a size nor a reference differs: one a reader at the protocol version
    /// does not read from the declaration, such as the element count of an array.
    PropertyRules {
        /// The property, by its path in the document.
        property: String,
    },
    /// The properties the type has.
    Properties,
    /// The order of the type's properties, or of the members of one of its objects.
    /// Documents are written in that order.
    PropertyOrder,
    /// The rules the type's documents are checked against: the validation schema built from
    /// its declaration and the contract's `$defs`.
    ValidationRules,
    /// The type's indexes.
    Indexes,
    /// Something else a reader derives from the declaration: a flag, a rule or a reference.
    Other,
}

impl fmt::Display for DocumentTypeBuiltOtherwise {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DocumentTypeBuiltOtherwise::SummedValueWidth { held, read } => write!(
                f,
                "it keeps the sums of its summed property in {read} bits, where the contract \
                 holds them in {held}"
            ),
            DocumentTypeBuiltOtherwise::PropertyType {
                property,
                held,
                read,
            } => write!(
                f,
                "it holds property `{property}` as {read}, where the contract holds it as {held}"
            ),
            DocumentTypeBuiltOtherwise::Declaration => {
                write!(f, "it does not hold the same schema")
            }
            DocumentTypeBuiltOtherwise::PropertyBounds { property } => write!(
                f,
                "it holds property `{property}` to other bounds than the contract does, a size \
                 or a length it does not read from the declaration"
            ),
            DocumentTypeBuiltOtherwise::PropertyReference { property } => write!(
                f,
                "it does not hold what property `{property}` must refer to as the contract \
                 does, a `refersTo` it does not read from the declaration"
            ),
            DocumentTypeBuiltOtherwise::PropertyRules { property } => write!(
                f,
                "it holds property `{property}` to other rules than the contract does, ones it \
                 does not read from the declaration"
            ),
            DocumentTypeBuiltOtherwise::Properties => {
                write!(f, "it does not have the same properties")
            }
            DocumentTypeBuiltOtherwise::PropertyOrder => write!(
                f,
                "it holds the type's properties in another order, and documents are written in \
                 that order"
            ),
            DocumentTypeBuiltOtherwise::ValidationRules => write!(
                f,
                "it checks the type's documents against other rules than the contract does"
            ),
            DocumentTypeBuiltOtherwise::Indexes => write!(f, "it does not have the same indexes"),
            DocumentTypeBuiltOtherwise::Other => write!(
                f,
                "it derives another flag, rule or reference from the same declaration"
            ),
        }
    }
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
            DataContractPartNotWhole::ConfigGeneration { held, minimum } => write!(
                f,
                "does not register a config of generation {held}: the lowest generation it \
                 registers is {minimum}"
            ),
            DataContractPartNotWhole::StructureVersion { held, read } => write!(
                f,
                "holds it in contract structure version {read}, where it is held in structure \
                 version {held}"
            ),
            DataContractPartNotWhole::DocumentTypes => {
                write!(f, "does not hold the same document types")
            }
            DataContractPartNotWhole::DocumentType { name, difference } => write!(
                f,
                "builds document type `{name}` otherwise than the contract holds it: {difference}"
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
/// The same error refuses a contract a client is about to register or update on a network at
/// the protocol version ([`Self::for_registration`]): a node there would build another
/// contract than the one held, or would refuse it. Then there is one way out, the rebuild,
/// since the network decides the version.
///
/// A client's error, never a consensus error: a node builds a contract from the bytes it is
/// given.
#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub struct DataContractNotWholeError {
    protocol_version: u32,
    part: DataContractPartNotWhole,
    for_registration: bool,
}

impl fmt::Display for DataContractNotWholeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            protocol_version,
            part,
            for_registration,
        } = self;
        if *for_registration {
            write!(
                f,
                "the data contract cannot be registered as it is held on a network at protocol \
                 version {protocol_version}: a node there {part}. Rebuild the contract at \
                 protocol version {protocol_version} first (`rebuild_at`, `rebuildAt` in \
                 JavaScript), then build the transition from the rebuilt contract"
            )
        } else {
            write!(
                f,
                "the data contract is not whole at protocol version {protocol_version}: a \
                 reader of its bytes there {part}. Write it at a protocol version that carries \
                 it whole, or rebuild it at protocol version {protocol_version} first \
                 (`rebuild_at`, `rebuildAt` in JavaScript)"
            )
        }
    }
}

impl DataContractNotWholeError {
    /// A contract not whole at `protocol_version` in `part`.
    pub fn new(protocol_version: u32, part: DataContractPartNotWhole) -> Self {
        Self {
            protocol_version,
            part,
            for_registration: false,
        }
    }

    /// A contract a network at `protocol_version` would not register as it is held, in
    /// `part`.
    pub fn for_registration(protocol_version: u32, part: DataContractPartNotWhole) -> Self {
        Self {
            protocol_version,
            part,
            for_registration: true,
        }
    }

    /// The same refusal, of a contract about to be registered on a network at the protocol
    /// version.
    pub fn into_registration_refusal(self) -> Self {
        Self {
            for_registration: true,
            ..self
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

    /// Whether the contract was refused on its way to a network, in a create or update
    /// transition, and not on a write.
    pub fn is_for_registration(&self) -> bool {
        self.for_registration
    }
}
