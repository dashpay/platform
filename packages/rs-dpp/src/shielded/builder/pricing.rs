//! Pre-proving quotes shared by note selection and shielded builders.
use super::private_document_create_from_shielded_pool::transition_from_bundle;
use super::token_pool_paid::{
    purchase_transition, token_transfer_transition, token_unshield_transition,
};
use super::SerializedBundle;
use crate::address_funds::PlatformAddress;
use crate::data_contract::TokenContractPosition;
use crate::fee::archive_fee::ArchiveBytes;
use crate::fee::Credits;
use crate::identity::core_script::CoreScript;
use crate::shielded::archive_fee::{legacy_bytes, measured_bytes, split_bytes};
pub use crate::shielded::archive_fee::{lock_archive_quote, Quote, SpendAmount};
use crate::shielded::archive_fee::{placeholder_actions, quote_with_template};
use crate::state_transition::identity_create_from_shielded_pool_transition::{
    methods::IdentityCreateFromShieldedPoolTransitionMethodsV0,
    IdentityCreateFromShieldedPoolTransition,
};
use crate::state_transition::identity_top_up_from_shielded_pool_transition::{
    methods::IdentityTopUpFromShieldedPoolTransitionMethodsV0,
    IdentityTopUpFromShieldedPoolTransition,
};
use crate::state_transition::private_document_create_from_shielded_pool_transition::{
    v1::PrivateDocumentEntriesTarget, PrivateDocumentCreateFromShieldedPoolTransition,
};
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::state_transition::shielded_transfer_transition::{
    methods::ShieldedTransferTransitionMethodsV0, ShieldedTransferTransition,
};
use crate::state_transition::shielded_withdrawal_transition::{
    methods::ShieldedWithdrawalTransitionMethodsV0, ShieldedWithdrawalTransition,
};
use crate::state_transition::split_form::{RawStateTransition, StateTransitionForm};
use crate::state_transition::unshield_transition::{
    methods::UnshieldTransitionMethodsV0, UnshieldTransition,
};
use crate::state_transition::StateTransition;
use crate::version::PlatformVersion;
use crate::withdrawal::Pooling;
use crate::ProtocolError;
use platform_value::{BinaryData, Identifier};

fn bundle(count: usize, balance: i64) -> SerializedBundle {
    SerializedBundle {
        actions: placeholder_actions(count),
        flags: 0,
        value_balance: balance,
        anchor: [0; 32],
        proof: vec![],
        binding_signature: [0; 64],
    }
}

/// Variable-length fields needed to price a spend. IDs and commitments have fixed widths.
#[derive(Clone, Copy)]
pub enum PoolSpend<'a> {
    Transfer,
    Unshield(PlatformAddress),
    TopUp,
    Withdrawal {
        script: &'a CoreScript,
        rate: u32,
        pooling: Pooling,
    },
    Create {
        keys: &'a [IdentityPublicKeyInCreation],
        fallback: PlatformAddress,
        denomination: Credits,
    },
    Document {
        name: &'a str,
        bucket: Option<u16>,
        entries: &'a [BinaryData],
    },
    /// A private document create of version 1 appending to these targets.
    DocumentTargets(&'a [PrivateDocumentEntriesTarget]),
    TokenTransfer {
        actions: usize,
        position: TokenContractPosition,
    },
    TokenUnshield {
        actions: usize,
        position: TokenContractPosition,
        amount: u64,
    },
    Purchase {
        actions: usize,
        position: TokenContractPosition,
        count: u64,
        price: Credits,
    },
}

impl Quote {
    pub(super) fn verify_legacy(&self, st: &StateTransition) -> Result<(), ProtocolError> {
        if let Some(expected) = self.bytes {
            verify(expected, legacy_bytes(st)?)?;
        }
        Ok(())
    }

    pub(super) fn verify_split(
        &self,
        raw: &RawStateTransition,
        pv: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        if let Some(expected) = self.bytes {
            verify(expected, split_bytes(raw, pv)?)?;
        }
        Ok(())
    }
}

fn verify(expected: ArchiveBytes, actual: ArchiveBytes) -> Result<(), ProtocolError> {
    if expected != actual {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "proved transaction size {actual:?} differs from quoted size {expected:?}"
        )));
    }
    Ok(())
}

