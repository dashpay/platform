use crate::error::WasmDppResult;
use crate::identifier::IdentifierWasm;
use crate::impl_wasm_type_info;
use dpp::consensus::ConsensusError;
use dpp::consensus::basic::BasicError;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::state::document::document_action_not_permitted_error::{
    DocumentActionNotPermittedError, DocumentActionRefusal,
};
use dpp::consensus::state::state_error::StateError;
use dpp::serialization::PlatformDeserializableUntrusted;
use wasm_bindgen::prelude::wasm_bindgen;

/// Consensus error codes emitted by `refersTo` reference validation, which
/// runs from protocol version 14 onward.
///
/// Branch on an error's `code` against these instead of matching its
/// message. Both directions work — `DocumentReferenceErrorCode[40123]` is
/// `"ReferencedIdentityKeyNotFound"`.
///
/// These reach JS on the state-transition broadcast path, where the
/// consensus code is carried through to `WasmSdkError.code`:
///
/// ```js
/// try {
///   await sdk.documents.create({ document, identityKey, signer });
/// } catch (e) {
///   if (e.code === DocumentReferenceErrorCode.ReferencedIdentityKeyDisabled) {
///     // the referenced key exists but was disabled
///   }
/// }
/// ```
#[wasm_bindgen(js_name = "DocumentReferenceErrorCode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DocumentReferenceErrorCodeWasm {
    /// The referenced identity, contract, token or document (permanent or
    /// deletable) does not exist, or a value with `inList` is not an element
    /// of the list it must be in (or was set while the property finding the
    /// list's document was not).
    ReferencedEntityNotFound = 40120,
    /// A `permanentDocument` or `deletableDocument` reference names a
    /// document type the referenced contract does not define, or the
    /// contract itself is missing.
    ReferencedDocumentTypeNotFound = 40121,
    /// The referenced document type allows deletion. Only types declaring
    /// `canBeDeleted: false` may be the target of a `permanentDocument`
    /// reference — otherwise the reference could be left dangling. A
    /// `deletableDocument` reference is the one for such a type.
    ReferencedDocumentTypeDeletable = 40122,
    /// The referenced identity public key does not exist.
    ReferencedIdentityKeyNotFound = 40123,
    /// The referenced identity public key exists but is disabled.
    ReferencedIdentityKeyDisabled = 40124,
    /// The declaration's `keyIdProperty` is missing from the document type,
    /// or names a property that is not an integer.
    ReferencedKeyIdPropertyInvalid = 40125,
    /// The referenced document type forbids deletion. Only types whose
    /// documents can be deleted may be the target of a `deletableDocument`
    /// reference; a `permanentDocument` reference is the one for a type
    /// declaring `canBeDeleted: false`.
    ReferencedDocumentTypeNotDeletable = 40131,
    /// The referenced contract exists but does not meet what the reference's
    /// `contractRequirements` require of it: elected moderation, its election
    /// open, a minimum age or a minimum time since its last update at the block
    /// time of the write, an owner relation to the writer of the referring
    /// document, or a config flag (read-only, keeping history, the owner
    /// protection of its elected moderation declaration).
    ReferencedContractRequirementNotMet = 40135,
    /// The referenced identity public key exists and is enabled but does not
    /// meet what the reference's `keyRequirements` require of it: its
    /// purpose, or a binding to a document type of the declaring contract.
    ReferencedIdentityKeyRequirementNotMet = 40136,
    /// A `refersTo` `findBy` into a document type of another contract cannot
    /// resolve there, reported at contract registration: no unique index is
    /// over exactly the properties it names, or a source holds a different
    /// kind of value than the property it fills. (A `findBy` into the
    /// declaring contract is refused by the contract parse instead.)
    ReferencedDocumentLookupInvalid = 40137,
    /// A `refersTo` with `inList` whose list lives in a document type of
    /// another contract cannot be served by it, reported at contract
    /// registration: that type's documents can be deleted, the list is not a
    /// stored typed array of identifiers of it, or a replace could change the
    /// list. (A list in the declaring contract is refused by the contract parse
    /// instead.)
    ReferencedDocumentListInvalid = 40138,
    /// The document a `refersTo` `findBy` function found, the commitment the
    /// create reveals, exists but does not meet the reference's
    /// `minimumAgeBlocks`: it was created too recently, in the same block
    /// with a minimum of 1. Retry in a later block.
    ReferencedDocumentRequirementNotMet = 40142,
    /// The referenced document type's documents can leave state otherwise
    /// than through a moderator's recorded removal. Only types declaring
    /// `canBeDeleted: false`, no `ttl`, and `moderatorAbilities.delete`
    /// keeping removal records may be the target of a `moderatedDocument`
    /// reference.
    ReferencedDocumentTypeNotModerated = 40143,
    /// The referenced document type's documents leave state only through a
    /// moderator's recorded removal: a `moderatedDocument` reference is the
    /// one for it, not a `deletableDocument` one.
    ReferencedDocumentTypeModerated = 40144,
    /// A replace kept a `moderatedDocument` reference whose document the
    /// contract's moderators removed, and had to check a `where` entry
    /// against a property its removal record does not keep (a record keeps
    /// the document's id, its owner and the fields its type lists under
    /// `moderatorAbilities.deleteKeepsFields`). Point the reference at a
    /// document in state, or leave the properties `where` reads unchanged
    /// until the document is restored.
    ReferencedDocumentRemoved = 40145,
    /// A reference that finds its document by the document's id (a
    /// `permanentDocument`, `deletableDocument` or `moderatedDocument`
    /// reference without `findBy`, or one with `inList`, whose list's
    /// document is read by its id) names an `indexOnly` document type,
    /// reported at contract registration, or when a document is written for a
    /// reference whose target the document names. Such a type's documents exist only
    /// as index entries and cannot be fetched by id, so no write could check
    /// the reference.
    ReferencedDocumentTypeIndexOnly = 40146,
    /// A `propertyConstraints` rule reads, through a reference into a document
    /// type of another contract (`{ "referenced": [reference, field] }`), a
    /// field that type can not give it, reported at contract registration: one
    /// it does not have, a transient one, one of another kind than the rule
    /// reads, a time or height or a `$creatorId` it does not record, a constant
    /// its `enum` does not list, or, through a `moderatedDocument` reference, a
    /// field its removal record does not keep. (A rule reading a type of the
    /// declaring contract is refused by the contract parse instead.)
    ReferencedDocumentRuleReadInvalid = 40148,
    /// The commitment a create's `refersTo` found, its writer's own, is
    /// preceded by another identity's: a commitment to the same values (the
    /// same value at the property the reference's `chooseFirst` groups by)
    /// ordered before it by the `chooseFirst`'s `by`, not expired, and valid,
    /// made by an identity that knew the values and not copied. The first
    /// valid commitment in that order wins (the earliest block's, ordered by
    /// `$createdAtBlockHeight` ascending).
    ReferencedDocumentPreceded = 40149,
    /// A reference of any kind names a private document type (protocol version
    /// 15), reported at contract registration. A private type's documents are
    /// encrypted entries an anonymous transition appends and the chain never
    /// reads, so no write could check the reference.
    ReferencedDocumentTypePrivate = 40150,
    /// A reference naming its target through the referring document
    /// (`contractId` and `documentType` written `$self.<property>`, protocol version 15)
    /// points at a document type that does not meet the reference's
    /// `documentTypeRequirements`: its properties do not fill the slots the
    /// reference requires.
    ReferencedDocumentTypeRequirementNotMet = 40153,
    /// The references of a document name more different contracts than one
    /// write reads, 16 from protocol version 16. Each contract counts once,
    /// however many references name it. Name fewer contracts in one document.
    DocumentReferencesTooManyContracts = 40157,
    /// A create cannot reveal the preimage of a `refersTo` `findBy`
    /// function: a value a param reads is absent, or a variable-length
    /// value holds the one-byte separator that follows it in the preimage.
    DocumentReferencePreimageInvalid = 10423,
}

