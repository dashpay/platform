//! What a guest may ask of the host.
//!
//! A request names contracts, document types, buckets and tokens, never a storage path. The host
//! runs it through the rules every transaction goes through, in the state this call has built so
//! far. A read that finds nothing, and randomness that is not ready, are answers. Everything the
//! host refuses ends the whole outer invocation.

use crate::context::{Amount, Asset, Context, Right};
use crate::manifest::{Capability, Manifest};
use crate::value::{Document, Properties, Value};
use crate::{Bucket, Id};
use alloc::string::String;
use alloc::vec::Vec;
use bincode::{Decode, DecodeUntrusted, Encode};

/// A compressed point of the group G1 of BLS12-381.
pub type G1Point = [u8; 48];
/// A compressed point of the group G2 of BLS12-381.
pub type G2Point = [u8; 96];

/// One request to the host.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
pub enum HostRequest {
    /// Who called, with what, in which block. Answered with [`HostResponse::Context`].
    Context,
    /// Calls a function of another module of the same version, with the authority and the
    /// budget of this call. Answered with [`HostResponse::Returned`].
    CallModule {
        /// The module.
        module: String,
        /// Its function.
        export: String,
        /// The encoded arguments.
        arguments: Vec<u8>,
    },
    /// Calls the latest version of another contract. Answered with [`HostResponse::Returned`].
    CallContract(ContractCall),
    /// Reads one document. Answered with [`HostResponse::Document`].
    GetDocument {
        /// The contract, or this one.
        contract_id: Option<Id>,
        /// The document type.
        document_type: String,
        /// The document.
        id: Id,
    },
    /// Runs one document query. Answered with [`HostResponse::Documents`] or
    /// [`HostResponse::Groups`].
    QueryDocuments(DocumentQuery),
    /// Creates a document this contract owns. Answered with [`HostResponse::Id`].
    CreateDocument {
        /// The document type.
        document_type: String,
        /// Its properties.
        properties: Properties,
        /// Who pays for its storage.
        storage_payer: StoragePayer,
    },
    /// Replaces the properties of a document. Answered with [`HostResponse::Done`].
    ReplaceDocument {
        /// The document type.
        document_type: String,
        /// The document.
        id: Id,
        /// The revision the new properties were made from. The document has to have it still.
        /// Without one, they replace whatever is stored.
        revision: Option<u64>,
        /// All of its new properties.
        properties: Properties,
        /// Who pays for its storage from now on. If somebody else did, they are refunded.
        storage_payer: StoragePayer,
    },
    /// Deletes a document. Answered with [`HostResponse::Done`].
    DeleteDocument {
        /// The document type.
        document_type: String,
        /// The document.
        id: Id,
    },
    /// Gives a document this contract owns to an identity. Answered with
    /// [`HostResponse::Done`].
    TransferDocument {
        /// The document type.
        document_type: String,
        /// The document.
        id: Id,
        /// The new owner.
        recipient: Id,
        /// Who pays for its storage from now on. If somebody else did, they are refunded.
        storage_payer: StoragePayer,
    },
    /// Reads how much of an asset a bucket of a contract holds. Answered with
    /// [`HostResponse::Balance`].
    BucketBalance {
        /// The contract, or this one.
        contract_id: Option<Id>,
        /// The bucket.
        bucket: Bucket,
        /// The asset.
        asset: Asset,
    },
    /// Reads how much of an asset an identity holds. Answered with [`HostResponse::Balance`].
    IdentityBalance {
        /// The identity.
        identity_id: Id,
        /// The asset.
        asset: Asset,
    },
    /// Pays an asset out of a bucket of this contract, to one recipient or to many. Answered with
    /// [`HostResponse::Done`].
    Pay {
        /// The bucket.
        bucket: Bucket,
        /// The asset.
        asset: Asset,
        /// Who receives how much of it.
        payments: Vec<Payment>,
    },
    /// Moves an asset from the signer to a bucket of this contract, within a delegated right.
    /// Answered with [`HostResponse::Done`].
    Pull {
        /// The bucket.
        bucket: Bucket,
        /// What is moved.
        amount: Amount,
    },
    /// Acts as the issuer of a token of this contract. Answered with [`HostResponse::Done`].
    IssueToken {
        /// The position of the token in the contract.
        position: u16,
        /// The action.
        action: TokenAction,
    },
    /// Reads the supply of a token. Answered with [`HostResponse::Supply`].
    TokenSupply {
        /// The token.
        token_id: Id,
    },
    /// Reads whether what an identity holds of a token is frozen by its issuer. Answered with
    /// [`HostResponse::Flag`].
    TokenFrozen {
        /// The token.
        token_id: Id,
        /// The identity.
        identity_id: Id,
    },
    /// Reads whether a token is paused by its issuer. Answered with [`HostResponse::Flag`].
    TokenPaused {
        /// The token.
        token_id: Id,
    },
    /// Reads whether an identity holds a native role of a contract, or belongs to a group.
    /// Answered with [`HostResponse::Flag`].
    HoldsRole {
        /// The contract, or this one.
        contract_id: Option<Id>,
        /// The role.
        role: String,
        /// The identity.
        identity_id: Id,
    },
    /// Schedules a call. Answered with [`HostResponse::Id`], the job's.
    ScheduleJob(JobRequest),
    /// Cancels a job of this contract. Answered with [`HostResponse::Flag`], whether it existed.
    CancelJob {
        /// The job.
        job_id: Id,
    },
    /// Asks for a random value no participant can predict or choose. Answered with
    /// [`HostResponse::Id`], which names the request.
    RequestRandomness {
        /// Separates the requests of one contract.
        domain: Vec<u8>,
    },
    /// Reads the outcome of a randomness request. Answered with [`HostResponse::Randomness`].
    GetRandomness {
        /// The request.
        request_id: Id,
    },
    /// Hashes bytes. Answered with [`HostResponse::Id`].
    Hash {
        /// The function.
        function: HashFunction,
        /// The bytes.
        data: Vec<u8>,
    },
    /// Freezes or unfreezes this contract. While it is frozen, only the methods its manifest
    /// marks for that can be called. Answered with [`HostResponse::Done`].
    SetFrozen {
        /// Whether it is frozen.
        frozen: bool,
    },
    /// Approves the manifest of the next version, for a contract whose update policy asks for
    /// it. Answered with [`HostResponse::Done`].
    ApproveUpdate {
        /// The hash of the approved manifest, or none to withdraw an approval.
        manifest_hash: Option<Id>,
    },
    /// Deletes a receipt of this contract. Answered with [`HostResponse::Flag`], whether it
    /// existed.
    DeleteReceipt {
        /// The receipt.
        receipt_id: Id,
    },
    /// Publishes a message that whoever follows the headers of the chain can check, without the
    /// state of Platform. It counts if the call succeeds. A scheduled call cannot publish.
    /// Answered with [`HostResponse::Done`].
    PublishMessage {
        /// The message.
        message: Vec<u8>,
    },
    /// Computes on the curve BLS12-381.
    Bls12381(Bls12381Operation),
}