impl PoolSpend<'_> {
    fn template(
        self,
        n: usize,
        gross: Credits,
        pv: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        let id = Identifier::default();
        let sb = bundle(n, 0);
        match self {
            Self::Transfer => ShieldedTransferTransition::try_from_bundle(
                sb.actions,
                gross,
                sb.anchor,
                sb.proof,
                sb.binding_signature,
                pv,
            ),
            Self::Unshield(address) => UnshieldTransition::try_from_bundle(
                address,
                sb.actions,
                gross,
                sb.anchor,
                sb.proof,
                sb.binding_signature,
                pv,
            ),
            Self::TopUp => IdentityTopUpFromShieldedPoolTransition::try_from_bundle(
                id,
                sb.actions,
                gross,
                sb.anchor,
                sb.proof,
                sb.binding_signature,
                pv,
            ),
            Self::Withdrawal {
                script,
                rate,
                pooling,
            } => ShieldedWithdrawalTransition::try_from_bundle(
                sb.actions,
                gross,
                sb.anchor,
                sb.proof,
                sb.binding_signature,
                rate,
                pooling,
                script.clone(),
                pv,
            ),
            Self::Create {
                keys,
                fallback,
                denomination,
            } => IdentityCreateFromShieldedPoolTransition::try_from_bundle(
                keys.to_vec(),
                denomination,
                fallback,
                sb.actions,
                sb.anchor,
                sb.proof,
                sb.binding_signature,
                pv,
            ),
            Self::Document {
                name,
                bucket,
                entries,
            } => transition_from_bundle(
                id,
                name.to_owned(),
                bucket,
                entries.to_vec(),
                sb.actions,
                gross,
                sb.anchor,
                sb.proof,
                sb.binding_signature,
                pv,
            ),
            Self::DocumentTargets(targets) => {
                PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle_with_targets(
                    targets.to_vec(),
                    sb.actions,
                    gross,
                    sb.anchor,
                    sb.proof,
                    sb.binding_signature,
                    pv,
                )
            }
            Self::TokenTransfer { actions, position } => {
                token_transfer_transition(id, position, id, bundle(actions, 0), sb, gross, pv)
            }
            Self::TokenUnshield {
                actions,
                position,
                amount,
            } => token_unshield_transition(
                id,
                position,
                id,
                id,
                amount,
                bundle(
                    actions,
                    i64::try_from(amount).map_err(|_| ProtocolError::Overflow("token amount"))?,
                ),
                sb,
                gross,
                pv,
            ),
            Self::Purchase {
                actions,
                position,
                count,
                price,
            } => purchase_transition(
                id,
                position,
                id,
                count,
                price,
                bundle(
                    actions,
                    i64::try_from(count)
                        .map_err(|_| ProtocolError::Overflow("token count"))?
                        .checked_neg()
                        .ok_or(ProtocolError::Overflow("token count"))?,
                ),
                sb,
                gross,
                pv,
            ),
        }
    }

    /// Solve for the encoded gross before committing to the Orchard value balance.
    /// There is only one fee-dependent varint. Whole notes and denominations are fixed.
    pub fn quote(
        self,
        n: usize,
        flat: Credits,
        amount: SpendAmount,
        form: StateTransitionForm,
        pv: &PlatformVersion,
    ) -> Result<Quote, ProtocolError> {
        if pv.dpp.methods.archive_fee.is_some() {
            let limit = pv.system_limits.max_shielded_transition_actions as usize;
            let other = match self {
                Self::TokenTransfer { actions, .. }
                | Self::TokenUnshield { actions, .. }
                | Self::Purchase { actions, .. } => actions,
                _ => 0,
            };
            if n.max(other) > limit {
                return Err(ProtocolError::ShieldedBuildError(
                    "too many actions for a shielded quote".into(),
                ));
            }
        }
        quote_with_template(flat, amount, form, |gross| self.template(n, gross, pv), pv)
    }
}

pub(super) fn verify_lock(
    st: &StateTransition,
    form: StateTransitionForm,
    pv: &PlatformVersion,
) -> Result<(), ProtocolError> {
    if pv.dpp.methods.archive_fee.is_some() {
        let expected = measured_bytes(st, form, pv)?;
        let actual = match form {
            StateTransitionForm::Legacy => legacy_bytes(st)?,
            StateTransitionForm::Split => {
                split_bytes(&RawStateTransition::split(st, None, pv)?, pv)?
            }
        };
        verify(expected, actual)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shielded::archive_fee::private_document_create_fee;
    use crate::shielded::compute_private_document_create_from_shielded_pool_fee;

    /// A document that names its bucket is a transition of version 1, which lists its targets:
    /// beside version 0's bytes it carries the number of targets and the target's bucket, one
    /// byte each for one target at bucket 0, and pays the archive charge of both.
    #[test]
    fn should_price_the_bucket_only_when_the_document_names_one() {
        let pv = PlatformVersion::latest();
        let entries = [BinaryData::new(vec![1; 1024])];
        let flat = compute_private_document_create_from_shielded_pool_fee(2, 1, 1024, pv).unwrap();
        let quote = |bucket| {
            PoolSpend::Document {
                name: "note",
                bucket,
                entries: &entries,
            }
            .quote(
                2,
                flat,
                SpendAmount::Net(0),
                StateTransitionForm::Legacy,
                pv,
            )
            .unwrap()
            .fee
        };
        let preview = private_document_create_fee(2, "note", 1, 1024, pv).unwrap();
        assert_eq!(quote(None), preview);
        // Explicit bucket zero adds two bytes even though both writes target bucket zero.
        assert_eq!(
            quote(Some(0)),
            preview + 2 * pv.fee_version.archive.transaction_credit_per_byte
        );
        // The same one target, given as a list of targets, is the same transition and fee
        let targets = [PrivateDocumentEntriesTarget {
            data_contract_id: Identifier::default(),
            document_type_name: "note".to_string(),
            bucket: 0,
            entries: entries.to_vec(),
        }];
        let for_targets = PoolSpend::DocumentTargets(&targets)
            .quote(
                2,
                flat,
                SpendAmount::Net(0),
                StateTransitionForm::Legacy,
                pv,
            )
            .unwrap()
            .fee;
        assert_eq!(for_targets, quote(Some(0)));
    }
}
