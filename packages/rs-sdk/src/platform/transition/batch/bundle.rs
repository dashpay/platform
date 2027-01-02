use super::BatchError;
use crate::Error;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::SerializedAction;
use dpp::state_transition::batch_transition::batched_transition::{
    document_transition::DocumentTransitionV0Methods, token_transition::TokenTransitionV0Methods,
    BatchedTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV1, TokenBurnFromPoolTransition, TokenClaimToPoolTransition,
    TokenDirectPurchaseToPoolTransition, TokenMintToPoolTransition, TokenShieldTransition,
    TokenShieldedTransferTransition, TokenUnshieldTransition,
};
use dpp::state_transition::split_form::{split_bundle_sighashes, StateTransitionForm};
use dpp::state_transition::StateTransition;
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

/// The wallet holds the Orchard signing material. Only the proof and signatures
/// can be supplied through this interface. The SDK owns the rest of the batch.
pub trait BatchBundleSigner: Send + Sync {
    /// Prove the prepared actions for this form, rebuilding the proof when necessary.
    fn prove(
        &self,
        batch: &BatchTransitionV1,
        index: usize,
        form: StateTransitionForm,
    ) -> Result<Vec<u8>, Error>;

    /// Sign the given DPP split digest, or the item's legacy Orchard sighash
    /// when the digest is absent. A fallback calls this again on the original intent.
    fn sign(
        &self,
        batch: &BatchTransitionV1,
        index: usize,
        split_digest: Option<[u8; 32]>,
    ) -> Result<BundleSignatures, Error>;

    /// Verify the stored action id, digest, proof and signatures of a proposal before voting.
    fn verify_confirmation(
        &self,
        batch: &BatchTransitionV1,
        index: usize,
        form: StateTransitionForm,
    ) -> Result<(), Error>;
}

pub struct BundleSignatures {
    pub spends: Vec<[u8; 64]>,
    pub binding: [u8; 64],
}

struct Witness<'a> {
    actions: &'a mut [SerializedAction],
    proof: &'a mut Vec<u8>,
    binding: &'a mut [u8; 64],
}

fn witness(item: &mut BatchedTransition) -> Result<Witness<'_>, Error> {
    macro_rules! fields {
        ($item:ident) => {
            Witness {
                actions: &mut $item.actions,
                proof: &mut $item.proof,
                binding: &mut $item.binding_signature,
            }
        };
    }
    let missing = || Error::InvalidRequest("no bundle on the selected item".into());
    Ok(match item {
        BatchedTransition::Document(doc) => {
            let payment = match doc.base_mut() {
                DocumentBaseTransition::V0(_) => None,
                DocumentBaseTransition::V1(base) => base.token_payment_info.as_mut(),
                DocumentBaseTransition::V2(base) => base.token_payment_info.as_mut(),
            };
            let Some(TokenPaymentInfo::V1(info)) = payment else {
                return Err(missing());
            };
            let p = &mut info.shielded_payment;
            fields!(p)
        }
        BatchedTransition::Token(token) => match token {
            TokenTransition::Shield(TokenShieldTransition::V0(t)) => fields!(t),
            TokenTransition::Unshield(TokenUnshieldTransition::V0(t)) => fields!(t),
            TokenTransition::ShieldedTransfer(TokenShieldedTransferTransition::V0(t)) => fields!(t),
            TokenTransition::MintToPool(TokenMintToPoolTransition::V0(t)) => fields!(t),
            TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(t)) => fields!(t),
            TokenTransition::DirectPurchaseToPool(TokenDirectPurchaseToPoolTransition::V0(t)) => {
                fields!(t)
            }
            TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V1(t)) => fields!(t),
            TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V0(t)) => fields!(t),
            _ => return Err(missing()),
        },
        // A fee share transition carries no bundle
        BatchedTransition::Share(_) => return Err(missing()),
    })
}

pub(super) fn confirming(item: &BatchedTransition) -> bool {
    matches!(item, BatchedTransition::Token(token @ (TokenTransition::MintToPool(_) | TokenTransition::BurnFromPool(_)))
        if token.base().using_group_info().is_some_and(|g| !g.action_is_proposer))
}