impl HostRequest {
    /// Whether a version with this manifest declares what it needs to ask this.
    pub fn is_declared_by(&self, manifest: &Manifest) -> bool {
        let holds = |asset: &Asset| {
            manifest.declares(match asset {
                Asset::Credits => Capability::Credits,
                Asset::Token(_) => Capability::Tokens,
            })
        };
        match self {
            HostRequest::Context
            | HostRequest::CallModule { .. }
            | HostRequest::Hash { .. }
            | HostRequest::Bls12381(_)
            | HostRequest::ApproveUpdate { .. }
            | HostRequest::DeleteReceipt { .. } => true,
            HostRequest::CallContract(call) => {
                manifest.declares(Capability::CallContracts)
                    && call.deposits.iter().all(|deposit| holds(&deposit.asset))
            }
            HostRequest::GetDocument { .. } | HostRequest::QueryDocuments(_) => {
                manifest.declares(Capability::ReadDocuments)
            }
            HostRequest::CreateDocument { storage_payer, .. }
            | HostRequest::ReplaceDocument { storage_payer, .. }
            | HostRequest::TransferDocument { storage_payer, .. } => {
                manifest.declares(Capability::WriteDocuments)
                    && (*storage_payer == StoragePayer::Call || holds(&Asset::Credits))
            }
            HostRequest::DeleteDocument { .. } => manifest.declares(Capability::WriteDocuments),
            HostRequest::BucketBalance { asset, .. }
            | HostRequest::IdentityBalance { asset, .. }
            | HostRequest::Pay { asset, .. } => holds(asset),
            HostRequest::Pull { amount, .. } => holds(&amount.asset),
            HostRequest::IssueToken { .. } => manifest.declares(Capability::IssueTokens),
            HostRequest::TokenSupply { .. }
            | HostRequest::TokenFrozen { .. }
            | HostRequest::TokenPaused { .. } => {
                manifest.declares(Capability::Tokens) || manifest.declares(Capability::IssueTokens)
            }
            HostRequest::HoldsRole { .. } => manifest.declares(Capability::ReadPermissions),
            HostRequest::ScheduleJob(_) | HostRequest::CancelJob { .. } => {
                manifest.declares(Capability::Jobs)
            }
            HostRequest::RequestRandomness { .. } | HostRequest::GetRandomness { .. } => {
                manifest.declares(Capability::Randomness)
            }
            HostRequest::SetFrozen { .. } => manifest.declares(Capability::Freeze),
            HostRequest::PublishMessage { .. } => manifest.declares(Capability::PublishMessages),
        }
    }

