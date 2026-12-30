use crate::address_funds::PlatformAddress;
use crate::asset_lock::StoredAssetLockInfo;
use crate::balances::credits::TokenAmount;
use crate::data_contract::config::fee_shares::{
    ContractFeeShareClaimState, ContractFeeShareOfferState, ContractFeeSharePurchaseState,
    ContractFeeShareTransferState,
};
use crate::data_contract::config::moderation::{
    ContractDocumentRemoval, ContractModerationListStatuses,
};
use crate::data_contract::document_type::action_fees::{ContractFeePot, ContractFeePotLastClaim};
use crate::data_contract::group::GroupSumPower;
use crate::data_contract::DataContract;
use crate::document::Document;
use crate::fee::Credits;
use crate::group::group_action_status::GroupActionStatus;
use crate::identity::{Identity, PartialIdentity};
use crate::prelude::AddressNonce;
#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
use crate::serialization::JsonConvertible;
#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
use crate::serialization::ValueConvertible;
use crate::smart_contract::outcome::SmartContractActionOutcome;
use crate::tokens::info::IdentityTokenInfo;
use crate::tokens::status::TokenStatus;
use crate::tokens::token_pricing_schedule::TokenPricingSchedule;
use crate::voting::votes::Vote;
use platform_value::Identifier;
use std::collections::BTreeMap;

mod batch;
pub use batch::*;

