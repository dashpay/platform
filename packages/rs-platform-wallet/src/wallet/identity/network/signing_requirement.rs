//! What a key must be to sign each kind of state transition the wallet sends, stated once
//! per operation and used for the wallet's own choice, for a key a caller chose, and for the
//! error when no key qualifies.

use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dash_sdk::platform::transition::update_identity::{
    update_signing_key as sdk_update_signing_key, UpdateSigningKey,
};
use dpp::consensus::ConsensusError;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::TokenContractPosition;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::identity_credit_withdrawal_transition::methods::validate_withdrawal_output_script;
use dpp::version::PlatformVersion;

use super::key_selection::{
    check_expiry_and_signer, check_signing_key_eligibility, has_eligible_key_where,
    usable_signing_key_where, SigningBoundsCheck, SigningScope, PLATFORM_SIGNING_KEY_TYPES,
    WALLET_SIGNING_KEY_TYPES,
};
use super::signing_key::signing_key_unavailable;
use crate::error::PlatformWalletError;

/// What a key of an identity must be to sign one kind of state transition: its purposes,
/// security levels and contract-bounds scope, as consensus rules them, plus how the wallet
/// chooses among the keys that qualify. Build it with the constructor for the operation, then
/// [`select`](Self::select) the key the wallet itself would sign with, [`check`](Self::check)
/// a key the caller chose, or report that no key qualifies with
/// [`no_usable_key`](Self::no_usable_key).
///
/// The automatic choice takes keys of [`WALLET_SIGNING_KEY_TYPES`], except for a credit
/// transfer or withdrawal, which takes any of [`PLATFORM_SIGNING_KEY_TYPES`]; among the keys
/// of one purpose it takes them in [`usable_signing_key`](super::usable_signing_key)'s order.
/// [`check`](Self::check) accepts any key type Platform verifies.
#[derive(Debug, Clone)]
pub struct SigningRequirement<'a> {
    /// The purposes consensus accepts, in the order the automatic choice takes them.
    purposes: Vec<Purpose>,
    security_levels: Vec<SecurityLevel>,
    /// The key types the automatic choice takes, in order of preference.
    selection_key_types: &'static [KeyType],
    scope: SigningScope<'a>,
    /// A withdrawal's chosen destination: Platform refuses an OWNER key with one.
    output_script: Option<CoreScript>,
    choice: Choice,
}

/// The documents a document batch acts on, as far as a key's contract bounds go: the
/// [`SigningScope`]s a document requirement can have.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DocumentSigningScope<'a> {
    /// Creating a `document_type` document ([`SigningScope::DocumentCreate`]).
    Create { document_type: DocumentTypeRef<'a> },
    /// Acting on existing `document_type_name` documents of `contract_id`
    /// ([`SigningScope::DocumentType`]).
    Type {
        contract_id: Identifier,
        document_type_name: &'a str,
    },
    /// Acting on each of `document_type_names` of `contract_id` with one key
    /// ([`SigningScope::DocumentTypes`]).
    Types {
        contract_id: Identifier,
        document_type_names: &'a [&'a str],
    },
}

impl<'a> From<DocumentSigningScope<'a>> for SigningScope<'a> {
    fn from(scope: DocumentSigningScope<'a>) -> Self {
        match scope {
            DocumentSigningScope::Create { document_type } => {
                SigningScope::DocumentCreate { document_type }
            }
            DocumentSigningScope::Type {
                contract_id,
                document_type_name,
            } => SigningScope::DocumentType {
                contract_id,
                document_type_name,
            },
            DocumentSigningScope::Types {
                contract_id,
                document_type_names,
            } => SigningScope::DocumentTypes {
                contract_id,
                document_type_names,
            },
        }
    }
}

/// How the automatic choice moves through the purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    /// Each purpose in order, the next only when no key of the previous one can sign.
    PurposesInOrder,
    /// A token operation: an AUTHENTICATION key Platform authorizes outright, else one bound
    /// to a contract group that holds the token, else, for a lone transfer or claim and only
    /// when no AUTHENTICATION key is eligible, a TRANSFER key.
    Token,
    /// The SDK's rule for an identity update
    /// (`dash_sdk::platform::transition::update_identity::update_signing_key`), so the
    /// wallet signs an update with the key any other client using that rule picks.
    IdentityUpdate,
}