impl DocumentReferenceErrorCodeWasm {
    /// The reference-validation error a code names, or `None` when the code
    /// is not in the 40120-40125 range, 40131, 40135-40138, 40142-40146,
    /// 40148-40150, 40153, 40157 or 10423.
    fn from_code(code: u32) -> Option<Self> {
        match code {
            40120 => Some(Self::ReferencedEntityNotFound),
            40121 => Some(Self::ReferencedDocumentTypeNotFound),
            40122 => Some(Self::ReferencedDocumentTypeDeletable),
            40123 => Some(Self::ReferencedIdentityKeyNotFound),
            40124 => Some(Self::ReferencedIdentityKeyDisabled),
            40125 => Some(Self::ReferencedKeyIdPropertyInvalid),
            40131 => Some(Self::ReferencedDocumentTypeNotDeletable),
            40135 => Some(Self::ReferencedContractRequirementNotMet),
            40136 => Some(Self::ReferencedIdentityKeyRequirementNotMet),
            40137 => Some(Self::ReferencedDocumentLookupInvalid),
            40138 => Some(Self::ReferencedDocumentListInvalid),
            40142 => Some(Self::ReferencedDocumentRequirementNotMet),
            40143 => Some(Self::ReferencedDocumentTypeNotModerated),
            40144 => Some(Self::ReferencedDocumentTypeModerated),
            40145 => Some(Self::ReferencedDocumentRemoved),
            40146 => Some(Self::ReferencedDocumentTypeIndexOnly),
            40148 => Some(Self::ReferencedDocumentRuleReadInvalid),
            40149 => Some(Self::ReferencedDocumentPreceded),
            40150 => Some(Self::ReferencedDocumentTypePrivate),
            40153 => Some(Self::ReferencedDocumentTypeRequirementNotMet),
            40157 => Some(Self::DocumentReferencesTooManyContracts),
            10423 => Some(Self::DocumentReferencePreimageInvalid),
            _ => None,
        }
    }
}

/// Consensus error codes emitted by the immutable-property check on document
/// replaces (`immutable`, protocol version 14+).
///
/// Branch on an error's `code` against this instead of matching its message:
///
/// ```js
/// try {
///   await sdk.documents.replace({ document, identityKey, signer });
/// } catch (e) {
///   if (e.code === DocumentImmutabilityErrorCode.DocumentImmutablePropertyChanged) {
///     // the replace touched a property the document type freezes
///   }
/// }
/// ```
#[wasm_bindgen(js_name = "DocumentImmutabilityErrorCode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DocumentImmutabilityErrorCodeWasm {
    /// The replace changed, added or removed a property the document type
    /// lists under `immutable`: by name, or with a condition that held for
    /// the replace.
    DocumentImmutablePropertyChanged = 40128,
}

impl DocumentImmutabilityErrorCodeWasm {
    /// The immutability error a code names, or `None` for any other code.
    fn from_code(code: u32) -> Option<Self> {
        match code {
            40128 => Some(Self::DocumentImmutablePropertyChanged),
            _ => None,
        }
    }
}

/// Consensus error codes emitted by the `distinctFrom` check on document
/// creates and replaces (protocol version 14+).
///
/// Branch on an error's `code` against this instead of matching its message:
///
/// ```js
/// try {
///   await sdk.documents.create({ document, identityKey, signer });
/// } catch (e) {
///   if (e.code === DocumentDistinctFromErrorCode.DocumentPropertyNotDistinct) {
///     // an identifier property equals the value it must differ from
///   }
/// }
/// ```
#[wasm_bindgen(js_name = "DocumentDistinctFromErrorCode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DocumentDistinctFromErrorCodeWasm {
    /// A `distinctFrom` identifier property of the written document equals
    /// the value it must differ from: the document's `$ownerId`, or the named
    /// property of the same document.
    DocumentPropertyNotDistinct = 10419,
}

impl DocumentDistinctFromErrorCodeWasm {
    /// The distinctFrom error a code names, or `None` for any other code.
    fn from_code(code: u32) -> Option<Self> {
        match code {
            10419 => Some(Self::DocumentPropertyNotDistinct),
            _ => None,
        }
    }
}

/// Consensus error codes emitted by `encryptedFor` validation, which runs
/// from protocol version 14 onward on every document create and replace.
///
/// Branch on an error's `code` against these instead of matching its
/// message:
///
/// ```js
/// try {
///   await sdk.documents.create({ document, identityKey, signer });
/// } catch (e) {
///   if (e.code === DocumentEncryptionErrorCode.InvalidEncryptedPropertyShape) {
///     // the bytes are not the shape the declared scheme produces
///   }
/// }
/// ```
#[wasm_bindgen(js_name = "DocumentEncryptionErrorCode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DocumentEncryptionErrorCodeWasm {
    /// A property the document type declares `encryptedFor` was supplied
    /// with bytes that are not a ciphertext of the declared scheme: shorter
    /// than the IV plus one block, or not a multiple of the block length.
    /// The shape is all consensus checks about a ciphertext.
    InvalidEncryptedPropertyShape = 10420,
}

impl DocumentEncryptionErrorCodeWasm {
    /// The encryption error a code names, or `None` for any other code.
    fn from_code(code: u32) -> Option<Self> {
        match code {
            10420 => Some(Self::InvalidEncryptedPropertyShape),
            _ => None,
        }
    }
}

/// Consensus error codes emitted by the `maxBytes` check, which runs from
/// protocol version 14 onward wherever a document is validated, on every
/// create and replace included.
///
/// Branch on an error's `code` against these instead of matching its
/// message:
///
/// ```js
/// try {
///   await sdk.documents.create({ document, identityKey, signer });
/// } catch (e) {
///   if (e.code === DocumentMaxBytesErrorCode.MaxBytesExceeded) {
///     // a string is longer in UTF-8 bytes than its property's maxBytes
///   }
/// }
/// ```
#[wasm_bindgen(js_name = "DocumentMaxBytesErrorCode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DocumentMaxBytesErrorCodeWasm {
    /// A string, or an element of a typed array of strings, is longer in
    /// UTF-8 bytes than the `maxBytes` its property declares. `maxLength`
    /// counts characters, which are up to four bytes each.
    MaxBytesExceeded = 10421,
}

impl DocumentMaxBytesErrorCodeWasm {
    /// The maxBytes error a code names, or `None` for any other code.
    fn from_code(code: u32) -> Option<Self> {
        match code {
            10421 => Some(Self::MaxBytesExceeded),
            _ => None,
        }
    }
}

/// Consensus error codes emitted by the `propertyConstraints` check, which
/// runs from protocol version 14 onward wherever a document is validated, on
/// every create and replace included.
///
/// Branch on an error's `code` against this instead of matching its message:
///
/// ```js
/// try {
///   await sdk.documents.create({ document, identityKey, signer });
/// } catch (e) {
///   if (e.code === DocumentPropertyConstraintErrorCode.DocumentPropertyConstraintViolated) {
///     // the document breaks one of its type's rules; the message names it
///   }
/// }
/// ```
#[wasm_bindgen(js_name = "DocumentPropertyConstraintErrorCode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DocumentPropertyConstraintErrorCodeWasm {
    /// The written document breaks a rule of its document type's
    /// `propertyConstraints`: the rule does not hold, or evaluating it
    /// overflowed, divided by zero, raised to a negative power or read a value
    /// that is not an integer.
    DocumentPropertyConstraintViolated = 10422,
}

impl DocumentPropertyConstraintErrorCodeWasm {
    /// The propertyConstraints error a code names, or `None` for any other code.
    fn from_code(code: u32) -> Option<Self> {
        match code {
            10422 => Some(Self::DocumentPropertyConstraintViolated),
            _ => None,
        }
    }
}

