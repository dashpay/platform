use super::bundle::{authorize, validate};
use super::intent::{BatchAttempt, BatchIntent};
use super::item::{assign_nonce, Requirements};
use super::{BatchBundleSigner, BatchError, BatchItem};
use crate::internal_cache::IdentityContractPair;
use crate::platform::transition::broadcast::WaitPolicy;
use crate::platform::transition::broadcast_request::{checked_broadcast_request, witness_limit};
use crate::platform::transition::contract_user_moderation::ensure_provider_resolves_contract;
use crate::platform::transition::fee_shares::fee_shares_requirement;
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk};
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::fee::Credits;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{signer::Signer, IdentityPublicKey};
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::split_form::{
    split_transaction_len, DecodedStateTransition, RawStateTransition, SlotDeclaration,
    SplitStateTransition, SplitStateTransitionV0, StateTransitionForm, StateTransitionInForm,
};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use std::collections::{BTreeMap, BTreeSet};

/// Builds one atomic transition. The caller supplies the owner's known balance
/// and, if available, the verified witness limit for the intended height.
/// A node may require a higher reserve than the local minimum.
pub struct BatchBuilder<'a> {
    owner: Identifier,
    balance: Credits,
    items: Vec<BatchItem<'a>>,
    witness_limit: Option<u64>,
    settings: PutSettings,
}

impl<'a> BatchBuilder<'a> {
    pub fn new(owner: Identifier, balance: Credits) -> Self {
        Self {
            owner,
            balance,
            items: vec![],
            witness_limit: None,
            settings: PutSettings::default(),
        }
    }

    pub fn with_item(mut self, item: BatchItem<'a>) -> Self {
        self.items.push(item);
        self
    }

    pub fn with_settings(mut self, settings: PutSettings) -> Self {
        self.settings = settings;
        self
    }

    pub fn with_verified_max_witness_bytes(mut self, bytes: u64) -> Self {
        self.witness_limit = Some(bytes);
        self
    }

    pub async fn build<'s, S: Signer<IdentityPublicKey>>(
        self,
        sdk: &'s Sdk,
        key: &IdentityPublicKey,
        signer: &S,
        bundle: Option<&dyn BatchBundleSigner>,
    ) -> Result<BatchIntent<'s>, BatchError> {
        // A fee share item is judged with the tables of protocol version 16, which an SDK
        // that has not heard from the network yet does not hold: the network is asked first,
        // before the version to build at is read, and before a nonce is reserved.
        if self
            .items
            .iter()
            .any(|item| matches!(item, BatchItem::Share(_)))
        {
            sdk.establish_protocol_requirement(
                fee_shares_requirement(),
                Some(self.settings.request_settings),
            )
            .await?;
        }
        let mut intent = self
            .build_at(sdk, key, signer, bundle, sdk.version())
            .await?;
        // A proved nonce read can reveal receipt support while building a cold SDK's
        // first batch. Freeze the wait policy separately from the signing tables.
        let observed = sdk.version();
        if observed.protocol_version > intent.protocol_version() {
            intent.wait_policy = WaitPolicy::for_intent(observed);
        }
        Ok(intent)
    }

    pub(super) async fn build_at<'s, S: Signer<IdentityPublicKey>>(
        self,
        sdk: &'s Sdk,
        key: &IdentityPublicKey,
        signer: &S,
        bundle: Option<&dyn BatchBundleSigner>,
        platform_version: &'s PlatformVersion,
    ) -> Result<BatchIntent<'s>, BatchError> {
        let witness_limit = witness_limit(self.witness_limit, platform_version);
        let form = if witness_limit > 0 {
            StateTransitionForm::Split
        } else {
            StateTransitionForm::Legacy
        };
        let mut requirements = Requirements::new();
        let transitions = self
            .items
            .into_iter()
            .map(|item| item.prepare(self.owner, &mut requirements, platform_version))
            .collect::<Result<Vec<_>, _>>()?;
        let mut batch = BatchTransitionV1 {
            transitions,
            owner_id: self.owner,
            signature_public_key_id: key.id(),
            user_fee_increase: self.settings.user_fee_increase.unwrap_or_default(),
            signature: Default::default(),
        };
        let Some(first) = batch.transitions.first() else {
            return Err(Error::InvalidRequest("a batch requires at least one item".into()).into());
        };
        BatchTransition::V1(batch.clone())
            .validate_batch_count_v1(platform_version)
            .map_err(|e| BatchError::refusal(e.into(), None, None, None))?;
        // The proof of a fee share item is checked through the contract the context provider
        // resolves, and the item is built without the contract. So a contract the provider
        // does not hold is fetched here: after the count of the items was held to dpp's
        // limit, which reads nothing, and before a nonce is reserved. One that does not exist
        // is refused here, where Platform would refuse the batch with a fee.
        let share_contracts: BTreeSet<Identifier> = batch
            .transitions
            .iter()
            .filter_map(|item| match item {
                BatchedTransition::Share(share) => Some(share.data_contract_id()),
                _ => None,
            })
            .collect();
        for contract_id in share_contracts {
            ensure_provider_resolves_contract(
                sdk,
                contract_id,
                false,
                Some(self.settings.request_settings),
            )
            .await?;
        }
        let first_contract = first.borrow_as_ref().data_contract_id();
        let mut positions = BTreeMap::<Identifier, Vec<usize>>::new();
        for (index, item) in batch.transitions.iter().enumerate() {
            positions
                .entry(item.borrow_as_ref().data_contract_id())
                .or_default()
                .push(index);
        }
        let mut ranges = BTreeMap::new();
        let mut wrong_nonce = false;
        for (contract_id, indices) in positions {
            let pair = IdentityContractPair {
                identity_id: self.owner,
                contract_id,
            };
            let range = sdk
                .nonce_cache
                .reserve_range(sdk, pair, indices.len())
                .await?;
            for (index, nonce) in indices.into_iter().zip(range.nonces.clone()) {
                let item = &mut batch.transitions[index];
                if item.borrow_as_ref().identity_contract_nonce() == 0 {
                    assign_nonce(item, self.owner, nonce, platform_version)?;
                } else {
                    wrong_nonce |= item.borrow_as_ref().identity_contract_nonce() != nonce;
                }
            }
            ranges.insert(contract_id, range);
        }
        let plan = SigningPlan {
            batch,
            key: key.clone(),
            balance: self.balance,
            requirements,
            witness_limit,
            platform_version,
        };
        if wrong_nonce {
            validate(&mut plan.batch.clone(), form, true, platform_version)?;
            return Err(
                Error::InvalidRequest("item nonce differs from the reserved range".into()).into(),
            );
        }
        let attempt = plan.sign(form, signer, bundle).await?;
        for range in ranges.values_mut() {
            range.expose(attempt.id());
        }
        Ok(BatchIntent::new(
            sdk,
            plan,
            attempt,
            ranges,
            first_contract,
            self.settings,
        ))
    }
}