    /// Whether this changes the state, runs other code or relies on state that later blocks
    /// add.
    pub fn writes(&self) -> bool {
        match self {
            HostRequest::Context
            | HostRequest::CallModule { .. }
            | HostRequest::GetDocument { .. }
            | HostRequest::QueryDocuments(_)
            | HostRequest::BucketBalance { .. }
            | HostRequest::IdentityBalance { .. }
            | HostRequest::TokenSupply { .. }
            | HostRequest::TokenFrozen { .. }
            | HostRequest::TokenPaused { .. }
            | HostRequest::HoldsRole { .. }
            | HostRequest::GetRandomness { .. }
            | HostRequest::Hash { .. }
            | HostRequest::Bls12381(_) => false,
            HostRequest::CallContract(_)
            | HostRequest::CreateDocument { .. }
            | HostRequest::ReplaceDocument { .. }
            | HostRequest::DeleteDocument { .. }
            | HostRequest::TransferDocument { .. }
            | HostRequest::Pay { .. }
            | HostRequest::Pull { .. }
            | HostRequest::IssueToken { .. }
            | HostRequest::ScheduleJob(_)
            | HostRequest::CancelJob { .. }
            | HostRequest::RequestRandomness { .. }
            | HostRequest::SetFrozen { .. }
            | HostRequest::ApproveUpdate { .. }
            | HostRequest::DeleteReceipt { .. }
            | HostRequest::PublishMessage { .. } => true,
        }
    }
}

/// Who pays for the storage a write takes, and is refunded once it is free again. The work of the
/// write is always paid by the call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum StoragePayer {
    /// Whoever pays for the call: the signer, or the contract that scheduled it.
    #[default]
    Call,
    /// The contract that writes, out of its bucket [`MAIN_BUCKET`](crate::MAIN_BUCKET). The call
    /// fails if that holds too little. It takes [`Capability::Credits`] as well.
    Contract,
}