/// The automatic choice of a key, stopped where it would read the contract groups Platform
/// records.
#[derive(Debug)]
pub(crate) enum Selection<'k> {
    /// The answer: [`SigningRequirement::select`]'s.
    Done(Result<Option<&'k IdentityPublicKey>, dash_sdk::Error>),
    /// No key Platform authorizes outright can sign, and a key bound to a contract group is
    /// eligible: [`SigningRequirement::finish_selection`] continues with the groups read.
    /// Holds the answer of the keys already asked about.
    NeedsContractGroups(Result<Option<&'k IdentityPublicKey>, dash_sdk::Error>),
}

/// The security levels a credit transfer or withdrawal accepts, whatever the key's purpose.
const CREDIT_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

/// The security levels any batch holding a token transition accepts.
const TOKEN_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

impl<'a> SigningRequirement<'a> {
    fn new(
        purposes: Vec<Purpose>,
        security_levels: Vec<SecurityLevel>,
        selection_key_types: &'static [KeyType],
        scope: SigningScope<'a>,
        choice: Choice,
    ) -> Self {
        Self {
            purposes,
            security_levels,
            selection_key_types,
            scope,
            output_script: None,
            choice,
        }
    }

    /// A document batch in `scope` whose document type requires `requirement`
    /// (`DocumentType::security_level_requirement`): an AUTHENTICATION key at a level
    /// consensus accepts for it, whose contract bounds cover `scope`.
    pub fn document(requirement: SecurityLevel, scope: DocumentSigningScope<'a>) -> Self {
        Self::document_types([requirement], scope)
    }

    /// Creating a `document_type` document: [`document`](Self::document) at the level the
    /// type requires.
    pub fn document_create(document_type: DocumentTypeRef<'a>) -> Self {
        Self::document(
            document_type.security_level_requirement(),
            DocumentSigningScope::Create { document_type },
        )
    }

    /// Document batches in `scope` signed by one key, whose document types require
    /// `requirements`: an AUTHENTICATION key at a level of the strongest of them, as consensus
    /// takes for the batch ([`SecurityLevel::strongest`]). No requirement accepts no level.
    pub fn document_types(
        requirements: impl IntoIterator<Item = SecurityLevel>,
        scope: DocumentSigningScope<'a>,
    ) -> Self {
        let mut requirements = requirements.into_iter().peekable();
        let security_levels = if requirements.peek().is_some() {
            SecurityLevel::strongest(requirements).document_signing_levels()
        } else {
            Vec::new()
        };
        Self::new(
            vec![Purpose::AUTHENTICATION],
            security_levels,
            &WALLET_SIGNING_KEY_TYPES,
            scope.into(),
            Choice::PurposesInOrder,
        )
    }

    /// An operation on the token at `position` of `contract_id`, in a batch holding only that
    /// `action`: a CRITICAL key, AUTHENTICATION or, for a transfer or claim, TRANSFER. A key
    /// bound to a contract group is taken only by
    /// [`select_with_contract_groups`](Self::select_with_contract_groups).
    pub fn token(
        contract_id: Identifier,
        position: TokenContractPosition,
        action: TokenTransitionActionType,
    ) -> Self {
        Self::new(
            BatchTransitionV1::signing_key_purposes(Some(action)).to_vec(),
            TOKEN_SIGNING_LEVELS.to_vec(),
            &WALLET_SIGNING_KEY_TYPES,
            SigningScope::Token {
                contract_id,
                position,
            },
            Choice::Token,
        )
    }

    /// A data contract create on a network at `platform_version`: an AUTHENTICATION key at
    /// HIGH or CRITICAL without contract bounds and, from protocol version 15, without a
    /// budget or an expiry ([`SigningScope::ContractCreateOrUpdate`]).
    pub fn contract_create(platform_version: &'a PlatformVersion) -> Self {
        Self::new(
            vec![Purpose::AUTHENTICATION],
            vec![SecurityLevel::CRITICAL, SecurityLevel::HIGH],
            &WALLET_SIGNING_KEY_TYPES,
            SigningScope::ContractCreateOrUpdate { platform_version },
            Choice::PurposesInOrder,
        )
    }

    /// A data contract update on a network at `platform_version`: a CRITICAL AUTHENTICATION
    /// key without contract bounds and, from protocol version 15, without a budget or an
    /// expiry ([`SigningScope::ContractCreateOrUpdate`]).
    pub fn contract_update(platform_version: &'a PlatformVersion) -> Self {
        Self::new(
            vec![Purpose::AUTHENTICATION],
            vec![SecurityLevel::CRITICAL],
            &WALLET_SIGNING_KEY_TYPES,
            SigningScope::ContractCreateOrUpdate { platform_version },
            Choice::PurposesInOrder,
        )
    }

    /// An identity update: a MASTER AUTHENTICATION key without contract bounds, chosen by
    /// the SDK's rule
    /// (`dash_sdk::platform::transition::update_identity::update_signing_key`).
    pub fn identity_update() -> Self {
        Self::new(
            vec![Purpose::AUTHENTICATION],
            vec![SecurityLevel::MASTER],
            &KeyType::PRIVATE_KEY_SIGNING_TYPES,
            SigningScope::NonBatch,
            Choice::IdentityUpdate,
        )
    }

    /// A credit transfer to an identity or to Platform addresses: a CRITICAL TRANSFER key.
    pub fn credit_transfer() -> Self {
        Self::new(
            vec![Purpose::TRANSFER],
            CREDIT_SIGNING_LEVELS.to_vec(),
            &PLATFORM_SIGNING_KEY_TYPES,
            SigningScope::NonBatch,
            Choice::PurposesInOrder,
        )
    }

    /// A credit withdrawal paying `output_script`, or the identity's payout address when
    /// `None`: a CRITICAL TRANSFER key, or a CRITICAL OWNER key for the payout address only.
    /// The automatic choice takes every TRANSFER key it can before an OWNER key.
    pub fn withdrawal(output_script: Option<CoreScript>) -> Self {
        Self {
            output_script,
            ..Self::new(
                vec![Purpose::TRANSFER, Purpose::OWNER],
                CREDIT_SIGNING_LEVELS.to_vec(),
                &PLATFORM_SIGNING_KEY_TYPES,
                SigningScope::NonBatch,
                Choice::PurposesInOrder,
            )
        }
    }

    /// The purposes consensus accepts for the key, in the order the automatic choice takes
    /// them. A withdrawal to a chosen address accepts OWNER here, but refuses an OWNER key
    /// for its destination: see [`check`](Self::check).
    pub fn purposes(&self) -> &[Purpose] {
        &self.purposes
    }

    /// The security levels the key may have.
    pub fn security_levels(&self) -> &[SecurityLevel] {
        &self.security_levels
    }

    /// The key types the automatic choice takes, in order of preference.
    /// [`check`](Self::check) accepts any of [`PLATFORM_SIGNING_KEY_TYPES`].
    pub fn key_types(&self) -> &[KeyType] {
        self.selection_key_types
    }

    /// What the key's contract bounds must cover.
    pub fn scope(&self) -> SigningScope<'a> {
        self.scope
    }

    /// The purposes a key the automatic choice takes may have, in the order it takes them:
    /// every accepted purpose but OWNER when a withdrawal names its destination, which dpp's
    /// `validate_withdrawal_output_script` refuses.
    fn selectable_purposes(&self) -> Vec<Purpose> {
        self.purposes
            .iter()
            .copied()
            .filter(|purpose| self.output_script.is_none() || *purpose != Purpose::OWNER)
            .collect()
    }

    /// The key of `identity` the wallet signs with when the caller names none, among those
    /// `signer` can sign with, without reading anything from Platform.
    ///
    /// `Ok(None)` means no key is eligible; `Err` means at least one eligible key exists but
    /// the signer cannot reach any of them.
    ///
    /// A key bound to a contract group is never taken. For a token operation that can differ
    /// from the key the wallet signs with: when such a key's group holds the token, the
    /// wallet takes it, while this returns `Ok(None)` if it is the only eligible key, or a
    /// TRANSFER key for a lone transfer or claim. When
    /// [`needs_contract_groups`](Self::needs_contract_groups) is true, read the token
    /// contract's groups and call
    /// [`select_with_contract_groups`](Self::select_with_contract_groups) for the wallet's
    /// choice.
    pub fn select<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        match self.begin_selection(identity, signer) {
            Selection::Done(chosen) => chosen,
            Selection::NeedsContractGroups(outright) => {
                self.after_group_step(identity, signer, outright, Ok(None))
            }
        }
    }

    /// [`select`](Self::select) for a token operation that may also take a key bound to a
    /// contract group, when `memberships`, the token contract's contract groups as Platform
    /// records them, say its group holds the token or its whole contract. Such a key is taken
    /// only when no key Platform authorizes outright can sign. Only a token operation takes a
    /// group-bound key; for any other requirement this is [`select`](Self::select).
    /// [`needs_contract_groups`](Self::needs_contract_groups) tells whether the memberships
    /// can change the answer.
    pub fn select_with_contract_groups<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
        memberships: &ContractGroupMembershipsForContract,
    ) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        match self.begin_selection(identity, signer) {
            Selection::Done(chosen) => chosen,
            Selection::NeedsContractGroups(outright) => {
                self.finish_selection(identity, signer, outright, memberships)
            }
        }
    }

    /// Whether the contract groups can change the automatic choice for `identity`: this is a
    /// token operation and `identity` holds an eligible key bound to a contract group. A key
    /// with an expiry counts as expired when the clock cannot be read.
    pub fn needs_contract_groups(&self, identity: &Identity) -> bool {
        self.choice == Choice::Token
            && has_eligible_key_where(
                identity,
                Purpose::AUTHENTICATION,
                &self.security_levels,
                self.selection_key_types,
                self.scope,
                group_bound,
            )
    }

    /// The automatic choice up to the point where it would read the contract groups: the
    /// signer is asked only about keys that do not need them.
    pub(crate) fn begin_selection<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Selection<'k> {
        match self.choice {
            Choice::PurposesInOrder => {
                Selection::Done(self.select_in_purpose_order(identity, signer))
            }
            Choice::IdentityUpdate => {
                Selection::Done(match sdk_update_signing_key(identity, signer) {
                    UpdateSigningKey::Signable(key) => Ok(Some(key)),
                    // The SDK already asked the signer about each eligible key.
                    UpdateSigningKey::NotSignable(key) => Err(signing_key_unavailable(key)),
                    UpdateSigningKey::NoEligibleKey => Ok(None),
                })
            }
            Choice::Token => match self.pick(identity, signer, Purpose::AUTHENTICATION, allowed) {
                Ok(Some(key)) => Selection::Done(Ok(Some(key))),
                outright if self.needs_contract_groups(identity) => {
                    Selection::NeedsContractGroups(outright)
                }
                outright => Selection::Done(self.transfer_fallback(identity, signer, outright)),
            },
        }
    }

    /// The automatic choice after [`Selection::NeedsContractGroups`] with `outright`, by the
    /// token contract's `memberships` read from Platform. The signer is asked only about the
    /// keys bound to a group that holds the token or its whole contract, then about TRANSFER
    /// keys when no AUTHENTICATION key is eligible.
    pub(crate) fn finish_selection<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
        outright: Result<Option<&'k IdentityPublicKey>, dash_sdk::Error>,
        memberships: &ContractGroupMembershipsForContract,
    ) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        let covered = |bounds: &SigningBoundsCheck| {
            matches!(
                bounds,
                SigningBoundsCheck::RequiresContractGroupMemberships {
                    contract_group_id,
                    members,
                    ..
                } if members
                    .iter()
                    .all(|member| memberships.group_covers(contract_group_id, member))
            )
        };
        let group_bound = self.pick(identity, signer, Purpose::AUTHENTICATION, covered);
        self.after_group_step(identity, signer, outright, group_bound)
    }

    /// The answer once the group-bound step gave `group_bound`: its key; else, when only
    /// group-bound keys are eligible and the signer can sign with none of them, its
    /// signer-unavailable error; else `outright`'s answer. Then the TRANSFER fallback.
    fn after_group_step<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
        outright: Result<Option<&'k IdentityPublicKey>, dash_sdk::Error>,
        group_bound: Result<Option<&'k IdentityPublicKey>, dash_sdk::Error>,
    ) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        let chosen = match (outright, group_bound) {
            (_, Ok(Some(key))) => Ok(Some(key)),
            (Ok(None), Err(error)) => Err(error),
            (outright, _) => outright,
        };
        self.transfer_fallback(identity, signer, chosen)
    }

    /// A lone token transfer or claim takes a TRANSFER key when no AUTHENTICATION key is
    /// eligible (`chosen` is `Ok(None)`); every other answer stands.
    fn transfer_fallback<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
        chosen: Result<Option<&'k IdentityPublicKey>, dash_sdk::Error>,
    ) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        match chosen {
            Ok(None) if self.purposes.contains(&Purpose::TRANSFER) => {
                self.pick(identity, signer, Purpose::TRANSFER, allowed)
            }
            chosen => chosen,
        }
    }

    /// The first key of the first purpose with one `signer` can sign with; when none can,
    /// the signer-unavailable error of the first purpose with an eligible key.
    fn select_in_purpose_order<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        let mut unavailable = None;
        for purpose in self.selectable_purposes() {
            match self.pick(identity, signer, purpose, allowed) {
                Ok(Some(key)) => return Ok(Some(key)),
                Ok(None) => {}
                Err(error) => {
                    unavailable.get_or_insert(error);
                }
            }
        }
        unavailable.map_or(Ok(None), Err)
    }

    fn pick<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
        purpose: Purpose,
        accept: impl Fn(&SigningBoundsCheck) -> bool,
    ) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        usable_signing_key_where(
            identity,
            signer,
            purpose,
            &self.security_levels,
            self.selection_key_types,
            self.scope,
            accept,
        )
    }

    /// [`select`](Self::select), with no eligible key refused as
    /// [`PlatformWalletError::NoUsableSigningKey`] for `transition` (see
    /// [`no_usable_key`](Self::no_usable_key)). Like [`select`](Self::select), it never takes
    /// a key bound to a contract group: for a token operation that refusal, or a TRANSFER
    /// key, can stand where the wallet signs with such a key; see
    /// [`select_with_contract_groups`](Self::select_with_contract_groups).
    pub fn select_or_refuse<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
        transition: &str,
    ) -> Result<&'k IdentityPublicKey, PlatformWalletError> {
        self.select(identity, signer)?
            .ok_or_else(|| self.no_usable_key(identity.id(), transition))
    }

    /// Check a key the caller chose by the rules the automatic choice applies, except that
    /// any key type Platform verifies is accepted and a key bound to a contract group is left
    /// to Platform, so a key Platform would refuse fails before anything is built or signed.
    /// Each refusal is the consensus error Platform returns for it, in Drive's order (see
    /// [`check_signing_key`](super::check_signing_key)); a withdrawal refuses an OWNER key
    /// with a chosen destination after the key's own checks and before its expiry. A key
    /// `signer` cannot sign with is refused with the signer-unavailable error.
    pub fn check(
        &self,
        key: &IdentityPublicKey,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<(), dash_sdk::Error> {
        check_signing_key_eligibility(
            key,
            &self.purposes,
            &self.security_levels,
            &PLATFORM_SIGNING_KEY_TYPES,
            self.scope,
        )?;
        validate_withdrawal_output_script(key, self.output_script.as_ref())
            .map_err(ConsensusError::from)?;
        check_expiry_and_signer(key, signer)
    }

    /// [`PlatformWalletError::NoUsableSigningKey`] for `identity_id`, which holds no key the
    /// automatic choice takes, to sign `transition` (named in the message, e.g. "a credit
    /// transfer"). It names the purposes, levels and key types that choice takes.
    pub fn no_usable_key(&self, identity_id: Identifier, transition: &str) -> PlatformWalletError {
        PlatformWalletError::NoUsableSigningKey {
            identity_id,
            purposes: self.selectable_purposes(),
            security_levels: self.security_levels.clone(),
            key_types: self.selection_key_types.to_vec(),
            transition: transition.to_string(),
        }
    }
}