#[derive(Debug, Clone, PartialEq, strum::Display, derive_more::TryInto)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(serde::Serialize, serde::Deserialize)
)]
pub enum StateTransitionProofResult {
    VerifiedDataContract(DataContract),
    /// Returned by an `IdentityCreate` from a producer that proves every key the identity
    /// holds (before protocol version 16): the identity, whose keys the verifier checks are
    /// exactly the transition's. A producer whose proof names the keys the transition creates
    /// returns `VerifiedCreatedIdentity`.
    VerifiedIdentity(Identity),
    VerifiedTokenBalanceAbsence(Identifier),
    // `TokenAmount`/`Credits` (u64) live in tuple variants / nested containers
    // that `#[json_safe_fields]` can't reach; apply the JS-safe helpers directly
    // so values above `MAX_SAFE_INTEGER` serialize as strings in human-readable
    // JSON. (`AddressNonce`/`GroupSumPower` are `u32` → already JS-safe; the
    // `Vec<u8>` nullifiers are arrays of bytes < 256 → no precision concern.)
    VerifiedTokenBalance(
        Identifier,
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "crate::serialization::json_safe_u64")
        )]
        TokenAmount,
    ),
    VerifiedTokenIdentityInfo(Identifier, IdentityTokenInfo),
    VerifiedTokenPricingSchedule(Identifier, Option<TokenPricingSchedule>),
    VerifiedTokenStatus(TokenStatus),
    VerifiedTokenIdentitiesBalances(
        #[cfg_attr(
            feature = "json-conversion",
            serde(
                with = "crate::serialization::json::safe_integer_map::json_safe_identifier_u64_map"
            )
        )]
        BTreeMap<Identifier, TokenAmount>,
    ),
    VerifiedPartialIdentity(PartialIdentity),
    VerifiedBalanceTransfer(PartialIdentity, PartialIdentity), //from/to
    VerifiedDocuments(BTreeMap<Identifier, Option<Document>>),
    VerifiedTokenActionWithDocument(Document),
    VerifiedTokenGroupActionWithDocument(GroupSumPower, Option<Document>),
    VerifiedTokenGroupActionWithTokenBalance(
        GroupSumPower,
        GroupActionStatus,
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "crate::serialization::json_safe_option_u64")
        )]
        Option<TokenAmount>,
    ),
    VerifiedTokenGroupActionWithTokenIdentityInfo(
        GroupSumPower,
        GroupActionStatus,
        Option<IdentityTokenInfo>,
    ),
    VerifiedTokenGroupActionWithTokenPricingSchedule(
        GroupSumPower,
        GroupActionStatus,
        Option<TokenPricingSchedule>,
    ),
    VerifiedMasternodeVote(Vote),
    VerifiedNextDistribution(Vote),
    VerifiedAddressInfos(
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "json_safe_address_info_map")
        )]
        BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>>,
    ),
    /// Returned by an `IdentityCreateFromAddresses` from a producer that proves every key the
    /// identity holds: the identity, as for `VerifiedIdentity`, and what its addresses hold. A
    /// producer whose proof names the keys the transition creates returns
    /// `VerifiedCreatedIdentityWithAddressInfos`.
    VerifiedIdentityFullWithAddressInfos(
        Identity,
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "json_safe_address_info_map")
        )]
        BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>>,
    ),
    VerifiedIdentityWithAddressInfos(
        PartialIdentity,
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "json_safe_address_info_map")
        )]
        BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>>,
    ),
    VerifiedAssetLockConsumed(StoredAssetLockInfo),
    VerifiedShieldedNullifiers(Vec<(Vec<u8>, bool)>),
    /// The proven total balance of a token's shielded pool (token id, balance). Returned by the
    /// pool transitions that only create notes (mint, claim and purchase into the pool).
    // Kept out of the `TryInto` derive: this shares a field-type list with a variant that
    // predates it, and `derive_more` writes one `TryFrom` per distinct list. Including it
    // would make that conversion accept either variant, so a caller using the tuple type to
    // tell them apart would silently stop doing so. Match on the variant instead.
    #[try_into(ignore)]
    VerifiedTokenShieldedPoolBalance(
        Identifier,
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "crate::serialization::json_safe_u64")
        )]
        TokenAmount,
    ),
    VerifiedShieldedNullifiersWithAddressInfos(
        Vec<(Vec<u8>, bool)>,
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "json_safe_address_info_map")
        )]
        BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>>,
    ),
    VerifiedShieldedNullifiersWithWithdrawalDocument(
        Vec<(Vec<u8>, bool)>,
        BTreeMap<Identifier, Option<Document>>,
    ),
    /// Returned by `ShieldFromAssetLock` when a `surplus_output` is set. Carries the consumed
    /// asset-lock info AND the proven balance of the surplus-output address, so a light/SDK
    /// client can cryptographically confirm the asset-lock surplus credit landed at the signed
    /// `surplus_output` address. The plain [`VerifiedAssetLockConsumed`] is still returned when
    /// no `surplus_output` is set.
    ///
    /// [`VerifiedAssetLockConsumed`]: StateTransitionProofResult::VerifiedAssetLockConsumed
    VerifiedAssetLockConsumedWithAddressInfos(
        StoredAssetLockInfo,
        BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>>,
    ),
    /// Returned by `IdentityCreateFromShieldedPool`. Carries the newly-created [`Identity`] AND the
    /// presence of each spent nullifier (`(nullifier_bytes, present)`), proven together in a single
    /// STRICT merged multi-root GroveDB proof. A light/SDK client can cryptographically confirm both
    /// that the identity was created and that the funding nullifiers were consumed. Returned by a
    /// producer that proves every key the identity holds; one whose proof names the keys the
    /// transition creates (protocol version 16) returns
    /// `VerifiedCreatedIdentityWithShieldedNullifiers`. A top-up from the shielded pool
    /// returns this from an older producer, and
    /// `VerifiedPartialIdentityWithShieldedNullifiers` from one that names its keys.
    VerifiedIdentityWithShieldedNullifiers(Identity, Vec<(Vec<u8>, bool)>),
    /// Returned by `ContractUserModeration`: the target identity's status on the lists the
    /// moderation touched (contract id, identity id, one status per list proved) after the
    /// moderation. A ban proves both lists the contract keeps, since it also removes a
    /// suspension; an unban, a suspend and an unsuspend prove the one list they edit, and say
    /// nothing about the other.
    VerifiedContractModerationListStatuses(Identifier, Identifier, ContractModerationListStatuses),
    /// A contract fee claim's execution proof shows the pot it paid out (contract id, pot, the
    /// pot's last claim, the credits left in it) and the balance of every identity it paid,
    /// after the claim. A pot is paid out at most once per epoch, so within its epoch the last
    /// claim is this claim, and its claimant and block time say so.
    VerifiedContractFeeClaim(
        Identifier,
        ContractFeePot,
        ContractFeePotLastClaim,
        Credits,
        #[cfg_attr(
            feature = "json-conversion",
            serde(
                with = "crate::serialization::json::safe_integer_map::json_safe_identifier_u64_map"
            )
        )]
        BTreeMap<Identifier, Credits>,
    ),
    /// What a smart contract transition (contract id) left in the state.
    VerifiedSmartContractAction(Identifier, SmartContractActionOutcome),
    /// Returned by a `ContractUserModeration` that deletes a document: the record the removal
    /// left under the contract (contract id, document type name, document id, record). The
    /// proof shows the record, and the verifier checks that it names the transition's signer
    /// and carries the transition's reason. A document id is produced at most once, so the
    /// record is of this document and of no other.
    VerifiedContractDocumentRemoval(Identifier, String, Identifier, ContractDocumentRemoval),
    /// Returned by a `MintToPool` submitted as a group action: the signer's recorded power, the
    /// action's status, and the token shielded pool's total balance. A group action writes into
    /// the pool only once the last required signature arrives, so while the action is active the
    /// balance is the one the pool already held, and is absent for a pool that has never held a
    /// note. A closed action has minted, so its balance is present.
    // Kept out of the `TryInto` derive: this shares a field-type list with a variant that
    // predates it, and `derive_more` writes one `TryFrom` per distinct list. Including it
    // would make that conversion accept either variant, so a caller using the tuple type to
    // tell them apart would silently stop doing so. Match on the variant instead.
    #[try_into(ignore)]
    VerifiedTokenGroupActionWithShieldedPoolBalance(
        GroupSumPower,
        GroupActionStatus,
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "crate::serialization::json_safe_option_u64")
        )]
        Option<TokenAmount>,
    ),
    /// Returned by a `BurnFromPool` submitted as a group action: the signer's recorded power, the
    /// action's status, and the spend status of every nullifier the burn names
    /// (`(nullifier_bytes, spent)`). A group action spends nothing until the last required
    /// signature arrives, so while the action is active every nullifier reads unspent; a closed
    /// action has spent them all.
    VerifiedTokenGroupActionWithShieldedNullifiers(
        GroupSumPower,
        GroupActionStatus,
        Vec<(Vec<u8>, bool)>,
    ),
    /// Returned by a `ContractUserModeration` that proposes the deletion of a settled document
    /// or approves a team action: the contract, the team action and whether it is still active
    /// or closed. The proof shows the signer's approval among the action's, active or closed,
    /// the action's id computed from the transition for a proposal. Closed means the approvals
    /// met the rule and the action ran, by this approval or a later one: the document is
    /// deleted. An approval stays where it is until its action closes, and then moves with it,
    /// so the proof holds while the approval stands: one deleted because its member left the
    /// team no longer proves.
    VerifiedContractTeamActionSignature(Identifier, Identifier, GroupActionStatus),
    /// Final state of the keys named by a multi-item batch, in wire order.
    VerifiedBatchFinalState(VerifiedBatchFinalState),
    /// The state of the keys a state transition's proof names, each as a value or as absent,
    /// in the order the proof's query lists them. It is what the proof held at its block, with
    /// nothing compared with what the transition writes: the state before a state transition's
    /// block is read as this for the kinds that have no narrower result of their own.
    VerifiedStateEntries(Vec<StateEntry>),
    /// Returned by an `IdentityTopUpFromShieldedPool` whose proof names the keys it changes
    /// (generation 2 of the prover): the topped-up identity's balance and revision, with none
    /// of its keys, and the nullifiers the top-up spent, each with whether it is spent. An
    /// older producer proves the whole identity, returned as
    /// `VerifiedIdentityWithShieldedNullifiers`.
    VerifiedPartialIdentityWithShieldedNullifiers(PartialIdentity, Vec<(Vec<u8>, bool)>),
    /// Returned by an `IdentityCreate` whose proof names the keys the transition creates
    /// (generation 2 of the prover, protocol version 16): the identity's balance and revision,
    /// and those keys, which the verifier checks are exactly the transition's. The proof shows
    /// nothing of any other key, such as one an update added later, so this is not the
    /// identity's whole key set: a caller that keeps the identity merges these keys into what
    /// it holds, or fetches the identity, rather than replacing it with them. An older
    /// producer proves every key, returned as `VerifiedIdentity`.
    // Kept out of the `TryInto` derive: this shares a field-type list with a variant that
    // predates it, and `derive_more` writes one `TryFrom` per distinct list. Including it
    // would make that conversion accept either variant, so a caller using the tuple type to
    // tell them apart would silently stop doing so. Match on the variant instead.
    #[try_into(ignore)]
    VerifiedCreatedIdentity(PartialIdentity),
    /// Returned by an `IdentityCreateFromAddresses` whose proof names the keys the transition
    /// creates: the identity as for `VerifiedCreatedIdentity`, and what its addresses hold. An
    /// older producer proves every key, returned as `VerifiedIdentityFullWithAddressInfos`.
    // Kept out of the `TryInto` derive for the reason `VerifiedCreatedIdentity` is.
    #[try_into(ignore)]
    VerifiedCreatedIdentityWithAddressInfos(
        PartialIdentity,
        #[cfg_attr(
            feature = "json-conversion",
            serde(with = "json_safe_address_info_map")
        )]
        BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>>,
    ),
    /// Returned by an `IdentityCreateFromShieldedPool` whose proof names the keys the
    /// transition creates: the identity as for `VerifiedCreatedIdentity`, and each funding
    /// nullifier with whether it is spent. An older producer proves every key, returned as
    /// `VerifiedIdentityWithShieldedNullifiers`.
    // Kept out of the `TryInto` derive for the reason `VerifiedCreatedIdentity` is.
    #[try_into(ignore)]
    VerifiedCreatedIdentityWithShieldedNullifiers(PartialIdentity, Vec<(Vec<u8>, bool)>),
    /// Returned by a `ContractFeeClaim` of the owner pot of a contract that declares fee
    /// shares, where each holder of the shares claims for itself, from a state that holds the
    /// contract's fee shares: the claimant's balance and holding, the pot, what was paid out,
    /// what the holding is owed there, and the pot's last claim from before the fee shares.
    /// See [`ContractFeeShareClaimState`] for what it does and does not say about the claim.
    ///
    /// A verifier whose contract declares no fee shares, and a state from before the contract
    /// declared them, give `VerifiedContractFeeClaim` instead: the proof is of the same keys
    /// either way.
    // Kept out of the `TryInto` derive: match on the variant instead.
    #[try_into(ignore)]
    VerifiedContractFeeShareClaim(ContractFeeShareClaimState),
    /// Returned by a batch of one transfer of fee shares: the holdings of the transfer's signer
    /// and of its recipient and the signer's offer of shares for sale, as the proof shows
    /// them. See [`ContractFeeShareTransferState`] for what it does and does not say about
    /// the transfer. No credits move, so no balance but the signer's is proved, beside the
    /// result.
    // Kept out of the `TryInto` derive: match on the variant instead.
    #[try_into(ignore)]
    VerifiedContractFeeShareTransfer(ContractFeeShareTransferState),
    /// Returned by a batch of one `setPrice` of fee shares: the signer's offer of shares for
    /// sale, as the proof shows it. See [`ContractFeeShareOfferState`].
    // Kept out of the `TryInto` derive: match on the variant instead.
    #[try_into(ignore)]
    VerifiedContractFeeShareOffer(ContractFeeShareOfferState),
    /// Returned by a batch of one purchase of fee shares: the holdings and the credit balances
    /// of the buyer and of the seller, and the seller's offer, as the proof shows them. See
    /// [`ContractFeeSharePurchaseState`].
    // Kept out of the `TryInto` derive: match on the variant instead.
    #[try_into(ignore)]
    VerifiedContractFeeSharePurchase(ContractFeeSharePurchaseState),
}