/// The answer to a [`HostRequest`].
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
pub enum HostResponse {
    /// It is done.
    Done,
    /// Yes or no.
    Flag(bool),
    /// An id.
    Id(Id),
    /// How much a bucket or an identity holds.
    Balance(u64),
    /// A token's supply.
    Supply(u64),
    /// The call's context.
    Context(Context),
    /// The bytes a call returned.
    Returned(Vec<u8>),
    /// A document, if it exists.
    Document(Option<Document>),
    /// Documents, in the order asked for.
    Documents(Vec<Document>),
    /// The groups of an aggregate, in the order of their keys or of their ranking.
    Groups(Vec<Group>),
    /// The state of a randomness request.
    Randomness(Randomness),
    /// A compressed point.
    Point(Vec<u8>),
}

/// A call to another contract.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
pub struct ContractCall {
    /// The contract.
    pub contract_id: Id,
    /// Its method.
    pub method: String,
    /// The encoded arguments.
    pub arguments: Vec<u8>,
    /// The bucket of this contract the deposits come from.
    pub bucket: Bucket,
    /// What is deposited with the call.
    pub deposits: Vec<Amount>,
    /// The part of this call's rights that is passed on.
    pub rights: Vec<Right>,
}

/// Who receives a payment.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub enum Recipient {
    /// An identity.
    Identity(Id),
    /// A bucket of a contract that takes the asset in.
    Contract {
        /// The contract.
        contract_id: Id,
        /// The bucket.
        bucket: Bucket,
    },
}

/// One recipient's part of a payment.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub struct Payment {
    /// Who receives it.
    pub recipient: Recipient,
    /// How much.
    pub amount: u64,
}

/// What the issuer of a token does.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum TokenAction {
    /// Creates new units.
    Mint {
        /// Who receives them.
        recipient: Recipient,
        /// How many.
        amount: u64,
    },
    /// Destroys units a bucket of this contract holds.
    Burn {
        /// The bucket.
        bucket: Bucket,
        /// How many.
        amount: u64,
    },
    /// Freezes or unfreezes the units an identity holds.
    SetFrozen {
        /// The identity.
        identity_id: Id,
        /// Whether they are frozen.
        frozen: bool,
    },
    /// Destroys the units a frozen identity holds.
    DestroyFrozen {
        /// The identity.
        identity_id: Id,
    },
    /// Stops everything holders do with the token, or lets it go on.
    SetPaused {
        /// Whether it is stopped.
        paused: bool,
    },
    /// Sets the price at which anybody can buy new units. The credits go to the owner of the
    /// contract.
    SetPrice {
        /// The price. Without one the token is not for sale.
        price: Option<TokenPrice>,
    },
    /// Changes the configuration of the token.
    Configure(TokenConfigurationChange),
}

/// What new units of a token cost.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum TokenPrice {
    /// The credits for each unit.
    PerUnit(u64),
    /// The credits for each unit, by how many units are bought at once. Nobody can buy fewer than
    /// the smallest number.
    ByAmount(Vec<(u64, u64)>),
}

/// One change of the configuration of a token.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum TokenConfigurationChange {
    /// The most units there can be, or no limit.
    MaxSupply(Option<u64>),
    /// Who receives new units unless whoever mints them says so.
    MintDestination(Option<Id>),
    /// Whether whoever mints may choose who receives the units.
    MintToAnybody(bool),
    /// The group that `MainGroup` stands for.
    MainGroup(Option<u16>),
    /// How many notes the shielded pool of the token has to hold before units can leave it.
    MinimumPoolNotes(u64),
    /// Who has a power over the token.
    Holder {
        /// The power.
        power: TokenPower,
        /// Who has it.
        holder: PowerHolder,
    },
    /// Who decides who has a power over the token.
    Admin {
        /// The power.
        power: TokenPower,
        /// Who decides.
        holder: PowerHolder,
    },
}