/// Consensus error codes emitted by the `generatedFrom` checks: the check of a
/// document's generated values, which runs from protocol version 14 onward
/// wherever a document is validated, on every create and replace included, and
/// from protocol version 16 the limit on what the platform generates into one
/// document.
///
/// Branch on an error's `code` against this instead of matching its message:
///
/// ```js
/// try {
///   await sdk.documents.create({ document, identityKey, signer });
/// } catch (e) {
///   if (e.code === DocumentGeneratedFromErrorCode.DocumentPropertyNotGenerated) {
///     // a generated property was sent with a value other than what its
///     // function generates, or without its params; leaving it out lets
///     // the platform generate it
///   }
/// }
/// ```
#[wasm_bindgen(js_name = "DocumentGeneratedFromErrorCode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DocumentGeneratedFromErrorCodeWasm {
    /// A `generatedFrom` string property holds a value other than what its
    /// function generates from its params, or is present while a param is
    /// absent.
    DocumentPropertyNotGenerated = 10424,
    /// The `generatedFrom` properties a document leaves out take more text
    /// than the platform writes into one document (protocol version 16+).
    /// Shorten the source text, or send some of the generated values, which
    /// are not counted, while the transition stays within its own size limit.
    DocumentGeneratedPropertiesTooLarge = 10435,
    /// The documents a batch creates ask the next block for more draw work than
    /// a block may ask for (protocol version 17+). Create them in several
    /// batches.
    RandomDrawWorkExceeded = 10436,
}

impl DocumentGeneratedFromErrorCodeWasm {
    /// The generatedFrom error a code names, or `None` for any other code.
    fn from_code(code: u32) -> Option<Self> {
        match code {
            10424 => Some(Self::DocumentPropertyNotGenerated),
            10435 => Some(Self::DocumentGeneratedPropertiesTooLarge),
            10436 => Some(Self::RandomDrawWorkExceeded),
            _ => None,
        }
    }
}

/// Consensus error codes emitted by a document type's `permissions` (protocol
/// version 16+), which decide who may create, replace, delete, erase,
/// transfer, reprice or buy its documents.
///
/// Branch on an error's `code` against this instead of matching its message:
///
/// ```js
/// try {
///   await sdk.documents.replace({ document, identityKey, signer });
/// } catch (e) {
///   if (e.code === DocumentPermissionErrorCode.DocumentActionNotPermitted) {
///     // no rule of the type grants the signer this action on the document
///     const { reason, action, actorId } = e.documentActionNotPermitted ?? {};
///   }
/// }
/// ```
///
/// `documentActionNotPermitted` says which action of which document was refused, to whom and
/// why (see [`DocumentActionNotPermittedWasm`]).
///
/// The code is there when the node refuses the transition as it is broadcast: no rule could
/// permit it whatever the roles and totals, the transition never enters the mempool, and
/// nothing is paid and no nonce spent. A batch whose signer can pay only through a gas
/// sponsor is judged in full when it is broadcast, so a refusal found then comes back that
/// way. The state can change while such a batch waits in the mempool, for example when its
/// signer loses a role: a refusal that arises then is not reported to the broadcast, since the
/// recheck only drops the batch, and the wait for its result gets none.
///
/// Any other refusal that needs the roles or totals a block reads is made in the block, paid
/// with the nonce spent, and comes back while the document call waits for the result. The code
/// is there too when the call settles the refusal with a verified receipt proving that the block
/// refused this very transition with it. A delete or an erase reads that receipt from the wait's
/// answer, or else looks it up in the block; every other document call only looks it up in the
/// block. A call that finds none there ends as an unconfirmed result whose `code` is -1 and
/// whose message carries the node's error: that message is what the node reported, not a proved
/// refusal. The waits that accept an affected state (`waitForAffectedState` and
/// `broadcastAndWaitForAffectedState`) pass the node's code on with or without a receipt.
#[wasm_bindgen(js_name = "DocumentPermissionErrorCode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DocumentPermissionErrorCodeWasm {
    /// The document type's `permissions` refuse the action: no rule granting
    /// it covers every top-level property the create sets or the replace
    /// changes, or none names the signer as a subject it holds with a `when`
    /// that holds. A refusal at mempool admission is unpaid and spends no
    /// nonce; a refusal processed in a block is paid and spends the nonce.
    DocumentActionNotPermitted = 40156,
}

impl DocumentPermissionErrorCodeWasm {
    /// The permissions error a code names, or `None` for any other code.
    fn from_code(code: u32) -> Option<Self> {
        match code {
            40156 => Some(Self::DocumentActionNotPermitted),
            _ => None,
        }
    }
}

/// Why a document type's `permissions` refuse an action.
///
/// `FieldsNotGranted`: rules grant the action, but none of them covers every top-level property
/// the create sets or the replace changes, so no rule could permit it, whoever signs.
/// `NotPermitted`: no rule grants the action at all, or none that covers what is written names
/// the signer as a subject it holds with a `when` that holds. Only the type's rules
/// (`DataContract.documentTypePermissions`) tell whether another signer could do it.
#[wasm_bindgen(js_name = "DocumentActionRefusal")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DocumentActionRefusalWasm {
    FieldsNotGranted = "FieldsNotGranted",
    NotPermitted = "NotPermitted",
}

impl From<DocumentActionRefusal> for DocumentActionRefusalWasm {
    fn from(refusal: DocumentActionRefusal) -> Self {
        match refusal {
            DocumentActionRefusal::FieldsNotGranted => Self::FieldsNotGranted,
            DocumentActionRefusal::NotPermitted => Self::NotPermitted,
        }
    }
}

/// What a permissions refusal (code 40156) says: which action of which document was refused,
/// to whom, and why.
#[wasm_bindgen(js_name = "DocumentActionNotPermitted")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocumentActionNotPermittedWasm(DocumentActionNotPermittedError);

impl DocumentActionNotPermittedWasm {
    /// The permissions refusal `error` is, or `None` for any other consensus error.
    pub fn of(error: &ConsensusError) -> Option<Self> {
        match error {
            ConsensusError::StateError(StateError::DocumentActionNotPermittedError(refusal)) => {
                Some(Self(refusal.clone()))
            }
            _ => None,
        }
    }
}

#[wasm_bindgen(js_class = DocumentActionNotPermitted)]
impl DocumentActionNotPermittedWasm {
    #[wasm_bindgen(getter = "documentId")]
    pub fn document_id(&self) -> IdentifierWasm {
        (*self.0.document_id()).into()
    }

    #[wasm_bindgen(getter = "documentTypeName")]
    pub fn document_type_name(&self) -> String {
        self.0.document_type_name().to_string()
    }

    /// The action refused, as a rule of `permissions` spells it.
    #[wasm_bindgen(getter = "action", unchecked_return_type = "DocumentPermissionAction")]
    pub fn action(&self) -> String {
        self.0.action().to_string()
    }

    /// The identity that signed the transition.
    #[wasm_bindgen(getter = "actorId")]
    pub fn actor_id(&self) -> IdentifierWasm {
        (*self.0.actor_id()).into()
    }

    #[wasm_bindgen(getter = "reason")]
    pub fn reason(&self) -> DocumentActionRefusalWasm {
        self.0.reason().into()
    }
}

/// Structural errors in document and token batches.
#[wasm_bindgen(js_name = "BatchErrorCode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum BatchErrorCodeWasm {
    /// Contract nonces must increase in wire order across documents and tokens.
    NonIncreasingNonce = 10429,
    /// At most one item can carry a shielded bundle.
    MultipleShieldedBundles = 10430,
    /// History erasure must be submitted alone.
    DocumentErase = 10431,
    /// A mint must name its recipient.
    MintMissingRecipient = 10432,
}

/// Paid failures specific to claims into a token pool.
#[wasm_bindgen(js_name = "TokenClaimToPoolErrorCode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum TokenClaimToPoolErrorCodeWasm {
    /// The distribution no longer pays the amount the claimant proved.
    AmountMismatch = 40727,
}