/// The guarantee a verified state-transition proof establishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(serde::Serialize, serde::Deserialize)
)]
pub enum StateTransitionProofGuarantee {
    /// The proof binds the execution of this specific state transition:
    /// the verified values could only exist if the transition was applied.
    ExecutionProved,
    /// The proof authenticates a snapshot of the state the transition
    /// affects — keys derived from the transition, values as of the proof's
    /// block — but cannot bind them to the execution of this transition.
    /// Treat as a height-pinned snapshot, not as evidence of execution.
    AffectedState,
}

/// A verified state-transition proof: the result, the guarantee the proof
/// establishes for it, and, when the proof carries it, the credit balance of
/// the identity that owns the transition after it executed.
///
/// Some transition families (balance top-ups, credit transfers and
/// withdrawals, address funds movements, shields, no-history token
/// operations) produce proofs whose values cannot be bound to the execution
/// of one specific transition: the proof only authenticates the affected
/// keys' state at the committed block. The guarantee makes that distinction
/// part of the type so a snapshot cannot be mistaken for execution evidence.
///
/// From protocol version 14 the proof of an owned, fee-paying transition
/// (document and token batches, contract creates and updates, identity
/// updates and key limit updates, contract moderation) also carries the
/// owner's credit balance, read from the same state as the result. It is a
/// snapshot at the proof's block whatever the guarantee, and `None` for a
/// proof made at an earlier version or for a transition without an owner.
#[derive(Debug, PartialEq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct StateTransitionProofOutcome {
    guarantee: StateTransitionProofGuarantee,
    result: StateTransitionProofResult,
    #[cfg_attr(
        feature = "json-conversion",
        serde(with = "crate::serialization::json_safe_option_u64")
    )]
    owner_balance: Option<Credits>,
}

