//! What a key must be to sign each kind of state transition the wallet sends, stated once
//! per operation and used for the wallet's own choice, for a key a caller chose, and for the
//! error when no key qualifies.

use dash_sdk::dapi_client::transport::TransportError;
use dash_sdk::dapi_client::DapiClientError;
use dash_sdk::dapi_grpc::tonic::Code;
use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dash_sdk::platform::emergency_switches::{
    EmergencySwitch, EmergencySwitchEffect, EmergencySwitchSnapshot, StoppedKeyTypes,
};
use dash_sdk::platform::transition::update_identity::{
    update_signing_key as sdk_update_signing_key, UpdateSigningKey,
};
use dash_sdk::Sdk;
use dpp::consensus::state::emergency_switch::state_transition_refused_by_emergency_switch_error::StateTransitionRefusedByEmergencySwitchError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::TokenContractPosition;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::identity_credit_withdrawal_transition::methods::validate_withdrawal_output_script;
use dpp::version::PlatformVersion;
use std::future::Future;

use super::key_selection::{
    check_expiry_and_signer, check_identity_signed_key, check_key_scope, has_eligible_key_where,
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
/// It takes a key of a type an emergency switch stops (`Sdk::stopped_key_types`) only when no
/// key of another type can sign, whatever its purpose or step: Platform refuses a transition
/// signed with one, and the refusal is then Platform's to give. [`check`](Self::check)
/// accepts any key type Platform verifies, except one a proved read made for the check shows
/// stopped.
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
    /// A withdrawal, which Platform also holds to [`EmergencySwitch::StopTransfersToCore`].
    transfers_to_core: bool,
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
    /// Each purpose in order, the next only when no key of the previous one of a type no
    /// switch stops can sign; a key of a stopped type, of the first purpose with one, only
    /// when no key of another type, of any purpose, can sign.
    PurposesInOrder,
    /// A token operation: an AUTHENTICATION key Platform authorizes outright, else one bound
    /// to a contract group that holds the token, else, for a lone transfer or claim and only
    /// when no AUTHENTICATION key is eligible, a TRANSFER key; among the key types no switch
    /// stops first, then among every type, each pass reading the groups for itself.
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
    /// No key Platform authorizes outright can sign in a pass, and a key bound to a contract
    /// group is eligible: [`SigningRequirement::finish_selection`] continues with the groups
    /// read for that pass, and may stop again for the next.
    NeedsContractGroups(GroupStep<'k>),
}

/// Where a token choice stopped for the contract groups: the pass it is in and the answer of
/// the keys that pass already asked about.
#[derive(Debug)]
pub(crate) struct GroupStep<'k> {
    pass: TokenPass,
    outright: Result<Option<&'k IdentityPublicKey>, dash_sdk::Error>,
}

/// The key types a pass of a token choice takes: first every type no emergency switch stops,
/// then, only when no key of those can sign, every type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenPass {
    WorkingTypes,
    EveryType,
}

/// What a token pass does at its contract-group step.
#[derive(Clone, Copy)]
enum Groups<'g> {
    /// Stop for the caller to read them ([`Selection::NeedsContractGroups`]).
    Unread,
    /// Take no key bound to a contract group ([`SigningRequirement::select`]).
    Ignored,
    /// Take a key whose group these memberships say holds the token.
    Read(&'g ContractGroupMembershipsForContract),
}

const CREDIT_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

const TOKEN_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

