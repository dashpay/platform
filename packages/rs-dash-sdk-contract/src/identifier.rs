//! Identifiers of identities, contracts, documents and tokens.

use core::fmt;
use dashvm_abi::Id;

/// An identifier of 32 bytes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Identifier(pub Id);

/// The identifier of an identity.
pub type IdentityId = Identifier;
/// The identifier of a contract.
pub type ContractId = Identifier;
/// The identifier of a document.
pub type DocumentId = Identifier;
/// The identifier of a token.
pub type TokenId = Identifier;

impl Identifier {
    /// The id of a document that is not stored yet. Platform chooses the real one.
    pub const UNSAVED: Self = Self([0; 32]);

    /// Whether this is the id of a document that is not stored yet.
    pub fn is_unsaved(&self) -> bool {
        *self == Self::UNSAVED
    }
}

impl From<Id> for Identifier {
    fn from(id: Id) -> Self {
        Self(id)
    }
}

impl From<Identifier> for Id {
    fn from(id: Identifier) -> Self {
        id.0
    }
}

impl AsRef<[u8]> for Identifier {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Identifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}
