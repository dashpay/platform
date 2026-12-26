use super::batch_shielded_bundle::{
    group_actions_digests, has_batch_bundles, split_group_actions_digests,
};
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::contract_work::ContractWork;
use crate::execution::validation::state_transition::authorization::address_input_declaration::address_input_declarations_of_legacy_form;
use crate::execution::validation::state_transition::authorization::address_witness::set_address_witnesses;
use crate::execution::validation::state_transition::authorization::shielded_bundle::{
    clear_split_bundle_witnesses, take_out_shielded_bundle_witnesses,
};
use crate::execution::validation::state_transition::authorization::{
    AddressInputDeclaration, AssetLockSigningMessage, TransitionForm,
};
use dpp::consensus::basic::UnsupportedFeatureError;
use dpp::consensus::signature::InvalidStateTransitionSignatureError;
use dpp::consensus::ConsensusError;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::PartialIdentity;
use dpp::platform_value::{BinaryData, Bytes32};
use dpp::serialization::Signable;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::split_form::{DeclaredWitnessBytes, SplitStateTransitionV0};
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_double;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
enum ExecutionForm {
    Legacy {
        tx_bytes: u64,
    },
    Split {
        signed_part: Vec<u8>,
        transaction_len: usize,
        /// Lengths fixed by the declarations before resolving the signing key.
        declared_witness_bytes: DeclaredWitnessBytes,
    },
}

/// A state transition as the execution step reads it: without the bytes that only authorize
/// it.
///
/// It holds no signature of an identity-signed transition, no signature made with the key of
/// the asset lock that funds an identity create, an identity top up, an address funding or a
/// shield from asset lock, no signature, redeem script, key hash or checked public key of the
/// witness of an address input, no proof of possession of a key being added, and no proof,
/// binding signature or spend authorization signature of a shielded bundle the transition
/// carries: those are verified by the authorization step, which execution asks once
/// it has read what each is checked against. For each address input it holds the input's
/// declaration instead, which execution charges the verification of its witness by, and the
/// transition holds the witness reduced to that declaration
/// ([`AddressInputDeclaration::witness_without_signatures`]); each shielded bundle keeps the
/// shape of its witness, a proof of zero bytes as long as its proof and zero signatures.
/// Everything else the transition carries is here, including the id of the signing key, the
/// public keys a witness asks to have stored, and every action, anchor and amount of a bundle.
/// A group mint or burn also keeps the digest its action id commits to.
///
/// For a shield from asset lock it also holds the hash of the signable bytes of the transition
/// as they are signed. They hold the witness of the transition's bundle, so execution cannot
/// compute it from the transition it reads; it is what the asset lock records as used by the
/// transition. Split asset locks use the hash of the signed part for the same purpose
/// and the transaction length for charging the hash. The exact signed part preserves
/// declarations such as P2SH check bounds that the joined transition cannot express.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExecutionInput {
    form: ExecutionForm,
    state_transition: StateTransition,
    address_input_declarations: Vec<AddressInputDeclaration>,
    signable_bytes_hash: Option<Bytes32>,
    group_actions_digests: BTreeMap<usize, [u8; 32]>,
    contract_work: ContractWork,
}

impl ExecutionInput {
    /// Counts what the transition has contracts do with the rest of its block.
    pub(crate) fn with_contract_work(mut self, contract_work: ContractWork) -> Self {
        self.contract_work = contract_work;
        self
    }

    /// The computation units the contracts of the block have used.
    pub(crate) fn contract_work(&self) -> &ContractWork {
        &self.contract_work
    }

