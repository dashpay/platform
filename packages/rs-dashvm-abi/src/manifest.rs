//! The manifest of one executable version of a contract.
//!
//! A version is a set of named WebAssembly modules, bound together by this manifest and
//! immutable once accepted. Lists are sorted by name and hold no duplicates, so a manifest has
//! one encoding and one hash.

use crate::context::{Asset, Caller};
use crate::predicate::DocumentAction;
use crate::{Bucket, Id};
use alloc::string::String;
use alloc::vec::Vec;
use bincode::{Decode, DecodeUntrusted, Encode};

/// The manifest of one version, in one of its formats.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "$formatVersion"))]
pub enum Manifest {
    /// The first format.
    #[cfg_attr(feature = "serde", serde(rename = "0"))]
    V0(ManifestV0),
}

/// The first format of a manifest.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct ManifestV0 {
    /// The generation of the interface the modules are built against.
    pub abi_version: u16,
    /// The modules.
    pub modules: Vec<Module>,
    /// The methods the contract can be called with.
    pub methods: Vec<Method>,
    /// The predicates that guard the contract's documents.
    pub predicates: Vec<Predicate>,
    /// What the modules may ask of the host. Anything else is refused.
    pub capabilities: Vec<Capability>,
    /// The rules the version runs under.
    pub policy: Policy,
}

/// One WebAssembly module of a version.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct Module {
    /// Its name, unique in the version.
    pub name: String,
    /// The SHA-256 of its canonical bytes.
    #[cfg_attr(feature = "serde", serde(with = "ids::hash"))]
    pub code_hash: Id,
    /// The functions other modules of the version may call.
    pub exports: Vec<String>,
    /// The modules it may call. The graph they form has no cycle.
    pub dependencies: Vec<String>,
}

/// A method identities, contracts or jobs call. Its name is its identity across versions: a
/// method may move to another module and keep its callers.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct Method {
    /// Its name, unique in the version.
    pub name: String,
    /// The module that implements it.
    pub module: String,
    /// The function of that module.
    pub export: String,
    /// Who may call it.
    pub callers: Callers,
    /// What may be deposited with a call.
    pub deposits: Deposits,
    /// Whether it can be called while the contract has frozen itself.
    pub while_frozen: bool,
}

/// Who may call a method.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct Callers {
    /// Identities, by a transaction.
    pub identities: bool,
    /// Other contracts.
    pub contracts: bool,
    /// Scheduled jobs.
    pub jobs: bool,
}

/// What a contract takes in.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct Deposits {
    /// Whether credits are taken.
    pub credits: bool,
    /// The tokens that are taken.
    pub tokens: TokenDeposits,
    /// The bucket they go to.
    pub bucket: Bucket,
}

/// The tokens a contract takes in.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum TokenDeposits {
    /// None.
    None,
    /// These tokens, in order.
    Listed(#[cfg_attr(feature = "serde", serde(with = "ids::identifiers"))] Vec<Id>),
    /// Every token.
    Any,
}

/// A function that decides whether documents of the contract may be written.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct Predicate {
    /// The document type it guards.
    pub document_type: String,
    /// The action it guards.
    pub action: DocumentAction,
    /// The module that implements it.
    pub module: String,
    /// The function of that module.
    pub export: String,
    /// The most computation units one evaluation may use. The writer must be able to pay them.
    pub max_units: u64,
}

/// A family of host operations a version may use.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode, DecodeUntrusted,
)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum Capability {
    /// Read documents of any contract.
    ReadDocuments,
    /// Write documents of the contract itself.
    WriteDocuments,
    /// Hold credits and pay them out.
    Credits,
    /// Hold tokens and move them.
    Tokens,
    /// Mint, burn and freeze the contract's own tokens.
    IssueTokens,
    /// Call other contracts.
    CallContracts,
    /// Schedule calls.
    Jobs,
    /// Read who holds a native role or belongs to a group.
    ReadPermissions,
    /// Use the network's randomness.
    Randomness,
    /// Freeze and unfreeze the contract itself.
    Freeze,
    /// Publish messages other chains can check.
    PublishMessages,
}

/// The rules a version runs under.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct Policy {
    /// Who may replace this version.
    pub update: UpdatePolicy,
    /// How long before a new version activates, or a version stops being supported, the
    /// contract promises to announce it. A promise binds every later version.
    pub notice_ms: u64,
    /// Which receipts are kept.
    pub receipts: ReceiptPolicy,
    /// What the contract takes in outside a method call.
    pub deposits: Deposits,
}

/// Who may replace a version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum UpdatePolicy {
    /// The contract's owner.
    Owner,
    /// The contract's owner, with a manifest the contract's code approved.
    OwnerWithContractApproval,
    /// Nobody.
    Never,
}

/// Which receipts are kept, and for how long.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum ReceiptPolicy {
    /// Every call leaves a receipt, kept until the contract deletes it.
    Keep,
    /// Every call leaves a receipt, deleted this many milliseconds later.
    KeepFor(u64),
    /// No receipt is stored.
    Discard,
}

impl Manifest {
    /// The generation of the interface the modules are built against.
    pub fn abi_version(&self) -> u16 {
        match self {
            Manifest::V0(manifest) => manifest.abi_version,
        }
    }

    /// The modules, by name.
    pub fn modules(&self) -> &[Module] {
        match self {
            Manifest::V0(manifest) => &manifest.modules,
        }
    }

    /// The methods, by name.
    pub fn methods(&self) -> &[Method] {
        match self {
            Manifest::V0(manifest) => &manifest.methods,
        }
    }