/// Consensus error codes of a contract's fee shares declaration
/// (`config.feeShares`), which exist from protocol version 16.
///
/// Branch on an error's `code` against this instead of matching its message.
#[wasm_bindgen(js_name = "ContractFeeSharesErrorCode")]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ContractFeeSharesErrorCodeWasm {
    /// The declaration breaks one of its rules: its total, the number of its
    /// allocations, an identity named twice, an allocation without a share,
    /// allocations that do not add up to the total, or a release rule whose
    /// times are out of order. The message says which.
    InvalidFeeShares = 10906,
    /// The declaration allocates shares to an identity that does not exist.
    /// Refused in a block, with a fee, when the contract is created or when
    /// the update that adds the declaration is applied.
    FeeShareIdentityNotFound = 41125,
    /// A fee share transition names no shares, or more than a contract can
    /// have. Refused without a fee.
    InvalidFeeShareAmount = 10907,
    /// A transfer of fee shares names its signer as the recipient. Refused
    /// without a fee.
    FeeShareTransferToOurself = 10908,
    /// A fee share transition names a contract that declares no fee shares.
    /// Refused with a fee.
    FeeSharesNotDeclared = 41126,
    /// A fee share transition moves more shares than its signer holds.
    /// Refused with a fee.
    FeeShareHoldingInsufficient = 41127,
    /// A fee share transition moves shares before the time the contract
    /// locks every share until. Refused with a fee.
    FeeSharesLocked = 41128,
    /// A fee share transition moves shares the release rule of the signer's
    /// original allocation still locks. Refused with a fee.
    FeeSharesNotReleased = 41129,
    /// An offer of fee shares for sale names a price of no credits a share,
    /// or costs as a whole more credits than there are. Refused without a
    /// fee.
    InvalidFeeSharePrice = 10909,
    /// A purchase of fee shares agrees to a price no offer could ask for:
    /// less than 1 credit a share, or more credits than there are. Refused
    /// without a fee.
    InvalidFeeShareAgreedPrice = 10910,
    /// A purchase of fee shares names its signer as the seller. Refused
    /// without a fee.
    FeeSharePurchaseFromOurself = 10911,
    /// A fee share transition names an offer that does not exist: a purchase
    /// from an identity that offers nothing, or the withdrawal of an offer
    /// the signer does not have. Refused with a fee, or by the mempool for a
    /// purchase.
    FeeShareOfferNotFound = 41130,
    /// A purchase of fee shares asks for more shares than the seller
    /// offers. Refused with a fee, or by the mempool.
    FeeShareOfferInsufficient = 41131,
    /// A purchase of fee shares agrees to less than the shares cost at the
    /// seller's price. Refused with a fee, or by the mempool.
    FeeSharePurchasePriceTooLow = 41132,
}

impl ContractFeeSharesErrorCodeWasm {
    /// The fee shares error a code names, or `None` for any other code.
    fn from_code(code: u32) -> Option<Self> {
        match code {
            10906 => Some(Self::InvalidFeeShares),
            41125 => Some(Self::FeeShareIdentityNotFound),
            10907 => Some(Self::InvalidFeeShareAmount),
            10908 => Some(Self::FeeShareTransferToOurself),
            41126 => Some(Self::FeeSharesNotDeclared),
            41127 => Some(Self::FeeShareHoldingInsufficient),
            41128 => Some(Self::FeeSharesLocked),
            41129 => Some(Self::FeeSharesNotReleased),
            10909 => Some(Self::InvalidFeeSharePrice),
            10910 => Some(Self::InvalidFeeShareAgreedPrice),
            10911 => Some(Self::FeeSharePurchaseFromOurself),
            41130 => Some(Self::FeeShareOfferNotFound),
            41131 => Some(Self::FeeShareOfferInsufficient),
            41132 => Some(Self::FeeSharePurchasePriceTooLow),
            _ => None,
        }
    }
}

#[wasm_bindgen(js_name = "ConsensusError")]
pub struct ConsensusErrorWasm(ConsensusError);

#[wasm_bindgen(js_class = ConsensusError)]
impl ConsensusErrorWasm {
    #[wasm_bindgen(js_name = "deserialize")]
    pub fn deserialize(error: Vec<u8>) -> WasmDppResult<Self> {
        Ok(ConsensusErrorWasm(
            ConsensusError::deserialize_from_bytes_untrusted(error.as_slice())?,
        ))
    }

    #[wasm_bindgen(getter = "message")]
    pub fn message(&self) -> String {
        self.0.to_string()
    }

    /// The consensus error code.
    ///
    /// This is the same number that reaches JS as `WasmSdkError.code` when
    /// a state transition is rejected. See [`DocumentReferenceErrorCodeWasm`]
    /// for the reference-validation range.
    #[wasm_bindgen(getter = "code")]
    pub fn code(&self) -> u32 {
        self.0.code()
    }

    /// The reference-validation error this is, or `undefined` when it is
    /// not one of codes 40120-40125, 40131, 40135-40138, 40142-40146,
    /// 40148-40150, 40153, 40157 and 10423.
    #[wasm_bindgen(getter = "documentReferenceErrorCode")]
    pub fn document_reference_error_code(&self) -> Option<DocumentReferenceErrorCodeWasm> {
        DocumentReferenceErrorCodeWasm::from_code(self.0.code())
    }

    /// The immutable-property error this is, or `undefined` when it is not
    /// code 40128.
    #[wasm_bindgen(getter = "documentImmutabilityErrorCode")]
    pub fn document_immutability_error_code(&self) -> Option<DocumentImmutabilityErrorCodeWasm> {
        DocumentImmutabilityErrorCodeWasm::from_code(self.0.code())
    }

    /// The distinctFrom error this is, or `undefined` when it is not code
    /// 10419.
    #[wasm_bindgen(getter = "documentDistinctFromErrorCode")]
    pub fn document_distinct_from_error_code(&self) -> Option<DocumentDistinctFromErrorCodeWasm> {
        DocumentDistinctFromErrorCodeWasm::from_code(self.0.code())
    }
    /// The encrypted-property error this is, or `undefined` when it is not
    /// code 10420.
    #[wasm_bindgen(getter = "documentEncryptionErrorCode")]
    pub fn document_encryption_error_code(&self) -> Option<DocumentEncryptionErrorCodeWasm> {
        DocumentEncryptionErrorCodeWasm::from_code(self.0.code())
    }
    /// The maxBytes error this is, or `undefined` when it is not code 10421.
    #[wasm_bindgen(getter = "documentMaxBytesErrorCode")]
    pub fn document_max_bytes_error_code(&self) -> Option<DocumentMaxBytesErrorCodeWasm> {
        DocumentMaxBytesErrorCodeWasm::from_code(self.0.code())
    }

    /// The propertyConstraints error this is, or `undefined` when it is not
    /// code 10422.
    #[wasm_bindgen(getter = "documentPropertyConstraintErrorCode")]
    pub fn document_property_constraint_error_code(
        &self,
    ) -> Option<DocumentPropertyConstraintErrorCodeWasm> {
        DocumentPropertyConstraintErrorCodeWasm::from_code(self.0.code())
    }

    /// The generatedFrom error this is, or `undefined` when it is none of the
    /// codes 10424, 10435 and 10436.
    #[wasm_bindgen(getter = "documentGeneratedFromErrorCode")]
    pub fn document_generated_from_error_code(&self) -> Option<DocumentGeneratedFromErrorCodeWasm> {
        DocumentGeneratedFromErrorCodeWasm::from_code(self.0.code())
    }

    /// The batch structure error, or undefined for an unrelated consensus error.
    #[wasm_bindgen(getter = "batchErrorCode")]
    pub fn batch_error_code(&self) -> Option<BatchErrorCodeWasm> {
        let code = self.0.code();
        [
            BatchErrorCodeWasm::NonIncreasingNonce,
            BatchErrorCodeWasm::MultipleShieldedBundles,
            BatchErrorCodeWasm::DocumentErase,
            BatchErrorCodeWasm::MintMissingRecipient,
        ]
        .into_iter()
        .find(|kind| *kind as u32 == code)
    }