    /// Slice content only. The signed part and original member positions belong
    /// to the entire transition, which remains the authorization input.
    pub(in crate::execution) fn batch_item(
        &self,
        position: usize,
    ) -> Result<StateTransition, Error> {
        let StateTransition::Batch(BatchTransition::V1(batch)) = &self.state_transition else {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "expected a V1 batch",
            )));
        };
        let member = batch.transitions.get(position).ok_or(Error::Execution(
            ExecutionError::CorruptedCodeExecution("missing batch member"),
        ))?;
        Ok(StateTransition::Batch(BatchTransition::V1(
            BatchTransitionV1 {
                owner_id: batch.owner_id,
                transitions: vec![member.clone()],
                user_fee_increase: batch.user_fee_increase,
                signature_public_key_id: batch.signature_public_key_id,
                signature: BinaryData::default(),
            },
        )))
    }

    /// The execution input of a transition in the legacy form, which carries its witness: a
    /// copy of it in which:
    /// - its own signature is emptied when the authorization step verifies it;
    /// - the witness of each address input is reduced to the input's declaration;
    /// - the keys it adds carry no proof of possession;
    /// - the witness of each shielded bundle it carries is reduced to its shape.
    pub(crate) fn from_legacy_form(
        state_transition: &StateTransition,
        tx_bytes: u64,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let address_input_declarations =
            address_input_declarations_of_legacy_form(state_transition, platform_version)?;
        let signable_bytes_hash = match state_transition {
            StateTransition::ShieldFromAssetLock(_) => Some(Bytes32::new(hash_double(
                state_transition.signable_bytes()?,
            ))),
            _ => None,
        };
        let group_actions_digests = group_actions_digests(state_transition);
        let mut state_transition = state_transition.clone();
        // Exhaustive, so a kind added later is placed in one of the arms before it builds.
        match state_transition {
            // The identity signature, or the signature made with the key of the funding asset
            // lock: authorization verifies it.
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityCreate(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityUpdate(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::ShieldFromAssetLock(_)
            | StateTransition::ShieldFromIdentity(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::SmartContract(_)
            | StateTransition::ContractFeeClaim(_) => {
                state_transition.set_signature(BinaryData::default());
            }
            // No signature of its own.
            StateTransition::IdentityCreateFromAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::AddressCreditWithdrawal(_)
            | StateTransition::Shield(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::IdentityCreateFromShieldedPool(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {}
        }
        if !address_input_declarations.is_empty() {
            set_address_witnesses(
                &mut state_transition,
                address_input_declarations
                    .iter()
                    .map(AddressInputDeclaration::witness_without_signatures)
                    .collect(),
            )?;
        }
        match &mut state_transition {
            StateTransition::IdentityCreate(transition) => {
                remove_proofs_of_possession(transition.public_keys_mut())
            }
            StateTransition::IdentityUpdate(transition) => {
                remove_proofs_of_possession(transition.public_keys_to_add_mut())
            }
            StateTransition::IdentityCreateFromAddresses(transition) => {
                remove_proofs_of_possession(transition.public_keys_mut())
            }
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(transition),
            ) => remove_proofs_of_possession(&mut transition.public_keys),
            _ => {}
        }
        take_out_shielded_bundle_witnesses(&mut state_transition);
        Ok(ExecutionInput {
            form: ExecutionForm::Legacy { tx_bytes },
            state_transition,
            address_input_declarations,
            signable_bytes_hash,
            group_actions_digests,
            contract_work: ContractWork::default(),
        })
    }

    /// Build the same execution input from a complete or pruned decoded transaction.
    /// Return coded refusals in `ProtocolError::ConsensusError` without an execution
    /// event. Other protocol errors indicate an internal failure.
    pub(crate) fn from_split_form(
        split: &SplitStateTransitionV0,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let unsupported = || {
            ConsensusError::from(UnsupportedFeatureError::new(
                format!(
                    "split execution of {:?}",
                    split.transition.state_transition_type()
                ),
                platform_version.protocol_version,
            ))
        };
        if platform_version
            .dpp
            .state_transition_serialization_versions
            .split_form
            .is_none()
        {
            return Err(unsupported().into());
        }
        let mut state_transition = split.transition.clone();
        let mut signable_bytes_hash = None;
        match &mut state_transition {
            StateTransition::IdentityCreate(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::ShieldFromAssetLock(_) => {
                signable_bytes_hash = Some(Bytes32::new(hash_double(&split.signed_part)));
                if let StateTransition::IdentityCreate(create) = &mut state_transition {
                    remove_proofs_of_possession(create.public_keys_mut());
                }
                state_transition.set_signature(BinaryData::default());
            }
            StateTransition::IdentityUpdate(update) => {
                remove_proofs_of_possession(update.public_keys_to_add_mut());
                state_transition.set_signature(BinaryData::default());
            }
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::ShieldFromIdentity(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::SmartContract(_)
            | StateTransition::ContractFeeClaim(_) => {
                state_transition.set_signature(BinaryData::default());
            }
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(create),
            ) => remove_proofs_of_possession(&mut create.public_keys),
            StateTransition::ShieldedTransfer(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {}
            StateTransition::IdentityCreateFromAddresses(create) => {
                remove_proofs_of_possession(create.public_keys_mut());
            }
            StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::AddressCreditWithdrawal(_)
            | StateTransition::Shield(_) => {}
        }
        let address_input_declarations: Vec<_> = split
            .address_slots()
            .map(AddressInputDeclaration::of_split_slot)
            .collect();
        let mismatch = || {
            ConsensusError::from(InvalidStateTransitionSignatureError::new(
                "split address declarations do not match inputs".to_string(),
            ))
        };
        if address_input_declarations.len() != state_transition.inputs().map_or(0, BTreeMap::len)
            || address_input_declarations.len() != state_transition.address_witnesses().len()
        {
            return Err(mismatch().into());
        }
        if !address_input_declarations.is_empty() {
            set_address_witnesses(
                &mut state_transition,
                address_input_declarations
                    .iter()
                    .map(AddressInputDeclaration::witness_without_signatures)
                    .collect(),
            )
            .map_err(|_| mismatch())?;
        }
        clear_split_bundle_witnesses(&mut state_transition);
        let group_actions_digests = match &state_transition {
            StateTransition::Batch(batch) => split_group_actions_digests(batch, platform_version)?,
            _ => BTreeMap::new(),
        };
        Ok(Self {
            form: ExecutionForm::Split {
                signed_part: split.signed_part.clone(),
                transaction_len: split.transaction_len(),
                declared_witness_bytes: split.declared_witness_bytes(platform_version)?,
            },
            state_transition,
            address_input_declarations,
            signable_bytes_hash,
            group_actions_digests,
            contract_work: ContractWork::default(),
        })
    }

    pub(crate) fn split_signed_part(&self) -> Result<&[u8], Error> {
        match &self.form {
            ExecutionForm::Split { signed_part, .. } => Ok(signed_part),
            ExecutionForm::Legacy { .. } => Err(Error::Execution(
                ExecutionError::CorruptedCodeExecution("legacy execution has no split signed part"),
            )),
        }
    }

    /// Hashing fees include the witness commitment, which signatures omit.
    pub(crate) fn split_transaction_len(&self) -> Result<usize, Error> {
        match self.form {
            ExecutionForm::Split {
                transaction_len, ..
            } => Ok(transaction_len),
            ExecutionForm::Legacy { .. } => {
                Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "legacy execution has no split transaction length",
                )))
            }
        }
    }

    /// The length of the whole transaction of a transition in the split form, which the
    /// hashing of what an identity signature covers is charged by, and `None` for one in the
    /// legacy form, which is charged by its signable bytes.
    pub(crate) fn split_transaction_len_if_split(&self) -> Option<usize> {
        match self.form {
            ExecutionForm::Split {
                transaction_len, ..
            } => Some(transaction_len),
            ExecutionForm::Legacy { .. } => None,
        }
    }

    /// Split asset locks use one tag for replay checks and authorization.
    pub(crate) fn asset_lock_signing_message(&self) -> Result<AssetLockSigningMessage, Error> {
        match self.form() {
            TransitionForm::Legacy => Ok(self.state_transition.signable_bytes()?.into()),
            TransitionForm::Split => Ok(AssetLockSigningMessage::Split {
                hash: self.signable_bytes_hash.ok_or(Error::Execution(
                    ExecutionError::CorruptedCodeExecution("missing split asset lock replay tag"),
                ))?,
                transaction_len: self.split_transaction_len()?,
            }),
        }
    }

    pub(crate) fn has_split_batch_bundles(&self) -> bool {
        self.form() == TransitionForm::Split
            && matches!(&self.state_transition, StateTransition::Batch(batch) if has_batch_bundles(batch))
    }

    /// The unsliced declarations are identical on authorized and pruned replay.
    fn batch_witness(&self) -> Option<DeclaredWitnessBytes> {
        match &self.state_transition {
            StateTransition::Batch(BatchTransition::V1(batch))
                if batch.transitions.len() > 1 && self.form() == TransitionForm::Split =>
            {
                Some(self.declared_witness_bytes())
            }
            _ => None,
        }
    }

    /// The unsliced declarations and signing key fix the same witness length
    /// on admission, authorized execution and pruned replay.
    pub(crate) fn identity_archive_bytes(
        &self,
        identity: &PartialIdentity,
    ) -> Result<ArchiveBytes, Error> {
        let declared_witness_bytes = if let Some(declared) = self.batch_witness() {
            let key = self
                .state_transition
                .signature_public_key_id()
                .and_then(|id| identity.loaded_public_keys.get(&id))
                .ok_or(ExecutionError::CorruptedCodeExecution(
                    "missing validated batch signing key",
                ))?;
            declared.total(Some(key.key_type()))?
        } else {
            0
        };
        Ok(ArchiveBytes {
            tx_bytes: self.tx_bytes(),
            declared_witness_bytes,
        })
    }

    /// Transaction length before authorization stripped the witness.
    pub(crate) fn tx_bytes(&self) -> u64 {
        match self.form {
            ExecutionForm::Legacy { tx_bytes } => tx_bytes,
            ExecutionForm::Split {
                transaction_len, ..
            } => transaction_len as u64,
        }
    }

    pub(crate) fn declared_witness_bytes(&self) -> DeclaredWitnessBytes {
        match self.form {
            ExecutionForm::Legacy { .. } => DeclaredWitnessBytes::default(),
            ExecutionForm::Split {
                declared_witness_bytes,
                ..
            } => declared_witness_bytes,
        }
    }

    pub(crate) fn form(&self) -> TransitionForm {
        match self.form {
            ExecutionForm::Legacy { .. } => TransitionForm::Legacy,
            ExecutionForm::Split { .. } => TransitionForm::Split,
        }
    }

    /// The transition without its authorizing bytes, which every execution check reads.
    pub(crate) fn state_transition(&self) -> &StateTransition {
        &self.state_transition
    }

    /// Group action ids and events use the signed actions in legacy batches and the
    /// Orchard commitment in split batches. Keys are positions in the original batch.
    pub(crate) fn group_actions_digests(&self) -> &BTreeMap<usize, [u8; 32]> {
        &self.group_actions_digests
    }

    /// The declaration of each address input of the transition, in the order of its witnesses.
    /// Empty for a transition that spends from no address.
    pub(crate) fn address_input_declarations(&self) -> &[AddressInputDeclaration] {
        &self.address_input_declarations
    }

    /// The replay tag for a legacy shield from asset lock or a split asset lock.
    pub(crate) fn signable_bytes_hash(&self) -> Option<Bytes32> {
        self.signable_bytes_hash
    }
}

fn remove_proofs_of_possession(keys: &mut [IdentityPublicKeyInCreation]) {
    for key in keys {
        key.set_signature(BinaryData::default());
    }
}