    /// The predicates, by document type and action.
    pub fn predicates(&self) -> &[Predicate] {
        match self {
            Manifest::V0(manifest) => &manifest.predicates,
        }
    }

    /// What the modules may ask of the host.
    pub fn capabilities(&self) -> &[Capability] {
        match self {
            Manifest::V0(manifest) => &manifest.capabilities,
        }
    }

    /// The rules the version runs under.
    pub fn policy(&self) -> &Policy {
        match self {
            Manifest::V0(manifest) => &manifest.policy,
        }
    }

    /// The module of this name.
    pub fn module(&self, name: &str) -> Option<&Module> {
        find(self.modules(), name, |module| &module.name)
    }

    /// The method of this name.
    pub fn method(&self, name: &str) -> Option<&Method> {
        find(self.methods(), name, |method| &method.name)
    }

    /// The predicate that guards this action on this document type.
    pub fn predicate(&self, document_type: &str, action: DocumentAction) -> Option<&Predicate> {
        self.predicates().iter().find(|predicate| {
            predicate.document_type == document_type && predicate.action == action
        })
    }

    /// Whether the version declares a capability.
    pub fn declares(&self, capability: Capability) -> bool {
        self.capabilities().contains(&capability)
    }
}

impl Callers {
    /// Whether this caller is one of them.
    pub fn include(&self, caller: &Caller) -> bool {
        match caller {
            Caller::Identity(_) => self.identities,
            Caller::Contract(_) => self.contracts,
            Caller::Job { .. } => self.jobs,
        }
    }
}

impl Deposits {
    /// Whether an asset is taken.
    pub fn take(&self, asset: &Asset) -> bool {
        match (asset, &self.tokens) {
            (Asset::Credits, _) => self.credits,
            (Asset::Token(_), TokenDeposits::Any) => true,
            (Asset::Token(token_id), TokenDeposits::Listed(listed)) => {
                listed.binary_search(token_id).is_ok()
            }
            (Asset::Token(_), TokenDeposits::None) => false,
        }
    }
}

fn find<'a, T>(sorted: &'a [T], name: &str, key: impl Fn(&T) -> &String) -> Option<&'a T> {
    sorted
        .binary_search_by(|item| key(item).as_str().cmp(name))
        .ok()
        .map(|index| &sorted[index])
}

impl Default for Callers {
    fn default() -> Self {
        Self {
            identities: true,
            contracts: true,
            jobs: true,
        }
    }
}

impl Default for Deposits {
    fn default() -> Self {
        Self {
            credits: false,
            tokens: TokenDeposits::None,
            bucket: Bucket::from(crate::MAIN_BUCKET),
        }
    }
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            update: UpdatePolicy::Owner,
            notice_ms: 0,
            receipts: ReceiptPolicy::Keep,
            deposits: Deposits::default(),
        }
    }
}

/// Ids in the forms Platform gives them: bytes where bytes can be written, and in text a hash
/// as base64 and an identifier as base58. Reading takes both.
#[cfg(feature = "serde")]
mod ids {
    use crate::Id;
    use alloc::vec::Vec;
    use core::fmt;
    use serde::de::{Error, Visitor};
    use serde::{Deserializer, Serializer};

    /// Reads an id from bytes, or from a text with the function.
    struct IdVisitor(fn(&str) -> Option<Vec<u8>>);

    impl Visitor<'_> for IdVisitor {
        type Value = Id;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("32 bytes or their encoding")
        }

        fn visit_str<E: Error>(self, text: &str) -> Result<Id, E> {
            let bytes = self.0(text).ok_or_else(|| E::custom("the encoding is wrong"))?;
            self.visit_bytes(&bytes)
        }

        fn visit_bytes<E: Error>(self, bytes: &[u8]) -> Result<Id, E> {
            Id::try_from(bytes).map_err(|_| E::invalid_length(bytes.len(), &self))
        }
    }

    fn read<'de, D: Deserializer<'de>>(
        deserializer: D,
        decode: fn(&str) -> Option<Vec<u8>>,
    ) -> Result<Id, D::Error> {
        if deserializer.is_human_readable() {
            deserializer.deserialize_str(IdVisitor(decode))
        } else {
            deserializer.deserialize_bytes(IdVisitor(decode))
        }
    }

    pub mod hash {
        use super::*;
        use base64::prelude::{Engine, BASE64_STANDARD};

        pub fn serialize<S: Serializer>(hash: &Id, serializer: S) -> Result<S::Ok, S::Error> {
            if serializer.is_human_readable() {
                serializer.serialize_str(&BASE64_STANDARD.encode(hash))
            } else {
                serializer.serialize_bytes(hash)
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Id, D::Error> {
            read(deserializer, |text| BASE64_STANDARD.decode(text).ok())
        }
    }

    pub mod identifiers {
        use super::*;
        use serde::{Deserialize, Serialize};

        #[derive(Serialize, Deserialize)]
        struct Identifier(#[serde(with = "identifier")] Id);

        mod identifier {
            use super::*;

            pub fn serialize<S: Serializer>(id: &Id, serializer: S) -> Result<S::Ok, S::Error> {
                if serializer.is_human_readable() {
                    serializer.serialize_str(&bs58::encode(id).into_string())
                } else {
                    serializer.serialize_bytes(id)
                }
            }

            pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Id, D::Error> {
                read(deserializer, |text| bs58::decode(text).into_vec().ok())
            }
        }

        pub fn serialize<S: Serializer>(ids: &[Id], serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(ids.iter().copied().map(Identifier))
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Vec<Id>, D::Error> {
            let ids = Vec::<Identifier>::deserialize(deserializer)?;
            Ok(ids.into_iter().map(|Identifier(id)| id).collect())
        }
    }
}