/// A key the contract bounds let sign outright.
fn allowed(bounds: &SigningBoundsCheck) -> bool {
    *bounds == SigningBoundsCheck::Allowed
}

/// A key bound to a contract group.
fn group_bound(bounds: &SigningBoundsCheck) -> bool {
    matches!(
        bounds,
        SigningBoundsCheck::RequiresContractGroupMemberships { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::super::key_selection::tests::{bound_key, identity, key, signature_refusal_of};
    use super::super::signing_key::tests::{available, KeyFilter};
    use super::*;
    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use dpp::consensus::basic::identity::WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError;
    use dpp::consensus::signature::SignatureError;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contracts::SystemDataContract;
    use dpp::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::KeyID;
    use dpp::state_transition::batch_transition::batched_transition::token_burn_transition::TokenBurnTransition;
    use dpp::state_transition::batch_transition::batched_transition::token_claim_transition::TokenClaimTransition;
    use dpp::state_transition::batch_transition::batched_transition::token_transfer_transition::TokenTransferTransition;
    use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
    use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
    use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::data_contract_create_transition::{
        DataContractCreateTransitionV0, DataContractCreateTransitionV1,
    };
    use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransitionV0;
    use dpp::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dpp::state_transition::StateTransitionIdentitySigned;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::{PlatformVersion, TryIntoPlatformVersioned};
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// A document scope for tests that do not depend on which documents it names.
    fn some_document_type() -> DocumentSigningScope<'static> {
        DocumentSigningScope::Type {
            contract_id: Identifier::from([0x0D; 32]),
            document_type_name: "note",
        }
    }

    /// The purposes and, for each, the security levels `transition` takes, as consensus checks
    /// a signature.
    fn consensus_rule(
        transition: &impl StateTransitionIdentitySigned,
    ) -> Vec<(Purpose, Vec<SecurityLevel>)> {
        transition
            .purpose_requirement()
            .into_iter()
            .map(|purpose| (purpose, transition.security_level_requirement(purpose)))
            .collect()
    }

    /// The purposes and levels `requirement` takes, in the same shape.
    fn wallet_rule(requirement: &SigningRequirement<'_>) -> Vec<(Purpose, Vec<SecurityLevel>)> {
        requirement
            .purposes
            .iter()
            .map(|purpose| (*purpose, requirement.security_levels.clone()))
            .collect()
    }

    fn serialized_contract() -> DataContractInSerializationFormat {
        let platform_version = PlatformVersion::latest();
        load_system_data_contract(SystemDataContract::DPNS, platform_version)
            .expect("bundled DPNS contract")
            .try_into_platform_versioned(platform_version)
            .expect("the contract serializes")
    }

    #[test]
    fn should_take_the_purposes_and_levels_consensus_takes_for_a_contract_create() {
        let v0 = DataContractCreateTransitionV0 {
            data_contract: serialized_contract(),
            identity_nonce: 0,
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        };
        let v1 = DataContractCreateTransitionV1 {
            data_contract: serialized_contract(),
            identity_nonce: 0,
            contract_group: None,
            contract_group_memberships: Vec::new(),
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        };
        let wallet = wallet_rule(&SigningRequirement::contract_create(
            PlatformVersion::latest(),
        ));
        assert_eq!(wallet, consensus_rule(&v0));
        assert_eq!(wallet, consensus_rule(&v1));
    }

    #[test]
    fn should_take_the_purposes_and_levels_consensus_takes_for_a_contract_update() {
        let update = DataContractUpdateTransitionV0 {
            identity_contract_nonce: 0,
            data_contract: serialized_contract(),
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        };
        assert_eq!(
            wallet_rule(&SigningRequirement::contract_update(
                PlatformVersion::latest()
            )),
            consensus_rule(&update)
        );
    }

    #[test]
    fn should_take_the_purposes_and_levels_consensus_takes_for_an_identity_update() {
        assert_eq!(
            wallet_rule(&SigningRequirement::identity_update()),
            consensus_rule(&IdentityUpdateTransitionV0::default())
        );
    }

    #[test]
    fn should_take_the_purposes_and_levels_consensus_takes_for_a_credit_transfer() {
        let wallet = wallet_rule(&SigningRequirement::credit_transfer());
        assert_eq!(
            wallet,
            consensus_rule(&IdentityCreditTransferTransitionV0::default())
        );
        assert_eq!(
            wallet,
            consensus_rule(&IdentityCreditTransferToAddressesTransitionV0::default())
        );
    }

    #[test]
    fn should_take_the_purposes_and_levels_consensus_takes_for_a_withdrawal() {
        for output_script in [None, Some(CoreScript::new_p2pkh([7; 20]))] {
            assert_eq!(
                wallet_rule(&SigningRequirement::withdrawal(output_script)),
                consensus_rule(&IdentityCreditWithdrawalTransitionV1::default())
            );
        }
    }

    #[test]
    fn should_take_the_purposes_and_levels_consensus_takes_for_a_lone_token_transition() {
        for (action, transition) in [
            (
                TokenTransitionActionType::Burn,
                TokenTransition::Burn(TokenBurnTransition::V0(Default::default())),
            ),
            (
                TokenTransitionActionType::Transfer,
                TokenTransition::Transfer(TokenTransferTransition::V0(Default::default())),
            ),
            (
                TokenTransitionActionType::Claim,
                TokenTransition::Claim(TokenClaimTransition::V0(Default::default())),
            ),
        ] {
            let batch = BatchTransition::V1(BatchTransitionV1 {
                transitions: vec![BatchedTransition::Token(transition)],
                ..Default::default()
            });
            let combined = batch
                .combined_security_level_requirement(
                    None::<fn(Identifier, String) -> Result<SecurityLevel, dpp::ProtocolError>>,
                )
                .expect("the levels");
            // A key signs when its level is both a signature level for its purpose and one the
            // batch's contents require.
            let consensus: Vec<(Purpose, Vec<SecurityLevel>)> = batch
                .purpose_requirement()
                .into_iter()
                .map(|purpose| {
                    let levels = batch
                        .security_level_requirement(purpose)
                        .into_iter()
                        .filter(|level| combined.contains(level))
                        .collect();
                    (purpose, levels)
                })
                .collect();
            assert_eq!(
                wallet_rule(&SigningRequirement::token(
                    Identifier::from([0x70; 32]),
                    0,
                    action
                )),
                consensus,
                "{action:?}"
            );
        }
    }

    /// The automatic choice offers OWNER exactly when dpp's output-script rule lets an OWNER
    /// key sign the withdrawal.
    #[test]
    fn should_offer_an_owner_key_exactly_where_the_output_script_rule_accepts_it() {
        for output_script in [None, Some(CoreScript::new_p2pkh([7; 20]))] {
            let requirement = SigningRequirement::withdrawal(output_script.clone());
            for purpose in [Purpose::TRANSFER, Purpose::OWNER] {
                let mut signing_key = key(1, SecurityLevel::CRITICAL);
                signing_key.set_purpose(purpose);
                assert_eq!(
                    requirement.selectable_purposes().contains(&purpose),
                    validate_withdrawal_output_script(&signing_key, output_script.as_ref()).is_ok(),
                    "{purpose:?} with {output_script:?}"
                );
            }
        }
    }

    fn with_purpose(id: KeyID, purpose: Purpose) -> IdentityPublicKey {
        let mut signing_key = key(id, SecurityLevel::CRITICAL);
        signing_key.set_purpose(purpose);
        signing_key
    }

    fn picked(chosen: Result<Option<&IdentityPublicKey>, dash_sdk::Error>) -> Option<KeyID> {
        chosen.expect("no signer error").map(|key| key.id())
    }

    fn assert_unavailable(error: dash_sdk::Error) {
        assert!(
            error.to_string().contains(SIGNER_KEY_UNAVAILABLE_PREFIX),
            "{error:?}"
        );
    }

    /// A withdrawal to a chosen address passes over an OWNER key, and with no TRANSFER key
    /// reports the purposes it takes as TRANSFER alone; to the payout address an OWNER key
    /// signs when no TRANSFER key can.
    #[test]
    fn should_take_an_owner_key_only_for_a_withdrawal_to_the_payout_address() {
        let owner_only = identity(vec![with_purpose(1, Purpose::OWNER)]);
        let to_address = SigningRequirement::withdrawal(Some(CoreScript::new_p2pkh([7; 20])));
        assert_eq!(
            picked(to_address.select(&owner_only, &available(&[1]))),
            None
        );
        assert!(matches!(
            to_address.no_usable_key(owner_only.id(), "a credit withdrawal"),
            PlatformWalletError::NoUsableSigningKey { purposes, .. }
                if purposes == [Purpose::TRANSFER]
        ));
        let to_payout = SigningRequirement::withdrawal(None);
        assert_eq!(
            picked(to_payout.select(&owner_only, &available(&[1]))),
            Some(1)
        );

        let both = identity(vec![
            with_purpose(1, Purpose::OWNER),
            with_purpose(2, Purpose::TRANSFER),
        ]);
        assert_eq!(
            picked(to_payout.select(&both, &available(&[1, 2]))),
            Some(2)
        );
        assert_eq!(picked(to_payout.select(&both, &available(&[1]))), Some(1));
    }

    /// An explicit OWNER key with a chosen destination is refused with the consensus
    /// output-script error, ahead of its expiry, as Drive orders them; the key's own checks
    /// still come first.
    #[test]
    fn should_refuse_an_explicit_owner_key_with_a_destination_before_its_expiry() {
        let output_script = CoreScript::new_p2pkh([7; 20]);
        let requirement = SigningRequirement::withdrawal(Some(output_script.clone()));
        let expired_owner = with_purpose(3, Purpose::OWNER).with_limits(None, Some(1));
        let refusal = requirement
            .check(&expired_owner, &available(&[3]))
            .unwrap_err();
        assert_eq!(
            refusal.consensus_error(),
            Some(&ConsensusError::from(
                WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError::new(output_script, 3,),
            ))
        );
        let mut high_owner = with_purpose(4, Purpose::OWNER);
        high_owner.set_security_level(SecurityLevel::HIGH);
        let refusal = requirement
            .check(&high_owner, &available(&[4]))
            .unwrap_err();
        assert!(
            matches!(
                signature_refusal_of(&refusal),
                Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                    _
                ))
            ),
            "a HIGH key is refused for its level first: {refusal:?}"
        );
        SigningRequirement::withdrawal(None)
            .check(&with_purpose(5, Purpose::OWNER), &available(&[5]))
            .expect("an OWNER key pays the payout address");
    }

    fn token(action: TokenTransitionActionType) -> SigningRequirement<'static> {
        SigningRequirement::token(Identifier::from([0x70; 32]), 0, action)
    }

    /// A lone token transfer takes a TRANSFER key only when no AUTHENTICATION key is
    /// eligible: an eligible one the signer cannot reach ends the choice with the signer's
    /// error. A mint never takes a TRANSFER key.
    #[test]
    fn should_take_a_transfer_key_for_a_token_transfer_only_when_no_authentication_key_is_eligible()
    {
        let transfer = token(TokenTransitionActionType::Transfer);
        let transfer_only = identity(vec![with_purpose(2, Purpose::TRANSFER)]);
        assert_eq!(
            picked(transfer.select(&transfer_only, &available(&[2]))),
            Some(2)
        );
        assert_eq!(
            picked(token(TokenTransitionActionType::Mint).select(&transfer_only, &available(&[2]))),
            None
        );
        let both = identity(vec![
            key(1, SecurityLevel::CRITICAL),
            with_purpose(2, Purpose::TRANSFER),
        ]);
        assert_eq!(picked(transfer.select(&both, &available(&[1, 2]))), Some(1));
        assert_unavailable(transfer.select(&both, &available(&[2])).unwrap_err());
        assert!(matches!(
            transfer.no_usable_key(both.id(), "a token transition"),
            PlatformWalletError::NoUsableSigningKey { purposes, security_levels, key_types, .. }
                if purposes == [Purpose::AUTHENTICATION, Purpose::TRANSFER]
                    && security_levels == [SecurityLevel::CRITICAL]
                    && key_types == WALLET_SIGNING_KEY_TYPES
        ));
    }

    /// A key bound to a contract group holding the token signs a token transfer before a
    /// TRANSFER key once the groups are read; without them it is never taken.
    #[test]
    fn should_take_a_covering_group_bound_key_before_a_transfer_key_once_the_groups_are_read() {
        let group = Identifier::from([0x77; 32]);
        let holder = identity(vec![
            bound_key(
                1,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::ContractGroup { id: group }),
            ),
            with_purpose(2, Purpose::TRANSFER),
        ]);
        let transfer = token(TokenTransitionActionType::Transfer);
        let signer = available(&[1, 2]);
        assert!(transfer.needs_contract_groups(&holder));
        let holding = ContractGroupMembershipsForContract {
            tokens: BTreeMap::from([(0, [group].into())]),
            ..Default::default()
        };
        assert_eq!(
            picked(transfer.select_with_contract_groups(&holder, &signer, &holding)),
            Some(1)
        );
        assert_eq!(
            picked(transfer.select_with_contract_groups(&holder, &signer, &Default::default())),
            Some(2),
            "the group holds nothing of the token's contract"
        );
        assert_eq!(picked(transfer.select(&holder, &signer)), Some(2));
    }

    /// The choice stops before the groups only when no key Platform authorizes outright can
    /// sign, and asks the signer nothing about a group-bound key before then.
    #[test]
    fn should_stop_before_the_contract_groups_only_when_no_outright_key_signs() {
        let group = Identifier::from([0x77; 32]);
        let holder = identity(vec![
            key(1, SecurityLevel::CRITICAL),
            bound_key(
                2,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::ContractGroup { id: group }),
            ),
        ]);
        let burn = token(TokenTransitionActionType::Burn);
        let asked = Mutex::new(Vec::new());
        let signer = KeyFilter(|key: &IdentityPublicKey| {
            asked.lock().unwrap().push(key.id());
            false
        });
        assert!(matches!(
            burn.begin_selection(&holder, &signer),
            Selection::NeedsContractGroups(Err(_))
        ));
        assert_eq!(*asked.lock().unwrap(), [1]);
        assert!(matches!(
            burn.begin_selection(&holder, &available(&[1])),
            Selection::Done(Ok(Some(chosen))) if chosen.id() == 1
        ));
        let no_group_key = identity(vec![key(1, SecurityLevel::CRITICAL)]);
        assert!(!burn.needs_contract_groups(&no_group_key));
        assert!(matches!(
            burn.begin_selection(&no_group_key, &available(&[])),
            Selection::Done(Err(_))
        ));
        assert!(
            !SigningRequirement::document(SecurityLevel::HIGH, some_document_type())
                .needs_contract_groups(&holder),
            "only a token operation takes a group-bound key"
        );
    }

    /// Several document types signed by one key take the levels of the strongest of their
    /// requirements, as consensus takes for the batch.
    #[test]
    fn should_take_the_levels_of_the_strongest_document_type_requirement() {
        let levels = |requirements: &[SecurityLevel]| {
            SigningRequirement::document_types(requirements.iter().copied(), some_document_type())
                .security_levels
        };
        assert_eq!(
            levels(&[SecurityLevel::HIGH]),
            SecurityLevel::HIGH.document_signing_levels()
        );
        assert_eq!(
            levels(&[
                SecurityLevel::MEDIUM,
                SecurityLevel::HIGH,
                SecurityLevel::CRITICAL
            ]),
            [SecurityLevel::CRITICAL]
        );
        for requirements in [
            [SecurityLevel::MASTER, SecurityLevel::HIGH],
            [SecurityLevel::HIGH, SecurityLevel::MASTER],
        ] {
            assert_eq!(levels(&requirements), [SecurityLevel::MASTER]);
        }
        assert_eq!(levels(&[]), []);
    }

    /// No eligible key is refused as `NoUsableSigningKey` naming the identity, the transition
    /// and what the automatic choice takes.
    #[test]
    fn should_refuse_no_eligible_key_naming_what_the_choice_takes() {
        let master_only = identity(vec![key(1, SecurityLevel::MASTER)]);
        let refusal = SigningRequirement::contract_create(PlatformVersion::latest())
            .select_or_refuse(
                &master_only,
                &available(&[1]),
                "a contract-create state transition",
            )
            .unwrap_err();
        assert!(matches!(
            refusal,
            PlatformWalletError::NoUsableSigningKey {
                identity_id,
                purposes,
                security_levels,
                key_types,
                transition,
            } if identity_id == master_only.id()
                && purposes == [Purpose::AUTHENTICATION]
                && security_levels == [SecurityLevel::CRITICAL, SecurityLevel::HIGH]
                && key_types == WALLET_SIGNING_KEY_TYPES
                && transition == "a contract-create state transition"
        ));
    }

    /// When the only AUTHENTICATION key the token's group covers cannot be reached by the
    /// signer, the choice ends with the signer's error: a TRANSFER key is taken only when no
    /// AUTHENTICATION key is eligible.
    #[test]
    fn should_not_fall_back_to_a_transfer_key_past_an_unavailable_covering_group_bound_key() {
        let group = Identifier::from([0x77; 32]);
        let holder = identity(vec![
            bound_key(
                1,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::ContractGroup { id: group }),
            ),
            with_purpose(2, Purpose::TRANSFER),
        ]);
        let holding = ContractGroupMembershipsForContract {
            tokens: BTreeMap::from([(0, [group].into())]),
            ..Default::default()
        };
        assert_unavailable(
            token(TokenTransitionActionType::Transfer)
                .select_with_contract_groups(&holder, &available(&[2]), &holding)
                .unwrap_err(),
        );
    }

    /// An explicit identity-update key is checked by consensus's rule: any MASTER
    /// AUTHENTICATION key of a type Platform verifies, BLS12_381 included, and no key of
    /// another level or with contract bounds.
    #[test]
    fn should_check_an_explicit_identity_update_key_by_the_consensus_rule() {
        let update = SigningRequirement::identity_update();
        let mut bls_master = key(1, SecurityLevel::MASTER);
        bls_master.set_key_type(KeyType::BLS12_381);
        update
            .check(&bls_master, &available(&[1]))
            .expect("a BLS12_381 MASTER key signs an identity update");
        let refusal = update
            .check(&key(2, SecurityLevel::HIGH), &available(&[2]))
            .unwrap_err();
        assert!(
            matches!(
                signature_refusal_of(&refusal),
                Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                    _
                ))
            ),
            "{refusal:?}"
        );
        let bound_master = bound_key(
            3,
            SecurityLevel::MASTER,
            Some(ContractBounds::SingleContract {
                id: Identifier::from([0x0C; 32]),
            }),
        );
        let refusal = update.check(&bound_master, &available(&[3])).unwrap_err();
        assert!(
            matches!(
                signature_refusal_of(&refusal),
                Some(SignatureError::ContractBoundedKeyNonBatchError(_))
            ),
            "{refusal:?}"
        );
    }
}