pub(super) struct SigningPlan<'a> {
    pub(super) batch: BatchTransitionV1,
    key: IdentityPublicKey,
    balance: Credits,
    requirements: Requirements,
    witness_limit: u64,
    pub(super) platform_version: &'a PlatformVersion,
}

impl SigningPlan<'_> {
    fn check_balance(
        &self,
        batch: &BatchTransitionV1,
        form: StateTransitionForm,
        bundle: Option<usize>,
    ) -> Result<(), BatchError> {
        let version = self.platform_version;
        let transition = BatchTransition::V1(batch.clone());
        let bytes = if form == StateTransitionForm::Split {
            // The length depends only on the key scheme and number of actions.
            // No proof or signature bytes are needed to price a declaration.
            let mut slots = vec![SlotDeclaration::IdentityKey {
                signing_key_id: self.key.id(),
            }];
            if bundle.is_some() {
                slots.push(SlotDeclaration::ShieldedBundle {
                    bundle_index: 0,
                    proof_hash: [0; 32],
                });
            }
            let split = SplitStateTransitionV0 {
                transition: batch.clone().into(),
                slots,
                signed_part: vec![],
                witness_present: false,
            };
            let declared_witness_bytes = split
                .declared_witness_bytes(version)?
                .total(Some(self.key.key_type()))?;
            if declared_witness_bytes > self.witness_limit {
                return Err(Error::InvalidRequest(
                    "batch exceeds the verified block witness limit".into(),
                )
                .into());
            }
            ArchiveBytes {
                tx_bytes: split_transaction_len(&split.transition, version)? as u64,
                declared_witness_bytes,
            }
        } else {
            transition.legacy_archive_bytes(self.key.key_type())?
        };
        let result = transition.validate_batch_fee_floor_v2(self.balance, bytes, version)?;
        if let Some(error) = result.errors.into_iter().next() {
            return Err(match error {
                ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e)) => {
                    BatchError::InsufficientBalance {
                        required: e.required_balance,
                        found: self.balance,
                    }
                }
                other => BatchError::refusal(other, None, None, None),
            });
        }
        Ok(())
    }

    pub(super) async fn sign<S: Signer<IdentityPublicKey>>(
        &self,
        form: StateTransitionForm,
        signer: &S,
        bundle: Option<&dyn BatchBundleSigner>,
    ) -> Result<BatchAttempt, BatchError> {
        let version = self.platform_version;
        let mut batch = self.batch.clone();
        validate(&mut batch, form, true, version)?;
        let index = batch
            .transitions
            .iter()
            .position(|item| item.shielded_actions().is_some());
        self.check_balance(&batch, form, index)?;
        if let Some(index) = index {
            let signer = bundle.ok_or_else(|| {
                Error::InvalidRequest("a shielded item needs a bundle signer".into())
            })?;
            authorize(&mut batch, form, signer, index, version)?;
            validate(&mut batch, form, false, version)?;
        }
        let requirement = |id, name| {
            self.requirements.get(&(id, name)).copied().ok_or_else(|| {
                ProtocolError::CorruptedCodeExecution("missing document security level".into())
            })
        };
        let (transition, raw) = match form {
            StateTransitionForm::Legacy => {
                let transition = BatchTransition::new_from_transitions(
                    batch.transitions,
                    batch.owner_id,
                    batch.user_fee_increase,
                    signer,
                    &self.key,
                    Some(requirement),
                    version,
                )
                .await?;
                let request = checked_broadcast_request(&transition, version)?;
                (
                    transition,
                    RawStateTransition {
                        transaction: request.state_transition,
                        witness: None,
                    },
                )
            }
            StateTransitionForm::Split => {
                let raw = BatchTransition::new_from_transitions_split(
                    batch.transitions,
                    batch.owner_id,
                    batch.user_fee_increase,
                    signer,
                    &self.key,
                    Some(requirement),
                    version,
                )
                .await?;
                let DecodedStateTransition::Split(SplitStateTransition::V0(joined)) =
                    raw.decode(Some(self.key.key_type()), version)?
                else {
                    return Err(Error::InvalidRequest("expected a split batch".into()).into());
                };
                (joined.transition, raw)
            }
        };
        Ok(BatchAttempt {
            transition: StateTransitionInForm::new(transition, form),
            raw,
        })
    }
}