    /// Zero-based wire index of the offending batch item, or `undefined` for other errors.
    #[wasm_bindgen(getter = "batchItemIndex")]
    pub fn batch_item_index(&self) -> Option<u16> {
        let ConsensusError::BasicError(error) = &self.0 else {
            return None;
        };
        match error {
            BasicError::NonIncreasingBatchNonceError(e) => Some(e.item_index()),
            BasicError::MultipleBatchShieldedBundlesError(e) => Some(e.item_index()),
            BasicError::BatchDocumentEraseError(e) => Some(e.item_index()),
            BasicError::BatchMintMissingRecipientError(e) => Some(e.item_index()),
            _ => None,
        }
    }

    /// The claim error, or undefined for an unrelated consensus error.
    #[wasm_bindgen(getter = "tokenClaimToPoolErrorCode")]
    pub fn token_claim_to_pool_error_code(&self) -> Option<TokenClaimToPoolErrorCodeWasm> {
        let mismatch = TokenClaimToPoolErrorCodeWasm::AmountMismatch;
        (self.0.code() == mismatch as u32).then_some(mismatch)
    }

    /// The fee shares error this is, or `undefined` when it is neither code
    /// 10906 nor code 41125.
    #[wasm_bindgen(getter = "contractFeeSharesErrorCode")]
    pub fn contract_fee_shares_error_code(&self) -> Option<ContractFeeSharesErrorCodeWasm> {
        ContractFeeSharesErrorCodeWasm::from_code(self.0.code())
    }

    /// The permissions error this is, or `undefined` when it is not code
    /// 40156.
    #[wasm_bindgen(getter = "documentPermissionErrorCode")]
    pub fn document_permission_error_code(&self) -> Option<DocumentPermissionErrorCodeWasm> {
        DocumentPermissionErrorCodeWasm::from_code(self.0.code())
    }

    /// What the permissions refusal says, or `undefined` when this is not code 40156.
    #[wasm_bindgen(getter = "documentActionNotPermitted")]
    pub fn document_action_not_permitted(&self) -> Option<DocumentActionNotPermittedWasm> {
        DocumentActionNotPermittedWasm::of(&self.0)
    }
}

impl From<ConsensusError> for ConsensusErrorWasm {
    fn from(error: ConsensusError) -> Self {
        ConsensusErrorWasm(error)
    }
}