/// What `batch` does, without what each signing of it makes anew: the identity signature, the
/// proof and signatures of a bundle, and the action id of a proposal, which the form decides
/// ([`proposal`]). As the bytes it is signed in, which tell apart every value Platform stores
/// differently (`0.0` and `-0.0` are equal numbers). Equal for the attempts of one batch in
/// either form, and for no others.
pub(super) fn operation(batch: &BatchTransitionV1) -> Result<Vec<u8>, Error> {
    let mut batch = batch.clone();
    batch.signature = Default::default();
    for item in &mut batch.transitions {
        if item.shielded_actions().is_some() {
            let fields = witness(item)?;
            fields.proof.clear();
            *fields.binding = [0; 64];
            for action in fields.actions {
                action.spend_auth_sig = [0; 64];
            }
        }
        if let BatchedTransition::Token(token) = item {
            if let Some(mut group) = token
                .base()
                .using_group_info()
                .filter(|group| group.action_is_proposer)
            {
                group.action_id = Identifier::default();
                token.base_mut().set_using_group_info(Some(group));
            }
        }
    }
    Ok(StateTransition::from(BatchTransition::V1(batch)).serialize_to_bytes()?)
}

/// Recompute after assigning nonces and again after legacy spend signatures
/// have changed. A split proposal binds the commitment instead.
fn proposal(
    token: &mut TokenTransition,
    owner: Identifier,
    form: StateTransitionForm,
    platform_version: &PlatformVersion,
) -> Result<Option<[u8; 32]>, BatchError> {
    let Some(mut group) = token
        .base()
        .using_group_info()
        .filter(|g| g.action_is_proposer)
    else {
        return Ok(None);
    };
    let mut digest = None;
    group.action_id = match (form, &*token) {
        (StateTransitionForm::Split, TokenTransition::MintToPool(t)) => {
            digest = Some(t.split_bundle_digest()?);
            t.calculate_split_action_id(owner)?
        }
        (StateTransitionForm::Split, TokenTransition::BurnFromPool(t)) => {
            digest = Some(t.split_bundle_digest()?);
            t.calculate_split_action_id(owner)?
        }
        _ => match token
            .calculate_action_id(owner, platform_version)
            .transpose()?
        {
            Some(id) => id,
            None => return Ok(None),
        },
    };
    token.base_mut().set_using_group_info(Some(group));
    Ok(digest)
}

pub(super) fn validate(
    batch: &mut BatchTransitionV1,
    form: StateTransitionForm,
    before_proving: bool,
    platform_version: &PlatformVersion,
) -> Result<(), BatchError> {
    let mut digests = BTreeMap::new();
    for (index, item) in batch.transitions.iter_mut().enumerate() {
        if let BatchedTransition::Token(token) = item {
            if let Some(digest) = proposal(token, batch.owner_id, form, platform_version)? {
                digests.insert(index, digest);
            }
        }
    }
    let mut checked = batch.clone();
    if before_proving {
        // Basic structure requires a nonempty proof before checking the cross-item
        // rules. Only the disposable preflight copy has a placeholder.
        for item in &mut checked.transitions {
            if item.shielded_actions().is_some() {
                let fields = witness(item)?;
                if fields.proof.is_empty() {
                    fields.proof.push(0);
                }
            }
        }
    }
    let checked = BatchTransition::V1(checked);
    let errors = checked
        .validate_base_structure_with_group_digests(
            (form == StateTransitionForm::Split).then_some(&digests),
            platform_version,
        )?
        .errors;
    if let Some(error) = errors.into_iter().next() {
        let index = error.batch_item_index().map(u32::from);
        return Err(BatchError::refusal(error, index, None, None));
    }
    Ok(())
}

pub(super) fn authorize(
    batch: &mut BatchTransitionV1,
    form: StateTransitionForm,
    signer: &dyn BatchBundleSigner,
    index: usize,
    platform_version: &PlatformVersion,
) -> Result<(), BatchError> {
    if confirming(&batch.transitions[index]) {
        signer.verify_confirmation(batch, index, form)?;
        return Ok(());
    }
    let proof = signer.prove(batch, index, form)?;
    *witness(&mut batch.transitions[index])?.proof = proof;
    let digest = match form {
        StateTransitionForm::Split => {
            let hashes = split_bundle_sighashes(&batch.clone().into(), platform_version)?;
            let [hash] = hashes.as_slice() else {
                return Err(Error::InvalidRequest("expected one batch bundle".into()).into());
            };
            Some(*hash)
        }
        StateTransitionForm::Legacy => None,
    };
    let signatures = signer.sign(batch, index, digest)?;
    let fields = witness(&mut batch.transitions[index])?;
    if fields.actions.len() != signatures.spends.len() {
        return Err(Error::InvalidRequest("wrong number of Orchard signatures".into()).into());
    }
    for (action, sig) in fields.actions.iter_mut().zip(signatures.spends) {
        action.spend_auth_sig = sig;
    }
    *fields.binding = signatures.binding;
    Ok(())
}