impl StateTransitionProofOutcome {
    /// An outcome whose proof binds the execution of the transition.
    pub fn execution_proved(result: StateTransitionProofResult) -> Self {
        if matches!(
            result,
            StateTransitionProofResult::VerifiedBatchFinalState(_)
                | StateTransitionProofResult::VerifiedStateEntries(_)
        ) {
            return Self::affected_state(result);
        }
        Self {
            guarantee: StateTransitionProofGuarantee::ExecutionProved,
            result,
            owner_balance: None,
        }
    }

    /// An outcome whose proof only authenticates the affected state.
    pub fn affected_state(result: StateTransitionProofResult) -> Self {
        Self {
            guarantee: StateTransitionProofGuarantee::AffectedState,
            result,
            owner_balance: None,
        }
    }

    /// The same outcome carrying the owner's credit balance the proof showed.
    pub fn with_owner_balance(mut self, owner_balance: Option<Credits>) -> Self {
        self.owner_balance = owner_balance;
        self
    }

    /// The guarantee the proof establishes.
    pub fn guarantee(&self) -> StateTransitionProofGuarantee {
        self.guarantee
    }

    /// Whether the proof established that this specific transition executed.
    pub fn is_execution_proved(&self) -> bool {
        self.guarantee == StateTransitionProofGuarantee::ExecutionProved
    }

    /// The verified result, regardless of the guarantee.
    pub fn result(&self) -> &StateTransitionProofResult {
        &self.result
    }

    /// Consume the outcome, discarding the guarantee and the balance.
    pub fn into_result(self) -> StateTransitionProofResult {
        self.result
    }

    /// The credit balance of the transition's owner at the proof's block,
    /// when the proof carried it: after the transition executed for the proof
    /// of its execution, and before it for the proof of the state before its
    /// block.
    pub fn owner_balance(&self) -> Option<Credits> {
        self.owner_balance
    }

    /// Consume the outcome into its guarantee, result and owner balance.
    pub fn into_parts(
        self,
    ) -> (
        StateTransitionProofGuarantee,
        StateTransitionProofResult,
        Option<Credits>,
    ) {
        (self.guarantee, self.result, self.owner_balance)
    }
}

/// Serde `with` module for `BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>>`.
///
/// `AddressNonce` is `u32` (JS-safe); `Credits` is `u64` and must serialize as a
/// string in human-readable JSON above `MAX_SAFE_INTEGER`. A small wrapper tuple
/// carries `#[serde(with = "json_safe_u64")]` on the credits, preserving the
/// `[nonce, credits]` array wire-shape while making the value JS-safe. Binary /
/// `Value` paths stay native (the helper checks `is_human_readable`).
#[cfg(feature = "json-conversion")]
mod json_safe_address_info_map {
    use super::{AddressNonce, Credits, PlatformAddress};
    use serde::de::Deserializer;
    use serde::ser::{SerializeMap, Serializer};
    use serde::{Deserialize, Serialize};
    use std::collections::BTreeMap;

    /// The address-info map shape shared by several `StateTransitionProofResult`
    /// variants. Aliased to keep the helper signatures below under clippy's
    /// `type_complexity` threshold.
    type AddressInfoMap = BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>>;