/// A power over a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum TokenPower {
    /// To create units.
    Mint,
    /// To destroy its own units.
    Burn,
    /// To freeze an identity.
    Freeze,
    /// To unfreeze an identity.
    Unfreeze,
    /// To destroy the units of a frozen identity.
    DestroyFrozen,
    /// To pause the token.
    Pause,
    /// To change the most units there can be.
    MaxSupply,
    /// To change who receives new units.
    MintDestination,
    /// To change whether whoever mints may choose who receives the units.
    MintToAnybody,
    /// To change the names and the decimals of the token.
    Conventions,
    /// To change how units are given out over time.
    Distribution,
    /// To change how the token can be traded.
    TradeMode,
    /// To change how many notes the shielded pool has to hold.
    MinimumPoolNotes,
}

/// Who has a power over a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum PowerHolder {
    /// Nobody.
    Nobody,
    /// The owner of the contract.
    ContractOwner,
    /// An identity, or this contract by its id.
    Identity(Id),
    /// The main group of the token.
    MainGroup,
    /// A group of the contract.
    Group(u16),
}

/// A hash function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum HashFunction {
    /// SHA-256.
    Sha256,
    /// BLAKE3.
    Blake3,
}

/// An operation on the curve BLS12-381. A point that is not in its subgroup, or that is the point
/// at infinity, is refused.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum Bls12381Operation {
    /// Adds points of G1, at least one. The sum can be the point at infinity. Answered with
    /// [`HostResponse::Point`].
    SumG1 {
        /// The points.
        points: Vec<G1Point>,
    },
    /// Hashes a message to G2 as the suite `BLS12381G2_XMD:SHA-256_SSWU_RO_` of RFC 9380 does.
    /// Answered with [`HostResponse::Point`].
    HashToG2 {
        /// The message.
        message: Vec<u8>,
        /// Separates the uses of the hash, in at most 255 bytes.
        domain: Vec<u8>,
    },
    /// Whether the product of pairings is one, as that of no pairs is. Answered with [`HostResponse::Flag`].
    CheckPairing {
        /// The points whose pairings are multiplied.
        pairs: Vec<(G1Point, G2Point)>,
    },
}

/// The state of a randomness request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum Randomness {
    /// The value is not final.
    NotReady,
    /// The value.
    Ready(Id),
}

/// A document query, in the terms of Platform's own.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
pub struct DocumentQuery {
    /// The contract, or this one.
    pub contract_id: Option<Id>,
    /// The document type.
    pub document_type: String,
    /// What is read.
    pub select: Select,
    /// The conditions, all of which hold.
    pub conditions: Vec<Condition>,
    /// The window documents lie in, of an index that keeps them in windows.
    pub window: Option<Window>,
    /// The properties an aggregate is grouped by.
    pub group_by: Vec<String>,
    /// What the aggregate of a group has to be. Needs an index that ranks by it.
    pub having: Option<Having>,
    /// The order. Groups are ranked by naming [`COUNT_ORDER`], or the property that is summed or
    /// averaged, which needs an index that ranks by it.
    pub order_by: Vec<Order>,
    /// The most documents or groups returned. The host caps it. A ranking needs one.
    pub limit: Option<u16>,
    /// How many groups of a ranking are left out before the first one returned.
    pub offset: Option<u32>,
    /// Where a page of documents starts.
    pub start: Option<Start>,
}

/// What a ranking by the number of documents is ordered by.
pub const COUNT_ORDER: &str = "$count";

/// What the average in a [`Group`] is multiplied by.
pub const AVERAGE_SCALE: i128 = 10_000_000_000_000_000_000;

/// One window of a property, of an index that keeps its documents in windows of it.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub struct Window {
    /// The property.
    pub property: String,
    /// Which window.
    pub selection: WindowSelection,
    /// The grid of the index. Only needed when the property has several.
    pub grid: Option<WindowGrid>,
}

/// Which of the windows of a grid is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum WindowSelection {
    /// The window of time that started last.
    Newest,
    /// The window of time that started first, of those the block lies in.
    Oldest,
    /// The window of time that starts at this millisecond.
    StartingAt(u64),
    /// The window of integers that starts at this one.
    StartingFrom(i128),
}

/// The windows of an index, as the contract declares them: in seconds for a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub struct WindowGrid {
    /// The length of a window.
    pub range: u64,
    /// The distance between the starts of two windows.
    pub step: u64,
    /// Where the first one starts.
    pub phase: u64,
}