impl_wasm_type_info!(ConsensusErrorWasm, ConsensusError);

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::consensus::basic::document::{
        BatchDocumentEraseError, BatchMintMissingRecipientError,
        DocumentReferencePreimageInvalidError, MultipleBatchShieldedBundlesError,
        NonIncreasingBatchNonceError,
    };
    use dpp::consensus::state::document::document_references_too_many_contracts_error::DocumentReferencesTooManyContractsError;
    use dpp::consensus::state::document::referenced_contract_requirement_not_met_error::ReferencedContractRequirementNotMetError;
    use dpp::consensus::state::document::referenced_document_list_invalid_error::ReferencedDocumentListInvalidError;
    use dpp::consensus::state::document::referenced_document_lookup_invalid_error::ReferencedDocumentLookupInvalidError;
    use dpp::consensus::state::document::referenced_document_preceded_error::ReferencedDocumentPrecededError;
    use dpp::consensus::state::document::referenced_document_removed_error::ReferencedDocumentRemovedError;
    use dpp::consensus::state::document::referenced_document_requirement_not_met_error::ReferencedDocumentRequirementNotMetError;
    use dpp::consensus::state::document::referenced_document_rule_read_invalid_error::ReferencedDocumentRuleReadInvalidError;
    use dpp::consensus::state::document::referenced_document_type_deletable_error::ReferencedDocumentTypeDeletableError;
    use dpp::consensus::state::document::referenced_document_type_index_only_error::ReferencedDocumentTypeIndexOnlyError;
    use dpp::consensus::state::document::referenced_document_type_moderated_error::ReferencedDocumentTypeModeratedError;
    use dpp::consensus::state::document::referenced_document_type_not_found_error::ReferencedDocumentTypeNotFoundError;
    use dpp::consensus::state::document::referenced_document_type_not_moderated_error::ReferencedDocumentTypeNotModeratedError;
    use dpp::consensus::state::document::referenced_document_type_private_error::ReferencedDocumentTypePrivateError;
    use dpp::consensus::state::document::referenced_document_type_requirement_not_met_error::ReferencedDocumentTypeRequirementNotMetError;
    use dpp::consensus::state::document::referenced_entity_not_found_error::ReferencedEntityNotFoundError;
    use dpp::consensus::state::document::referenced_identity_key_disabled_error::ReferencedIdentityKeyDisabledError;
    use dpp::consensus::state::document::referenced_identity_key_not_found_error::ReferencedIdentityKeyNotFoundError;
    use dpp::consensus::state::document::referenced_identity_key_requirement_not_met_error::ReferencedIdentityKeyRequirementNotMetError;
    use dpp::consensus::state::document::referenced_key_id_property_invalid_error::ReferencedKeyIdPropertyInvalidError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::state::token::TokenClaimToPoolAmountMismatchError;
    use dpp::data_contract::document_type::DocumentPropertyReferenceTarget;
    use dpp::prelude::Identifier;

    fn id() -> Identifier {
        Identifier::from([1u8; 32])
    }

    /// Built from the real DPP error rather than a code literal, for the
    /// same reason as `cases()` below: the code comes back through
    /// [`ErrorWithCode`], which is the source of truth the JS enum mirrors.
    #[test]
    fn immutability_error_code_mirrors_the_dpp_error() {
        use dpp::consensus::state::document::document_immutable_property_changed_error::DocumentImmutablePropertyChangedError;

        let error: ConsensusError = StateError::DocumentImmutablePropertyChangedError(
            DocumentImmutablePropertyChangedError::new(
                id(),
                "post".to_string(),
                "author".to_string(),
            ),
        )
        .into();

        assert_eq!(
            DocumentImmutabilityErrorCodeWasm::from_code(error.code()),
            Some(DocumentImmutabilityErrorCodeWasm::DocumentImmutablePropertyChanged)
        );
        assert_eq!(
            DocumentImmutabilityErrorCodeWasm::DocumentImmutablePropertyChanged as u32,
            error.code()
        );
        assert_eq!(
            ConsensusErrorWasm(error).document_immutability_error_code(),
            Some(DocumentImmutabilityErrorCodeWasm::DocumentImmutablePropertyChanged)
        );
        // A neighbouring code is not claimed.
        assert_eq!(DocumentImmutabilityErrorCodeWasm::from_code(40127), None);
    }

    /// Every field of a permissions refusal reaches JS as a value, so an app does not read
    /// them out of the message.
    #[test]
    fn should_give_every_field_of_a_permissions_refusal() {
        let (document_id, actor_id) = (id(), Identifier::from([2u8; 32]));
        for (reason, expected) in [
            (
                DocumentActionRefusal::FieldsNotGranted,
                DocumentActionRefusalWasm::FieldsNotGranted,
            ),
            (
                DocumentActionRefusal::NotPermitted,
                DocumentActionRefusalWasm::NotPermitted,
            ),
        ] {
            let error = ConsensusErrorWasm(
                DocumentActionNotPermittedError::new(
                    document_id,
                    "page".to_string(),
                    "update_price".to_string(),
                    actor_id,
                    reason,
                )
                .into(),
            );
            assert_eq!(
                error.document_permission_error_code(),
                Some(DocumentPermissionErrorCodeWasm::DocumentActionNotPermitted)
            );
            let refusal = error
                .document_action_not_permitted()
                .expect("a permissions refusal");
            assert_eq!(Identifier::from(refusal.document_id()), document_id);
            assert_eq!(refusal.document_type_name(), "page");
            assert_eq!(refusal.action(), "update_price");
            assert_eq!(Identifier::from(refusal.actor_id()), actor_id);
            assert_eq!(refusal.reason(), expected);
        }
        assert_eq!(
            ConsensusErrorWasm(ConsensusError::DefaultError).document_action_not_permitted(),
            None
        );
    }

    #[test]
    fn should_mirror_batch_error_codes_and_item_indices() {
        let errors: [(ConsensusError, BatchErrorCodeWasm, u16); 4] = [
            (
                NonIncreasingBatchNonceError::new(2).into(),
                BatchErrorCodeWasm::NonIncreasingNonce,
                2,
            ),
            (
                MultipleBatchShieldedBundlesError::new(1).into(),
                BatchErrorCodeWasm::MultipleShieldedBundles,
                1,
            ),
            (
                BatchDocumentEraseError::new(0).into(),
                BatchErrorCodeWasm::DocumentErase,
                0,
            ),
            (
                BatchMintMissingRecipientError::new(3).into(),
                BatchErrorCodeWasm::MintMissingRecipient,
                3,
            ),
        ];
        for (error, expected, index) in errors {
            let error = ConsensusErrorWasm(error);
            assert_eq!(error.batch_error_code(), Some(expected));
            assert_eq!(error.batch_item_index(), Some(index));
        }
        let other = ConsensusErrorWasm(ConsensusError::DefaultError);
        assert_eq!(other.batch_error_code(), None);
        assert_eq!(other.batch_item_index(), None);
    }

    #[test]
    fn should_mirror_the_claim_to_pool_amount_mismatch_code() {
        let error = TokenClaimToPoolAmountMismatchError::new(id(), 444, 445);
        assert_eq!(
            ConsensusErrorWasm(error.into()).token_claim_to_pool_error_code(),
            Some(TokenClaimToPoolErrorCodeWasm::AmountMismatch)
        );
    }

    /// Both fee shares codes, built from the real DPP errors, and no neighbouring code.
    #[test]
    fn should_mirror_the_fee_shares_error_codes() {
        use dpp::consensus::basic::contract_moderation::InvalidContractFeeSharesError;
        use dpp::consensus::state::contract_moderation::ContractFeeShareIdentityNotFoundError;

        let invalid: ConsensusError =
            InvalidContractFeeSharesError::new("reason".to_string()).into();
        assert_eq!(
            ContractFeeSharesErrorCodeWasm::InvalidFeeShares as u32,
            invalid.code()
        );
        assert_eq!(
            ConsensusErrorWasm(invalid).contract_fee_shares_error_code(),
            Some(ContractFeeSharesErrorCodeWasm::InvalidFeeShares)
        );

        let not_found: ConsensusError =
            ContractFeeShareIdentityNotFoundError::new(id(), Identifier::from([2u8; 32])).into();
        assert_eq!(
            ContractFeeSharesErrorCodeWasm::FeeShareIdentityNotFound as u32,
            not_found.code()
        );
        assert_eq!(
            ConsensusErrorWasm(not_found).contract_fee_shares_error_code(),
            Some(ContractFeeSharesErrorCodeWasm::FeeShareIdentityNotFound)
        );

        assert_eq!(ContractFeeSharesErrorCodeWasm::from_code(10905), None);
        assert_eq!(ContractFeeSharesErrorCodeWasm::from_code(41124), None);
        assert_eq!(ContractFeeSharesErrorCodeWasm::from_code(10912), None);
        assert_eq!(ContractFeeSharesErrorCodeWasm::from_code(41133), None);
    }

    /// The codes of the sale of fee shares, built from the real DPP errors.
    #[test]
    fn should_mirror_the_fee_share_sale_error_codes() {
        use dpp::consensus::basic::contract_moderation::{
            FeeSharePurchaseFromOurselfError, InvalidFeeShareAgreedPriceError,
            InvalidFeeSharePriceError,
        };
        use dpp::consensus::state::contract_moderation::{
            FeeShareOfferInsufficientError, FeeShareOfferNotFoundError,
            FeeSharePurchasePriceTooLowError,
        };

        let other = Identifier::from([2u8; 32]);
        let cases: [(ConsensusError, ContractFeeSharesErrorCodeWasm, u32); 6] = [
            (
                InvalidFeeSharePriceError::new(id(), 5, 0, 9).into(),
                ContractFeeSharesErrorCodeWasm::InvalidFeeSharePrice,
                10909,
            ),
            (
                InvalidFeeShareAgreedPriceError::new(id(), 5, 4, 9).into(),
                ContractFeeSharesErrorCodeWasm::InvalidFeeShareAgreedPrice,
                10910,
            ),
            (
                FeeSharePurchaseFromOurselfError::new(id(), other).into(),
                ContractFeeSharesErrorCodeWasm::FeeSharePurchaseFromOurself,
                10911,
            ),
            (
                FeeShareOfferNotFoundError::new(id(), other).into(),
                ContractFeeSharesErrorCodeWasm::FeeShareOfferNotFound,
                41130,
            ),
            (
                FeeShareOfferInsufficientError::new(id(), other, 1, 2).into(),
                ContractFeeSharesErrorCodeWasm::FeeShareOfferInsufficient,
                41131,
            ),
            (
                FeeSharePurchasePriceTooLowError::new(id(), other, 1, 2).into(),
                ContractFeeSharesErrorCodeWasm::FeeSharePurchasePriceTooLow,
                41132,
            ),
        ];
        for (error, expected, code) in cases {
            assert_eq!(error.code(), code);
            assert_eq!(expected as u32, code);
            assert_eq!(
                ConsensusErrorWasm(error).contract_fee_shares_error_code(),
                Some(expected)
            );
        }
    }

    /// The codes of a transfer of fee shares, built from the real DPP errors.
    #[test]
    fn should_mirror_the_fee_share_transfer_error_codes() {
        use dpp::consensus::basic::contract_moderation::{
            FeeShareTransferToOurselfError, InvalidFeeShareAmountError,
        };
        use dpp::consensus::state::contract_moderation::{
            ContractFeeSharesLockedError, ContractFeeSharesNotDeclaredError,
            FeeShareHoldingInsufficientError, FeeSharesNotReleasedError,
        };

        let other = Identifier::from([2u8; 32]);
        let cases: [(ConsensusError, ContractFeeSharesErrorCodeWasm); 6] = [
            (
                InvalidFeeShareAmountError::new(id(), 0, 1_000_000).into(),
                ContractFeeSharesErrorCodeWasm::InvalidFeeShareAmount,
            ),
            (
                FeeShareTransferToOurselfError::new(id(), other).into(),
                ContractFeeSharesErrorCodeWasm::FeeShareTransferToOurself,
            ),
            (
                ContractFeeSharesNotDeclaredError::new(id()).into(),
                ContractFeeSharesErrorCodeWasm::FeeSharesNotDeclared,
            ),
            (
                FeeShareHoldingInsufficientError::new(id(), other, 1, 2).into(),
                ContractFeeSharesErrorCodeWasm::FeeShareHoldingInsufficient,
            ),
            (
                ContractFeeSharesLockedError::new(id(), 2, 1).into(),
                ContractFeeSharesErrorCodeWasm::FeeSharesLocked,
            ),
            (
                FeeSharesNotReleasedError::new(id(), other, 3, 2, 2).into(),
                ContractFeeSharesErrorCodeWasm::FeeSharesNotReleased,
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(expected as u32, error.code());
            assert_eq!(
                ConsensusErrorWasm(error).contract_fee_shares_error_code(),
                Some(expected)
            );
        }
    }

    /// Built from the real DPP error, for the same reason as the test above.
    #[test]
    fn permission_error_code_mirrors_the_dpp_error() {
        use dpp::consensus::state::document::document_action_not_permitted_error::{
            DocumentActionNotPermittedError, DocumentActionRefusal,
        };

        let error: ConsensusError =
            StateError::DocumentActionNotPermittedError(DocumentActionNotPermittedError::new(
                id(),
                "page".to_string(),
                "replace".to_string(),
                Identifier::from([2u8; 32]),
                DocumentActionRefusal::NotPermitted,
            ))
            .into();

        assert_eq!(
            DocumentPermissionErrorCodeWasm::DocumentActionNotPermitted as u32,
            error.code()
        );
        assert_eq!(
            ConsensusErrorWasm(error).document_permission_error_code(),
            Some(DocumentPermissionErrorCodeWasm::DocumentActionNotPermitted)
        );
        // A neighbouring code is not claimed.
        assert_eq!(DocumentPermissionErrorCodeWasm::from_code(40154), None);
    }

    /// Built from the real DPP error, for the same reason as the test above.
    #[test]
    fn distinct_from_error_code_mirrors_the_dpp_error() {
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::basic::document::DocumentPropertyNotDistinctError;

        let error: ConsensusError =
            BasicError::DocumentPropertyNotDistinctError(DocumentPropertyNotDistinctError::new(
                "delegation".to_string(),
                "delegateId".to_string(),
                "$ownerId".to_string(),
            ))
            .into();

        assert_eq!(
            DocumentDistinctFromErrorCodeWasm::from_code(error.code()),
            Some(DocumentDistinctFromErrorCodeWasm::DocumentPropertyNotDistinct)
        );
        assert_eq!(
            DocumentDistinctFromErrorCodeWasm::DocumentPropertyNotDistinct as u32,
            error.code()
        );
        assert_eq!(
            ConsensusErrorWasm(error).document_distinct_from_error_code(),
            Some(DocumentDistinctFromErrorCodeWasm::DocumentPropertyNotDistinct)
        );
        // A neighbouring code is not claimed.
        assert_eq!(DocumentDistinctFromErrorCodeWasm::from_code(10418), None);
    }

    /// Built from the real DPP error rather than a code literal, like the
    /// immutability test above.
    #[test]
    fn encryption_error_code_mirrors_the_dpp_error() {
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::basic::document::InvalidEncryptedPropertyShapeError;

        let error: ConsensusError = BasicError::InvalidEncryptedPropertyShapeError(
            InvalidEncryptedPropertyShapeError::new(
                "encryptedMessage".to_string(),
                "ecdh-secp256k1-aes256-cbc".to_string(),
                47,
                32,
                16,
            ),
        )
        .into();

        assert_eq!(
            DocumentEncryptionErrorCodeWasm::from_code(error.code()),
            Some(DocumentEncryptionErrorCodeWasm::InvalidEncryptedPropertyShape)
        );
        assert_eq!(
            DocumentEncryptionErrorCodeWasm::InvalidEncryptedPropertyShape as u32,
            error.code()
        );
        assert_eq!(
            ConsensusErrorWasm(error).document_encryption_error_code(),
            Some(DocumentEncryptionErrorCodeWasm::InvalidEncryptedPropertyShape)
        );
        // A neighbouring code is not claimed.
        assert_eq!(DocumentEncryptionErrorCodeWasm::from_code(10419), None);
    }

    /// Built from the real DPP error rather than a code literal, like the
    /// encryption test above.
    #[test]
    fn should_mirror_the_dpp_error_in_the_max_bytes_error_code() {
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::basic::document::DocumentPropertyMaxBytesExceededError;

        let error = ConsensusError::from(BasicError::DocumentPropertyMaxBytesExceededError(
            DocumentPropertyMaxBytesExceededError::new("description".to_string(), 4098, 4096),
        ));

        assert_eq!(
            DocumentMaxBytesErrorCodeWasm::MaxBytesExceeded as u32,
            error.code()
        );
        assert_eq!(
            ConsensusErrorWasm(error).document_max_bytes_error_code(),
            Some(DocumentMaxBytesErrorCodeWasm::MaxBytesExceeded)
        );
        // A neighbouring code is not claimed.
        assert_eq!(DocumentMaxBytesErrorCodeWasm::from_code(10420), None);
    }

    /// Built from the real DPP error rather than a code literal, like the
    /// encryption test above.
    #[test]
    fn should_mirror_the_dpp_property_constraint_error_code() {
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::basic::document::{
            DocumentPropertyConstraintViolatedError, PropertyConstraintViolation,
        };

        let error: ConsensusError = BasicError::DocumentPropertyConstraintViolatedError(
            DocumentPropertyConstraintViolatedError::new(
                "order".to_string(),
                "depositCoversOrder".to_string(),
                PropertyConstraintViolation::NotMet,
            ),
        )
        .into();

        assert_eq!(
            DocumentPropertyConstraintErrorCodeWasm::from_code(error.code()),
            Some(DocumentPropertyConstraintErrorCodeWasm::DocumentPropertyConstraintViolated)
        );
        assert_eq!(
            DocumentPropertyConstraintErrorCodeWasm::DocumentPropertyConstraintViolated as u32,
            error.code()
        );
        assert_eq!(
            ConsensusErrorWasm(error).document_property_constraint_error_code(),
            Some(DocumentPropertyConstraintErrorCodeWasm::DocumentPropertyConstraintViolated)
        );
        // A neighbouring code is not claimed.
        assert_eq!(
            DocumentPropertyConstraintErrorCodeWasm::from_code(10420),
            None
        );
    }

    /// Built from the real DPP error rather than a code literal, like the
    /// encryption test above.
    #[test]
    fn should_mirror_the_dpp_generated_from_error_code() {
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::basic::document::{
            DocumentGeneratedPropertiesTooLargeError, DocumentPropertyNotGeneratedError,
            RandomDrawWorkExceededError,
        };

        let error: ConsensusError =
            BasicError::DocumentPropertyNotGeneratedError(DocumentPropertyNotGeneratedError::new(
                "domain".to_string(),
                "normalizedLabel".to_string(),
                "sys.stringTransformations.homographSafeASCII".to_string(),
                vec!["label".to_string()],
            ))
            .into();

        assert_eq!(
            DocumentGeneratedFromErrorCodeWasm::from_code(error.code()),
            Some(DocumentGeneratedFromErrorCodeWasm::DocumentPropertyNotGenerated)
        );
        assert_eq!(
            DocumentGeneratedFromErrorCodeWasm::DocumentPropertyNotGenerated as u32,
            error.code()
        );
        assert_eq!(
            ConsensusErrorWasm(error).document_generated_from_error_code(),
            Some(DocumentGeneratedFromErrorCodeWasm::DocumentPropertyNotGenerated)
        );
        // A neighbouring code is not claimed.
        assert_eq!(DocumentGeneratedFromErrorCodeWasm::from_code(10423), None);

        let too_large: ConsensusError = BasicError::DocumentGeneratedPropertiesTooLargeError(
            DocumentGeneratedPropertiesTooLargeError::new(
                "note".to_string(),
                "lowerBody".to_string(),
                65_535,
            ),
        )
        .into();
        assert_eq!(
            DocumentGeneratedFromErrorCodeWasm::DocumentGeneratedPropertiesTooLarge as u32,
            too_large.code()
        );
        assert_eq!(
            ConsensusErrorWasm(too_large).document_generated_from_error_code(),
            Some(DocumentGeneratedFromErrorCodeWasm::DocumentGeneratedPropertiesTooLarge)
        );

        let too_much_work: ConsensusError =
            BasicError::RandomDrawWorkExceededError(RandomDrawWorkExceededError::new(160, 128))
                .into();
        assert_eq!(
            DocumentGeneratedFromErrorCodeWasm::RandomDrawWorkExceeded as u32,
            too_much_work.code()
        );
        assert_eq!(
            ConsensusErrorWasm(too_much_work).document_generated_from_error_code(),
            Some(DocumentGeneratedFromErrorCodeWasm::RandomDrawWorkExceeded)
        );
    }

    /// The six reference-validation errors, paired with the JS enum variant
    /// each is advertised to be.
    ///
    /// Deliberately built from the real DPP errors rather than from code
    /// literals: the codes come back through [`ErrorWithCode`], which is the
    /// source of truth the JS enum claims to mirror. Asserting against
    /// literals would keep passing if two names were consistently assigned
    /// each other's protocol code.
    fn cases() -> Vec<(ConsensusError, DocumentReferenceErrorCodeWasm)> {
        vec![
            (
                StateError::ReferencedEntityNotFoundError(ReferencedEntityNotFoundError::new(
                    id(),
                    DocumentPropertyReferenceTarget::Identity,
                    "author".to_string(),
                ))
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedEntityNotFound,
            ),
            (
                StateError::ReferencedContractRequirementNotMetError(
                    ReferencedContractRequirementNotMetError::new(
                        id(),
                        "moderation".to_string(),
                        "elected".to_string(),
                        "targetContractId".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedContractRequirementNotMet,
            ),
            (
                StateError::ReferencedIdentityKeyRequirementNotMetError(
                    ReferencedIdentityKeyRequirementNotMetError::new(
                        "joinRequest".to_string(),
                        "recipientId".to_string(),
                        id(),
                        3,
                        "purpose".to_string(),
                        "decryption".to_string(),
                        "encryption".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedIdentityKeyRequirementNotMet,
            ),
            (
                StateError::ReferencedDocumentLookupInvalidError(
                    ReferencedDocumentLookupInvalidError::new(
                        "electedCharter.members".to_string(),
                        "bySubmittedCharter".to_string(),
                        "is not unique".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentLookupInvalid,
            ),
            (
                StateError::ReferencedDocumentListInvalidError(
                    ReferencedDocumentListInvalidError::new(
                        "resignation.memberId".to_string(),
                        "members".to_string(),
                        "is not a typed array of identifiers".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentListInvalid,
            ),
            (
                StateError::ReferencedDocumentTypeNotFoundError(
                    ReferencedDocumentTypeNotFoundError::new(
                        id(),
                        "note".to_string(),
                        "parentNoteId".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentTypeNotFound,
            ),
            (
                StateError::ReferencedDocumentTypeDeletableError(
                    ReferencedDocumentTypeDeletableError::new(
                        id(),
                        "note".to_string(),
                        "parentNoteId".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentTypeDeletable,
            ),
            (
                StateError::ReferencedIdentityKeyNotFoundError(
                    ReferencedIdentityKeyNotFoundError::new(id(), 3, "signerKey".to_string()),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedIdentityKeyNotFound,
            ),
            (
                StateError::ReferencedIdentityKeyDisabledError(
                    ReferencedIdentityKeyDisabledError::new(id(), 3, "signerKey".to_string()),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedIdentityKeyDisabled,
            ),
            (
                StateError::ReferencedKeyIdPropertyInvalidError(
                    ReferencedKeyIdPropertyInvalidError::new(
                        "signerKeyId".to_string(),
                        "signerKey".to_string(),
                        "not an integer".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedKeyIdPropertyInvalid,
            ),
            (
                StateError::ReferencedDocumentRequirementNotMetError(
                    ReferencedDocumentRequirementNotMetError::new(
                        id(),
                        "minimumAgeBlocks".to_string(),
                        "1".to_string(),
                        "preorderSalt".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentRequirementNotMet,
            ),
            (
                StateError::ReferencedDocumentTypeNotModeratedError(
                    ReferencedDocumentTypeNotModeratedError::new(
                        id(),
                        "post".to_string(),
                        "replyTo".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentTypeNotModerated,
            ),
            (
                StateError::ReferencedDocumentTypeModeratedError(
                    ReferencedDocumentTypeModeratedError::new(
                        id(),
                        "post".to_string(),
                        "replyTo".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentTypeModerated,
            ),
            (
                StateError::ReferencedDocumentRemovedError(ReferencedDocumentRemovedError::new(
                    id(),
                    "replyTo".to_string(),
                    "threadId".to_string(),
                ))
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentRemoved,
            ),
            (
                StateError::ReferencedDocumentTypeIndexOnlyError(
                    ReferencedDocumentTypeIndexOnlyError::new(
                        id(),
                        "like".to_string(),
                        "likeId".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentTypeIndexOnly,
            ),
            (
                StateError::ReferencedDocumentTypePrivateError(
                    ReferencedDocumentTypePrivateError::new(
                        id(),
                        "privateContactRequest".to_string(),
                        "requestId".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentTypePrivate,
            ),
            (
                StateError::ReferencedDocumentTypeRequirementNotMetError(
                    ReferencedDocumentTypeRequirementNotMetError::new(
                        id(),
                        "post".to_string(),
                        "descriptionId".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentTypeRequirementNotMet,
            ),
            (
                StateError::ReferencedDocumentRuleReadInvalidError(
                    ReferencedDocumentRuleReadInvalidError::new(
                        "vote".to_string(),
                        "castBeforeTheEnd".to_string(),
                        "pollId".to_string(),
                        "endsAt is a string".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentRuleReadInvalid,
            ),
            (
                StateError::ReferencedDocumentPrecededError(ReferencedDocumentPrecededError::new(
                    id(),
                    Identifier::from([2u8; 32]),
                    "nameHash".to_string(),
                    "$creatorId".to_string(),
                ))
                .into(),
                DocumentReferenceErrorCodeWasm::ReferencedDocumentPreceded,
            ),
            (
                StateError::DocumentReferencesTooManyContractsError(
                    DocumentReferencesTooManyContractsError::new(
                        "list".to_string(),
                        "contracts[16]".to_string(),
                        16,
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::DocumentReferencesTooManyContracts,
            ),
            (
                BasicError::DocumentReferencePreimageInvalidError(
                    DocumentReferencePreimageInvalidError::new(
                        "domain".to_string(),
                        "preorderSalt".to_string(),
                        "parentDomainName".to_string(),
                        "the value is absent".to_string(),
                    ),
                )
                .into(),
                DocumentReferenceErrorCodeWasm::DocumentReferencePreimageInvalid,
            ),
        ]
    }

    /// Every JS enum variant must carry the code DPP actually emits for the
    /// error it names. This is the assertion that makes the enum a mirror of
    /// the protocol rather than a second, independent list of numbers.
    #[test]
    fn each_variant_carries_the_code_dpp_emits_for_that_error() {
        for (error, expected) in cases() {
            let canonical = error.code();

            assert_eq!(
                expected as u32, canonical,
                "{expected:?} is advertised for an error DPP codes as {canonical}"
            );
            assert_eq!(
                DocumentReferenceErrorCodeWasm::from_code(canonical),
                Some(expected),
                "code {canonical} should resolve back to {expected:?}"
            );
        }
    }

    /// A `ConsensusError` crossing to JS reports the same code, so
    /// `error.code` and the enum are comparable without a message regex.
    #[test]
    fn the_wasm_getter_reports_the_canonical_code() {
        for (error, expected) in cases() {
            let canonical = error.code();
            let wrapped = ConsensusErrorWasm(error);

            assert_eq!(wrapped.code(), canonical);
            assert_eq!(wrapped.document_reference_error_code(), Some(expected));
        }
    }

    /// The six codes are distinct — a copy-paste that gave two variants the
    /// same discriminant would otherwise slip past the pairwise checks.
    #[test]
    fn the_reference_codes_are_distinct() {
        let mut codes: Vec<u32> = cases().into_iter().map(|(error, _)| error.code()).collect();
        let total = codes.len();
        codes.sort_unstable();
        codes.dedup();

        assert_eq!(codes.len(), total, "reference error codes must be distinct");
    }

    #[test]
    fn codes_outside_the_reference_range_are_not_claimed() {
        for code in [40119, 40126, 40139, 0, 40200] {
            assert_eq!(DocumentReferenceErrorCodeWasm::from_code(code), None);
        }
    }
}