    #[derive(Serialize, Deserialize)]
    struct Entry(
        AddressNonce,
        #[serde(with = "crate::serialization::json_safe_u64")] Credits,
    );

    pub fn serialize<S: Serializer>(
        map: &AddressInfoMap,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_map(Some(map.len()))?;
        for (k, v) in map {
            let wrapped = v.map(|(nonce, credits)| Entry(nonce, credits));
            s.serialize_entry(k, &wrapped)?;
        }
        s.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<AddressInfoMap, D::Error> {
        let raw: BTreeMap<PlatformAddress, Option<Entry>> = BTreeMap::deserialize(deserializer)?;
        Ok(raw
            .into_iter()
            .map(|(k, v)| (k, v.map(|Entry(nonce, credits)| (nonce, credits))))
            .collect())
    }
}

// --- canonical conversion trait impls (unification pass 1) ---
#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for StateTransitionProofResult {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for StateTransitionProofResult {}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests {
    use super::*;
    use platform_value::{Identifier, Value};
    use serde_json::json;

    /// Non-default variant `VerifiedTokenBalance(id, amount)` with both
    /// tuple fields set so the wire-shape assertion catches silent variant
    /// flip / inner-zero on round-trip.
    fn fixture() -> StateTransitionProofResult {
        StateTransitionProofResult::VerifiedTokenBalance(
            Identifier::new([0xab; 32]),
            123_456_789u64,
        )
    }