/// What the aggregate of a group is compared with.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
pub struct Having {
    /// The comparison: an equality, an inequality or one of the `Between` operators.
    pub operator: Operator,
    /// The value, or the list of two for a `Between` operator. An average is compared as it is,
    /// not multiplied by [`AVERAGE_SCALE`].
    pub value: Value,
}

/// What a query reads.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum Select {
    /// The documents.
    Documents,
    /// How many there are.
    Count,
    /// The sum of a property.
    Sum(String),
    /// The count and the sum of a property.
    CountAndSum(String),
    /// The average of a property, of groups that are ranked by it or bounded by it. Any other
    /// average is a sum over a count.
    Average(String),
}

/// A condition on a property.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
pub struct Condition {
    /// The property.
    pub property: String,
    /// The comparison.
    pub operator: Operator,
    /// What it is compared with: a list for `In`, `ContainsAny` and the `Between` operators.
    pub value: Value,
}

/// A comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum Operator {
    /// Equal.
    Equal,
    /// Greater than.
    GreaterThan,
    /// Greater than or equal.
    GreaterThanOrEqual,
    /// Less than.
    LessThan,
    /// Less than or equal.
    LessThanOrEqual,
    /// Between two values, both included.
    Between,
    /// Between two values, both excluded.
    BetweenExcludeBounds,
    /// Between two values, the first excluded.
    BetweenExcludeLeft,
    /// Between two values, the second excluded.
    BetweenExcludeRight,
    /// One of a list.
    In,
    /// Starts with a string.
    StartsWith,
    /// A list that contains the value.
    Contains,
    /// A list that contains one of the values of a list.
    ContainsAny,
}

/// The order by one property.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub struct Order {
    /// The property.
    pub property: String,
    /// Whether it ascends.
    pub ascending: bool,
}

/// Where a page of a query starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum Start {
    /// At this document.
    At(Id),
    /// After this document.
    After(Id),
}

/// One group of an aggregate.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
pub struct Group {
    /// The values of the properties it is grouped by. Empty for a total.
    pub key: Vec<Value>,
    /// How many documents it holds, when asked for.
    pub count: Option<u64>,
    /// The sum over them, when asked for.
    pub sum: Option<i128>,
    /// The average over them times [`AVERAGE_SCALE`], rounded down, when asked for.
    pub average: Option<i128>,
}

/// A call to run later.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
pub struct JobRequest {
    /// The contract to call, or this one. Its latest version is called when the job runs.
    pub contract_id: Option<Id>,
    /// Its method.
    pub method: String,
    /// The encoded arguments.
    pub arguments: Vec<u8>,
    /// When it first runs, in milliseconds of block time.
    pub first_run_ms: u64,
    /// How long after each due time it runs again. None runs it once.
    pub period_ms: Option<u64>,
    /// The bucket of this contract that pays for each run.
    pub payer_bucket: Bucket,
    /// The most credits one run may cost.
    pub max_fee: u64,
    /// What happens when a run fails.
    pub on_failure: OnFailure,
    /// The identity that may cancel it, beside the contract itself.
    pub cancel_authority: Option<Id>,
}

/// What happens to a job whose run failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(rename_all = "camelCase", rename_all_fields = "camelCase")
)]
pub enum OnFailure {
    /// The job is removed.
    Drop,
    /// This run is given up.
    Skip,
    /// The run is tried again.
    Retry {
        /// How many times it runs at most, the first included.
        attempts: u8,
        /// How long after a failure it is tried again, in milliseconds.
        interval_ms: u64,
        /// What happens after the last attempt.
        then: AfterRetries,
    },
}

/// What happens to a job whose last attempt failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(rename_all = "camelCase", rename_all_fields = "camelCase")
)]
pub enum AfterRetries {
    /// The job is removed.
    Drop,
    /// This run is given up.
    Skip,
}