impl<'k> Selection<'k> {
    /// The answer of a choice that takes no key bound to a contract group
    /// ([`SigningRequirement::select`]), which never stops for the groups: a stop would hold
    /// the answer of the keys asked about. A choice that reads the groups continues from each
    /// stop with [`SigningRequirement::finish_selection`] until [`Selection::Done`].
    fn answer(self) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        match self {
            Selection::Done(chosen) => chosen,
            Selection::NeedsContractGroups(step) => step.outright,
        }
    }
}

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
            transfers_to_core: false,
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
    /// For the payout address the automatic choice takes a TRANSFER key of a type no emergency
    /// switch stops, then such an OWNER key, then a TRANSFER key of a stopped type, then an
    /// OWNER key of one; for a chosen destination, only a TRANSFER key.
    pub fn withdrawal(output_script: Option<CoreScript>) -> Self {
        Self {
            output_script,
            transfers_to_core: true,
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
    /// [`check`](Self::check) accepts any of [`PLATFORM_SIGNING_KEY_TYPES`] whose emergency
    /// switch a read made for it does not show paused or off.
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
    /// the signer cannot reach any of them. `stopped` holds the key types an emergency switch
    /// stops (`Sdk::stopped_key_types`): a key of one is taken only when no other can sign.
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
        stopped: &StoppedKeyTypes,
    ) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        let selection = match self.choice {
            Choice::Token => self.token_choice(
                identity,
                signer,
                stopped,
                TokenPass::WorkingTypes,
                None,
                Groups::Ignored,
            ),
            Choice::PurposesInOrder | Choice::IdentityUpdate => {
                self.begin_selection(identity, signer, stopped)
            }
        };
        selection.answer()
    }

    /// [`select`](Self::select) for a token operation that may also take a key bound to a
    /// contract group, when `memberships`, the token contract's contract groups as Platform
    /// records them, say its group holds the token or its whole contract. Such a key is taken
    /// only when no key Platform authorizes outright can sign in the same pass: the key types
    /// outside `stopped` first, then every type, so a group-bound key of a type no switch stops
    /// comes before an outright key of a stopped one. Both passes take `memberships`. Only a
    /// token operation takes a group-bound key; for any other requirement this is
    /// [`select`](Self::select).
    /// [`needs_contract_groups`](Self::needs_contract_groups) tells whether the memberships
    /// can change the answer.
    pub fn select_with_contract_groups<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
        memberships: &ContractGroupMembershipsForContract,
        stopped: &StoppedKeyTypes,
    ) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        let mut selection = self.begin_selection(identity, signer, stopped);
        loop {
            match selection {
                Selection::Done(chosen) => return chosen,
                Selection::NeedsContractGroups(step) => {
                    selection = self.finish_selection(identity, signer, step, memberships, stopped)
                }
            }
        }
    }

    /// Whether the contract groups can change the automatic choice for `identity`: this is a
    /// token operation and `identity` holds an eligible key bound to a contract group. A key
    /// with an expiry counts as expired when the clock cannot be read.
    pub fn needs_contract_groups(&self, identity: &Identity) -> bool {
        self.choice == Choice::Token && self.has_group_bound_key(identity, self.selection_key_types)
    }

    /// Whether `identity` holds an eligible AUTHENTICATION key of one of `key_types` bound to
    /// a contract group.
    fn has_group_bound_key(&self, identity: &Identity, key_types: &[KeyType]) -> bool {
        has_eligible_key_where(
            identity,
            Purpose::AUTHENTICATION,
            &self.security_levels,
            key_types,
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
        stopped: &StoppedKeyTypes,
    ) -> Selection<'k> {
        match self.choice {
            Choice::PurposesInOrder => {
                Selection::Done(self.select_in_purpose_order(identity, signer, stopped))
            }
            Choice::IdentityUpdate => {
                Selection::Done(match sdk_update_signing_key(identity, signer, stopped) {
                    UpdateSigningKey::Signable(key) => Ok(Some(key)),
                    // The SDK already asked the signer about each eligible key.
                    UpdateSigningKey::NotSignable(key) => Err(signing_key_unavailable(key)),
                    UpdateSigningKey::NoEligibleKey => Ok(None),
                })
            }
            Choice::Token => self.token_choice(
                identity,
                signer,
                stopped,
                TokenPass::WorkingTypes,
                None,
                Groups::Unread,
            ),
        }
    }

    /// The automatic choice after [`Selection::NeedsContractGroups`] stopped at `step`, by the
    /// token contract's `memberships` read from Platform for that step's pass. The signer is
    /// asked only about the keys bound to a group that holds the token or its whole contract,
    /// then about TRANSFER keys when no AUTHENTICATION key is eligible. When no key of a type
    /// outside `stopped` can sign, the pass of every type follows and stops again for its own
    /// read of the groups where a group-bound key is eligible.
    pub(crate) fn finish_selection<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
        step: GroupStep<'k>,
        memberships: &ContractGroupMembershipsForContract,
        stopped: &StoppedKeyTypes,
    ) -> Selection<'k> {
        self.token_choice(
            identity,
            signer,
            stopped,
            step.pass,
            Some(step.outright),
            Groups::Read(memberships),
        )
    }

    /// A token choice from `pass`, resumed after its outright step when `outright` holds that
    /// step's answer. Each pass takes an AUTHENTICATION key Platform authorizes outright; else
    /// one bound to a contract group that holds the token, by `groups`; else, for a lone
    /// transfer or claim and only when no AUTHENTICATION key is eligible, a TRANSFER key. The
    /// first pass takes the key types outside `stopped`; when it finds no key the signer can
    /// sign with, a pass of every type follows, so a key of a stopped type signs only when no
    /// other can, whichever step would find that other. Groups read for the first pass stop
    /// the pass of every type at its group step, for a read of its own.
    fn token_choice<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
        stopped: &StoppedKeyTypes,
        mut pass: TokenPass,
        mut outright: Option<Result<Option<&'k IdentityPublicKey>, dash_sdk::Error>>,
        mut groups: Groups<'_>,
    ) -> Selection<'k> {
        loop {
            let key_types = self.pass_key_types(pass, stopped);
            let outright = match outright.take() {
                Some(outright) => outright,
                None => match self.pick_token_key(
                    identity,
                    signer,
                    Purpose::AUTHENTICATION,
                    &key_types,
                    allowed,
                ) {
                    Ok(Some(key)) => return Selection::Done(Ok(Some(key))),
                    outright => outright,
                },
            };
            let group_bound = if self.has_group_bound_key(identity, &key_types) {
                match groups {
                    Groups::Unread => {
                        return Selection::NeedsContractGroups(GroupStep { pass, outright })
                    }
                    Groups::Ignored => Ok(None),
                    Groups::Read(memberships) => self.pick_token_key(
                        identity,
                        signer,
                        Purpose::AUTHENTICATION,
                        &key_types,
                        covered_by(memberships),
                    ),
                }
            } else {
                Ok(None)
            };
            // The group-bound key; else, when only group-bound keys are eligible and the
            // signer can sign with none of them, their signer-unavailable error; else the
            // outright step's answer.
            let chosen = match (outright, group_bound) {
                (_, Ok(Some(key))) => Ok(Some(key)),
                (Ok(None), Err(error)) => Err(error),
                (outright, _) => outright,
            };
            let chosen = match chosen {
                Ok(None) if self.purposes.contains(&Purpose::TRANSFER) => {
                    self.pick_token_key(identity, signer, Purpose::TRANSFER, &key_types, allowed)
                }
                chosen => chosen,
            };
            if pass == TokenPass::WorkingTypes
                && !matches!(chosen, Ok(Some(_)))
                && self.stops_a_selection_type(stopped)
            {
                pass = TokenPass::EveryType;
                if let Groups::Read(_) = groups {
                    groups = Groups::Unread;
                }
                continue;
            }
            return Selection::Done(chosen);
        }
    }

    /// The key types a token `pass` takes, in order of preference.
    fn pass_key_types(&self, pass: TokenPass, stopped: &StoppedKeyTypes) -> Vec<KeyType> {
        self.selection_key_types
            .iter()
            .copied()
            .filter(|key_type| pass == TokenPass::EveryType || !stopped.contains(*key_type))
            .collect()
    }

    /// Whether `stopped` holds a key type the automatic choice takes: with only another type
    /// stopped, the first token pass already takes every type.
    fn stops_a_selection_type(&self, stopped: &StoppedKeyTypes) -> bool {
        self.selection_key_types
            .iter()
            .any(|key_type| stopped.contains(*key_type))
    }

    /// The first key of `purpose` and one of `key_types` the signer can sign with, in
    /// [`usable_signing_key`](super::usable_signing_key)'s order without its stopped-type step:
    /// the token passes apply that step.
    fn pick_token_key<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
        purpose: Purpose,
        key_types: &[KeyType],
        accept: impl Fn(&SigningBoundsCheck) -> bool,
    ) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        usable_signing_key_where(
            identity,
            signer,
            purpose,
            &self.security_levels,
            key_types,
            self.scope,
            &StoppedKeyTypes::none(),
            accept,
        )
    }

    /// The first key of the first purpose with one of a type outside `stopped` that `signer`
    /// can sign with; else the first key of a stopped type it can sign with, of the first
    /// purpose with one; when it can sign with none, the signer-unavailable error of the first
    /// purpose with an eligible key.
    fn select_in_purpose_order<'k>(
        &self,
        identity: &'k Identity,
        signer: &impl Signer<IdentityPublicKey>,
        stopped: &StoppedKeyTypes,
    ) -> Result<Option<&'k IdentityPublicKey>, dash_sdk::Error> {
        let mut unavailable = None;
        let mut of_a_stopped_type = None;
        for purpose in self.selectable_purposes() {
            match usable_signing_key_where(
                identity,
                signer,
                purpose,
                &self.security_levels,
                self.selection_key_types,
                self.scope,
                stopped,
                allowed,
            ) {
                Ok(Some(key)) if stopped.contains(key.key_type()) => {
                    of_a_stopped_type.get_or_insert(key);
                }
                Ok(Some(key)) => return Ok(Some(key)),
                Ok(None) => {}
                Err(error) => {
                    unavailable.get_or_insert(error);
                }
            }
        }
        match of_a_stopped_type {
            Some(key) => Ok(Some(key)),
            None => unavailable.map_or(Ok(None), Err),
        }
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
        stopped: &StoppedKeyTypes,
    ) -> Result<&'k IdentityPublicKey, PlatformWalletError> {
        self.select(identity, signer, stopped)?
            .ok_or_else(|| self.no_usable_key(identity.id(), transition))
    }

    /// Check a key the caller chose by the rules the automatic choice applies, except that
    /// any key type Platform verifies is accepted unless `switches` stops it, and a key bound
    /// to a contract group is left to Platform, so a key Platform would refuse fails before
    /// anything is built or signed. Each refusal is the consensus error Platform returns for
    /// it, in Drive's order (see [`check_signing_key`](super::check_signing_key)): the key's
    /// identity-signed checks and, for a transition other than a batch, its contract bounds
    /// and limits and a withdrawal's refusal of an OWNER key with a chosen destination; then
    /// Platform's [`StateTransitionRefusedByEmergencySwitchError`] when `switches` shows the
    /// switch of the key's type paused or off, naming, as Platform does, the first in id order
    /// of that switch and, for a withdrawal, the switch of transfers to Core; then a batch's
    /// levels and contract bounds; then the key's expiry. A key `signer` cannot sign with is
    /// refused with the signer-unavailable error. The switches that gate what the transition
    /// carries, as the keys it adds or a shielded bundle, are left to Platform.
    ///
    /// `switches` is a proved read made for this check ([`Sdk::emergency_switch_snapshot`]),
    /// worth making only when [`Sdk::stopped_key_types`] counts the key's type stopped. Pass
    /// `None`, which refuses no key type and leaves the switches to Platform, when no read was
    /// made or it failed, when the SDK no longer counts the type stopped once it is in, and
    /// when it answered from a block below the SDK's freshness baseline
    /// ([`Sdk::last_seen_height`]).
    pub fn check(
        &self,
        key: &IdentityPublicKey,
        signer: &impl Signer<IdentityPublicKey>,
        switches: Option<&EmergencySwitchSnapshot>,
    ) -> Result<(), dash_sdk::Error> {
        check_identity_signed_key(
            key,
            &self.purposes,
            &self.security_levels,
            &PLATFORM_SIGNING_KEY_TYPES,
            self.scope,
        )?;
        let batch = !self.scope.is_non_batch();
        if !batch {
            check_key_scope(key, &self.security_levels, self.scope)?;
        }
        validate_withdrawal_output_script(key, self.output_script.as_ref())
            .map_err(ConsensusError::from)?;
        refuse_a_stopped_key_type(key, switches, self.transfers_to_core)?;
        if batch {
            check_key_scope(key, &self.security_levels, self.scope)?;
        }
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

/// The emergency switches [`SigningRequirement::check`] holds `key`, a key the caller chose, to:
/// a proved read made now (`Sdk::emergency_switch_snapshot`), only when the SDK counts the
/// key's type as stopped (`Sdk::stopped_key_types`). The SDK reads the switches again only after
/// a refusal, so its count can be stale; the read keeps a type switched back on from being
/// refused. `None`, which refuses no key type, when the type is not counted stopped, which asks
/// nothing, when the read fails, when the SDK no longer counts the type stopped once the
/// read is in, as when another read answered from a later block allows it, or when the read
/// answered from a block below the SDK's freshness baseline (`Sdk::last_seen_height`): Platform
/// then decides.
pub(crate) async fn switches_for_check(
    sdk: &Sdk,
    key: &IdentityPublicKey,
) -> Option<EmergencySwitchSnapshot> {
    switches_read_for_check(sdk, key, sdk.emergency_switch_snapshot()).await
}

/// [`switches_for_check`] with the proved read made by `read`.
async fn switches_read_for_check(
    sdk: &Sdk,
    key: &IdentityPublicKey,
    read: impl Future<Output = Result<EmergencySwitchSnapshot, dash_sdk::Error>>,
) -> Option<EmergencySwitchSnapshot> {
    if !sdk.stopped_key_types().contains(key.key_type()) {
        return None;
    }
    let read = read
        .await
        .inspect_err(|error| {
            tracing::debug!(key_id = key.id(), grpc_code = ?grpc_code(error),
                "emergency switch read for a chosen signing key failed; Platform decides");
        })
        .ok()?;
    if !sdk.stopped_key_types().contains(key.key_type()) {
        tracing::debug!(
            key_id = key.id(),
            block_height = read.block_height(),
            "SDK counts a chosen signing key's type no longer stopped after its switch read; Platform decides"
        );
        return None;
    }
    let last_seen_height = sdk.last_seen_height();
    if read.block_height() < last_seen_height {
        tracing::debug!(
            key_id = key.id(),
            block_height = read.block_height(),
            last_seen_height,
            "switch read for a chosen signing key answered below the SDK's freshness baseline height; Platform decides"
        );
        return None;
    }
    Some(read)
}

/// The gRPC status code a node failed a request with: logged in place of the error, whose
/// message the node wrote.
fn grpc_code(error: &dash_sdk::Error) -> Option<Code> {
    let dash_sdk::Error::DapiClientError(error) = error else {
        return None;
    };
    let transport = if let DapiClientError::Transport(transport) = error {
        transport
    } else if let DapiClientError::NoAvailableAddressesToRetry(transport) = error {
        transport.as_ref()
    } else {
        return None;
    };
    let TransportError::Grpc(status) = transport;
    Some(status.code())
}

/// Platform's refusal of a transition signed with `key` when `switches` shows the switch of its
/// type paused or off. Like Platform's, it names the first in id order of that switch and, for a
/// withdrawal (`transfers_to_core`), the switch of transfers to Core, which comes first. The
/// switches that gate the transition's payload are left to Platform.
fn refuse_a_stopped_key_type(
    key: &IdentityPublicKey,
    switches: Option<&EmergencySwitchSnapshot>,
    transfers_to_core: bool,
) -> Result<(), dash_sdk::Error> {
    let key_type_switch = EmergencySwitch::for_key_type(key.key_type());
    // In id order, as the snapshot lists them.
    let stopping: Vec<_> = switches
        .map(EmergencySwitchSnapshot::switches)
        .unwrap_or_default()
        .iter()
        .filter(|entry| {
            entry.switch() == key_type_switch
                || (transfers_to_core && entry.switch() == EmergencySwitch::StopTransfersToCore)
        })
        .filter_map(|entry| match entry.effect() {
            EmergencySwitchEffect::Allowed => None,
            EmergencySwitchEffect::Paused { until_ms } => Some((entry.switch(), Some(until_ms))),
            EmergencySwitchEffect::Off { .. } => Some((entry.switch(), None)),
        })
        .collect();
    if !stopping
        .iter()
        .any(|(switch, _)| *switch == key_type_switch)
    {
        return Ok(());
    }
    let Some(&(switch, paused_until_ms)) = stopping.first() else {
        return Ok(());
    };
    Err(
        ConsensusError::from(StateTransitionRefusedByEmergencySwitchError::new(
            switch,
            paused_until_ms,
        ))
        .into(),
    )
}

/// A key the contract bounds let sign outright.
fn allowed(bounds: &SigningBoundsCheck) -> bool {
    *bounds == SigningBoundsCheck::Allowed
}

/// A key bound to a contract group that `memberships`, a token contract's groups as Platform
/// records them, say holds every member the key's bounds name.
fn covered_by(
    memberships: &ContractGroupMembershipsForContract,
) -> impl Fn(&SigningBoundsCheck) -> bool + '_ {
    move |bounds| {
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
    }
}

/// A key bound to a contract group.
fn group_bound(bounds: &SigningBoundsCheck) -> bool {
    matches!(
        bounds,
        SigningBoundsCheck::RequiresContractGroupMemberships { .. }
    )
}

#[cfg(test)]
mod tests;