    #[test]
    fn json_round_trip_with_full_wire_shape() {
        use crate::serialization::JsonConvertible;
        let original = fixture();
        let json = original.to_json().expect("to_json");
        // `StateTransitionProofResult` uses serde external tagging (default,
        // no `#[serde(tag = ...)]`). Tuple variants serialize as
        // `{ "VariantName": [field0, field1, ...] }`. `Identifier` -> base58
        // string in JSON; `TokenAmount` is `u64` and JSON erases the size —
        // see the value-path assertion which uses `123_456_789u64`.
        assert_eq!(
            json,
            json!({
                "VerifiedTokenBalance": [
                    "CZ8YUVdk7znjrUmnb5n7kgySk9yRAsQDYmyCxzfSky9t",
                    123_456_789u64,
                ],
            })
        );
        let recovered = StateTransitionProofResult::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_with_full_wire_shape() {
        use crate::serialization::ValueConvertible;
        let original = fixture();
        let value = original.to_object().expect("to_object");
        // platform_value preserves typed `Identifier` and `U64` variants. We
        // construct the expected `Value::Map` by hand: `platform_value!{...}`
        // would convert the `Identifier` interpolation through Serialize
        // (correct) but the outer shape has only one (Text-keyed) entry whose
        // value is an Array of mixed-typed Values, so it's clearer to write
        // the literal Map.
        let expected = Value::Map(vec![(
            Value::Text("VerifiedTokenBalance".to_string()),
            Value::Array(vec![Value::Identifier([0xab; 32]), Value::U64(123_456_789)]),
        )]);
        assert_eq!(value, expected);
        let recovered = StateTransitionProofResult::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn verified_token_balance_large_amount_serializes_as_string() {
        use crate::serialization::JsonConvertible;
        // `TokenAmount` above `Number.MAX_SAFE_INTEGER` must serialize as a JSON
        // string (it sits in a tuple variant the macro can't reach).
        let original = StateTransitionProofResult::VerifiedTokenBalance(
            Identifier::new([0xab; 32]),
            9_007_199_254_740_993, // 2^53 + 1
        );
        let json = original.to_json().expect("to_json");
        assert_eq!(json["VerifiedTokenBalance"][1], json!("9007199254740993"));
        let recovered = StateTransitionProofResult::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    /// A token shielded pool's balance is a `u64` in a tuple variant that `#[json_safe_fields]`
    /// cannot reach, so the JS-safe helper has to sit on the field itself. Past
    /// `Number.MAX_SAFE_INTEGER` it must serialize as a JSON string, or a JS consumer reads a
    /// silently rounded pool balance.
    #[test]
    fn verified_token_shielded_pool_balance_large_amount_serializes_as_string() {
        use crate::serialization::JsonConvertible;
        let original = StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(
            Identifier::new([0xcd; 32]),
            9_007_199_254_740_993, // 2^53 + 1
        );
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json["VerifiedTokenShieldedPoolBalance"][1],
            json!("9007199254740993")
        );
        let recovered = StateTransitionProofResult::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    /// The pool balance a group action's proof carries is an optional `u64`, equally out of the
    /// macro's reach, and equally lossy in JS without the helper.
    #[test]
    fn verified_token_group_action_with_shielded_pool_balance_large_amount_serializes_as_string() {
        use crate::serialization::JsonConvertible;
        let original = StateTransitionProofResult::VerifiedTokenGroupActionWithShieldedPoolBalance(
            1,
            GroupActionStatus::ActionActive,
            Some(9_007_199_254_740_993), // 2^53 + 1
        );
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json["VerifiedTokenGroupActionWithShieldedPoolBalance"][2],
            json!("9007199254740993")
        );
        let recovered = StateTransitionProofResult::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    /// A group action burning out of a pool reports each named nullifier's spend status. An
    /// action still gathering signatures has spent nothing, and the round trip has to preserve
    /// those `false` flags rather than dropping them — they are what tells a client the burn has
    /// not run yet.
    #[test]
    fn verified_token_group_action_with_shielded_nullifiers_round_trips_unspent_flags() {
        use crate::serialization::JsonConvertible;
        let original = StateTransitionProofResult::VerifiedTokenGroupActionWithShieldedNullifiers(
            1,
            GroupActionStatus::ActionActive,
            vec![(vec![1u8, 2, 3], false), (vec![4u8, 5, 6], false)],
        );
        let json = original.to_json().expect("to_json");
        // Each nullifier is a `[bytes, spent]` pair and the `false` is on the wire. Asserted on
        // the wire rather than across a round trip because the round trip cannot see it: a
        // serializer that wrote the nullifier alone and a deserializer that filled the flag back
        // in as `false` would agree with each other and hand a client a burn with no spend
        // status at all.
        assert_eq!(
            json,
            json!({
                "VerifiedTokenGroupActionWithShieldedNullifiers": [
                    1,
                    "actionActive",
                    [[[1, 2, 3], false], [[4, 5, 6], false]],
                ],
            })
        );
        let recovered = StateTransitionProofResult::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    /// The outcome carries the owner's balance next to the result; past
    /// `Number.MAX_SAFE_INTEGER` it serializes as a string, and a proof made
    /// before protocol version 14 carries none.
    #[test]
    fn outcome_owner_balance_serializes_as_string_past_safe_integer() {
        let outcome = StateTransitionProofOutcome::execution_proved(fixture())
            .with_owner_balance(Some(9_007_199_254_740_993));
        let json = serde_json::to_value(&outcome).expect("to json");
        assert_eq!(json["owner_balance"], json!("9007199254740993"));
        assert_eq!(json["guarantee"], json!("ExecutionProved"));
        let recovered: StateTransitionProofOutcome =
            serde_json::from_value(json).expect("from json");
        assert_eq!(outcome, recovered);

        let without_balance = StateTransitionProofOutcome::affected_state(fixture());
        let json = serde_json::to_value(&without_balance).expect("to json");
        assert_eq!(json["owner_balance"], serde_json::Value::Null);
        let recovered: StateTransitionProofOutcome =
            serde_json::from_value(json).expect("from json");
        assert_eq!(without_balance, recovered);
    }

    #[test]
    fn verified_address_infos_large_credits_serialize_as_string() {
        use crate::serialization::{JsonConvertible, ValueConvertible};
        use std::collections::BTreeMap;
        // `Credits` (u64) nested in `BTreeMap<PlatformAddress, Option<(AddressNonce,
        // Credits)>>` must be JS-safe via the bespoke `json_safe_address_info_map`
        // helper, preserving the `[nonce, credits]` array wire-shape.
        let big_credits: Credits = 9_007_199_254_740_993; // 2^53 + 1
        let mut infos: BTreeMap<PlatformAddress, Option<(AddressNonce, Credits)>> = BTreeMap::new();
        infos.insert(PlatformAddress::P2pkh([0x11; 20]), Some((7, big_credits)));
        infos.insert(PlatformAddress::P2sh([0x22; 20]), None);
        let original = StateTransitionProofResult::VerifiedAddressInfos(infos);

        // Human-readable JSON: credits string, nonce number, null preserved.
        let json = original.to_json().expect("to_json");
        let map = json["VerifiedAddressInfos"].as_object().expect("object");
        let non_null = map
            .values()
            .find(|v| !v.is_null())
            .expect("one populated entry");
        assert_eq!(non_null[0], json!(7));
        assert_eq!(non_null[1], json!("9007199254740993"));
        assert!(
            map.values().any(|v| v.is_null()),
            "the None entry must survive"
        );
        let recovered = StateTransitionProofResult::from_json(json).expect("from_json");
        assert_eq!(original, recovered);

        // Non-human-readable (platform_value): native u64, round-trips intact.
        let value = original.to_object().expect("to_object");
        let recovered = StateTransitionProofResult::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }
    /// The keys an identity create names, with the identity's balance and revision, and the
    /// credits its addresses hold, round-trip, credits past `Number.MAX_SAFE_INTEGER` as
    /// strings. They are not a whole identity, so they do not convert into one.
    #[test]
    fn verified_created_identity_with_address_infos_round_trips_as_the_created_keys() {
        use crate::identity::PartialIdentity;
        use crate::serialization::JsonConvertible;
        use crate::state_transition::proof_result::StateTransitionProofResult as Result;

        let created = PartialIdentity {
            id: Identifier::from([3u8; 32]),
            loaded_public_keys: Default::default(),
            balance: Some(9_007_199_254_740_993),
            revision: Some(0),
            not_found_public_keys: Default::default(),
        };
        let original = Result::VerifiedCreatedIdentityWithAddressInfos(
            created.clone(),
            BTreeMap::from([(
                PlatformAddress::P2pkh([0x11; 20]),
                Some((1, 9_007_199_254_740_993)),
            )]),
        );
        let json = original.to_json().expect("to_json");
        let infos = json["VerifiedCreatedIdentityWithAddressInfos"][1]
            .as_object()
            .expect("address infos");
        assert_eq!(
            infos.values().next().expect("an entry")[1],
            json!("9007199254740993")
        );
        assert_eq!(Result::from_json(json).expect("from_json"), original);

        let refused: std::result::Result<crate::identity::Identity, _> =
            Result::VerifiedCreatedIdentity(created).try_into();
        assert!(
            refused.is_err(),
            "the created keys are not a whole identity"
        );
    }

    /// The claim of a fee share holding carries credits, 64 bits, and an index and a total
    /// paid out, 128 bits: above what JavaScript holds exactly they travel as strings, and
    /// come back as they went, also above what 64 bits hold.
    #[test]
    fn should_round_trip_a_fee_share_claim_through_json_with_large_amounts_as_strings() {
        use crate::data_contract::config::fee_shares::{
            ContractFeeShareClaimState, ContractFeeShareHolding,
        };
        use crate::data_contract::document_type::action_fees::ContractFeePotLastClaim;
        use crate::serialization::JsonConvertible;

        let original =
            StateTransitionProofResult::VerifiedContractFeeShareClaim(ContractFeeShareClaimState {
                contract_id: Identifier::new([0xab; 32]),
                claimant_id: Identifier::new([0xcd; 32]),
                balance: 9_007_199_254_740_993,
                holding: Some(ContractFeeShareHolding {
                    shares: 600_000,
                    // One above what 64 bits hold.
                    settled_index: 18_446_744_073_709_551_616,
                    unclaimed: 7,
                }),
                pot_credits: 12,
                paid_out: 340_282_366_920_938_463_463_374_607_431_768_211_455,
                owed: 9_007_199_254_740_993,
                last_claim: Some(ContractFeePotLastClaim {
                    epoch_index: 3,
                    time_ms: 1_700_000_000_000,
                    claimant_id: Identifier::new([0xcd; 32]),
                }),
            });
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "VerifiedContractFeeShareClaim": {
                    "contractId": "CZ8YUVdk7znjrUmnb5n7kgySk9yRAsQDYmyCxzfSky9t",
                    "claimantId": "ErNbLjU6E8tSbZH3REsMeTDP3Z8G52k6YedWwvBpAJ7v",
                    "balance": "9007199254740993",
                    "holding": {
                        "shares": 600_000,
                        "settledIndex": "18446744073709551616",
                        "unclaimed": 7,
                    },
                    "potCredits": 12,
                    "paidOut": "340282366920938463463374607431768211455",
                    "owed": "9007199254740993",
                    "lastClaim": {
                        "epochIndex": 3,
                        "timeMs": 1_700_000_000_000u64,
                        "claimantId": "ErNbLjU6E8tSbZH3REsMeTDP3Z8G52k6YedWwvBpAJ7v",
                    },
                },
            })
        );
        assert_eq!(
            StateTransitionProofResult::from_json(json).expect("from_json"),
            original
        );

        // A holding the claim removed, small numbers, and no last claim.
        let removed =
            StateTransitionProofResult::VerifiedContractFeeShareClaim(ContractFeeShareClaimState {
                contract_id: Identifier::new([0xab; 32]),
                claimant_id: Identifier::new([0xcd; 32]),
                balance: 12,
                holding: None,
                pot_credits: 0,
                paid_out: 9_007_199_254_740_991,
                owed: 0,
                last_claim: None,
            });
        let json = removed.to_json().expect("to_json");
        let state = &json["VerifiedContractFeeShareClaim"];
        assert_eq!(state["holding"], json!(null));
        assert_eq!(state["lastClaim"], json!(null));
        // The largest integer JavaScript holds exactly is still a number.
        assert_eq!(state["paidOut"], json!(9_007_199_254_740_991u64));
        assert_eq!(
            StateTransitionProofResult::from_json(json).expect("from_json"),
            removed
        );
    }

    /// The transfer of fee shares carries two holdings, one of which may be gone, each with
    /// an index of 128 bits that travels as a string above what JavaScript holds exactly.
    #[test]
    fn should_round_trip_a_fee_share_transfer_through_json() {
        use crate::data_contract::config::fee_shares::{
            ContractFeeShareHolding, ContractFeeShareOffer, ContractFeeShareTransferState,
        };
        use crate::serialization::JsonConvertible;

        let original = StateTransitionProofResult::VerifiedContractFeeShareTransfer(
            ContractFeeShareTransferState {
                contract_id: Identifier::new([0xab; 32]),
                sender_id: Identifier::new([0xcd; 32]),
                sender_holding: None,
                sender_offer: Some(ContractFeeShareOffer {
                    shares: 3,
                    price_per_share: 9_007_199_254_740_993,
                }),
                recipient_id: Identifier::new([0xef; 32]),
                recipient_holding: Some(ContractFeeShareHolding {
                    shares: 250_000,
                    settled_index: 9_007_199_254_740_993,
                    unclaimed: 7,
                }),
            },
        );
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "VerifiedContractFeeShareTransfer": {
                    "contractId": "CZ8YUVdk7znjrUmnb5n7kgySk9yRAsQDYmyCxzfSky9t",
                    "senderId": "ErNbLjU6E8tSbZH3REsMeTDP3Z8G52k6YedWwvBpAJ7v",
                    "senderHolding": null,
                    "senderOffer": {
                        "shares": 3,
                        "pricePerShare": "9007199254740993",
                    },
                    "recipientId": Identifier::new([0xef; 32]),
                    "recipientHolding": {
                        "shares": 250_000,
                        "settledIndex": "9007199254740993",
                        "unclaimed": 7,
                    },
                },
            })
        );
        assert_eq!(
            StateTransitionProofResult::from_json(json).expect("from_json"),
            original
        );
    }

    /// The offer a `setPrice` leaves, and the one a withdrawal leaves: none.
    #[test]
    fn should_round_trip_a_fee_share_offer_through_json() {
        use crate::data_contract::config::fee_shares::{
            ContractFeeShareOffer, ContractFeeShareOfferState,
        };
        use crate::serialization::JsonConvertible;

        let original =
            StateTransitionProofResult::VerifiedContractFeeShareOffer(ContractFeeShareOfferState {
                contract_id: Identifier::new([0xab; 32]),
                seller_id: Identifier::new([0xcd; 32]),
                offer: Some(ContractFeeShareOffer {
                    shares: 250_000,
                    price_per_share: 9_007_199_254_740_993,
                }),
            });
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "VerifiedContractFeeShareOffer": {
                    "contractId": "CZ8YUVdk7znjrUmnb5n7kgySk9yRAsQDYmyCxzfSky9t",
                    "sellerId": "ErNbLjU6E8tSbZH3REsMeTDP3Z8G52k6YedWwvBpAJ7v",
                    "offer": {
                        "shares": 250_000,
                        "pricePerShare": "9007199254740993",
                    },
                },
            })
        );
        assert_eq!(
            StateTransitionProofResult::from_json(json).expect("from_json"),
            original
        );

        let withdrawn =
            StateTransitionProofResult::VerifiedContractFeeShareOffer(ContractFeeShareOfferState {
                contract_id: Identifier::new([0xab; 32]),
                seller_id: Identifier::new([0xcd; 32]),
                offer: None,
            });
        let json = withdrawn.to_json().expect("to_json");
        assert_eq!(json["VerifiedContractFeeShareOffer"]["offer"], json!(null));
        assert_eq!(
            StateTransitionProofResult::from_json(json).expect("from_json"),
            withdrawn
        );
    }

    /// The purchase of fee shares carries two holdings, an offer and two balances, each of
    /// which travels as a string above what JavaScript holds exactly.
    #[test]
    fn should_round_trip_a_fee_share_purchase_through_json() {
        use crate::data_contract::config::fee_shares::{
            ContractFeeShareHolding, ContractFeeShareOffer, ContractFeeSharePurchaseState,
        };
        use crate::serialization::JsonConvertible;

        let original = StateTransitionProofResult::VerifiedContractFeeSharePurchase(
            ContractFeeSharePurchaseState {
                contract_id: Identifier::new([0xab; 32]),
                buyer_id: Identifier::new([0xcd; 32]),
                buyer_holding: Some(ContractFeeShareHolding {
                    shares: 250_000,
                    settled_index: 12,
                    unclaimed: 0,
                }),
                buyer_balance: 9_007_199_254_740_993,
                seller_id: Identifier::new([0xef; 32]),
                seller_holding: None,
                seller_offer: Some(ContractFeeShareOffer {
                    shares: 50_000,
                    price_per_share: 1_000,
                }),
                seller_balance: Some(9_007_199_254_740_995),
            },
        );
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "VerifiedContractFeeSharePurchase": {
                    "contractId": "CZ8YUVdk7znjrUmnb5n7kgySk9yRAsQDYmyCxzfSky9t",
                    "buyerId": "ErNbLjU6E8tSbZH3REsMeTDP3Z8G52k6YedWwvBpAJ7v",
                    "buyerHolding": {
                        "shares": 250_000,
                        "settledIndex": 12,
                        "unclaimed": 0,
                    },
                    "buyerBalance": "9007199254740993",
                    "sellerId": Identifier::new([0xef; 32]),
                    "sellerHolding": null,
                    "sellerOffer": {
                        "shares": 50_000,
                        "pricePerShare": 1_000,
                    },
                    "sellerBalance": "9007199254740995",
                },
            })
        );
        assert_eq!(
            StateTransitionProofResult::from_json(json).expect("from_json"),
            original
        );
    }

    /// A pool balance must not convert through a pre-existing variant's `TryInto` impl.
    ///
    /// `derive_more::TryInto` writes one `TryFrom` per distinct field-type list and ORs every
    /// matching variant into it. `TokenAmount` and `Credits` are both `u64`, so a pool balance's
    /// list is identical to `VerifiedTokenBalance`'s, and including it would turn a conversion
    /// that used to identify one variant into one that accepts either. The pool variants are
    /// therefore excluded from the derive, and this pins that: the pre-existing conversion still
    /// works and still means what it meant, and the pool variant is refused.
    #[test]
    fn should_refuse_to_convert_a_pool_balance_through_a_pre_existing_variants_impl() {
        let id = Identifier::from([7u8; 32]);

        let balance = StateTransitionProofResult::VerifiedTokenBalance(id, 42);
        let converted: (Identifier, u64) = balance
            .try_into()
            .expect("the pre-existing conversion still identifies a token balance");
        assert_eq!(converted, (id, 42));

        let pool = StateTransitionProofResult::VerifiedTokenShieldedPoolBalance(id, 42);
        let refused: Result<(Identifier, u64), _> = pool.try_into();
        assert!(
            refused.is_err(),
            "a pool balance must not pass for a token balance"
        );
    }
}
