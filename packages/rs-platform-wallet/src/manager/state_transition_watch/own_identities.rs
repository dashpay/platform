//! What a state transition says about one of the wallets' own identities: whether the identity
//! signed it or is credited by it, and what the wallet may have to read again.

use std::sync::Arc;

use dash_sdk::dash_platform_queries::subscriptions::{
    ResolvedFilters, Role, StateTransitionFilter,
};
use dash_sdk::dpp::data_contracts::SystemDataContract;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::dpp::smart_contract::action::SmartContractAction;
use dash_sdk::dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use dash_sdk::dpp::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::dpp::version::PlatformVersion;

/// What a transition an identity signed may have changed for it, besides its credit balance,
/// which every transition it signs changes (it pays the fee).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Changes {
    /// A DashPay document: its profile, a contact request it sent, its contact info.
    pub(super) dashpay: bool,
    /// A DPNS document: a name it registered, put up for sale, bought or transferred.
    pub(super) names: bool,
    /// A token balance: a token transition, a document whose cost is paid in a token, or a call
    /// of a contract.
    pub(super) tokens: bool,
    /// Its keys or their limits.
    pub(super) keys: bool,
    /// The limits of its keys, which the identity's revision does not show: a wallet that
    /// missed the change learns of it from no later read of the revision.
    pub(super) key_limits: bool,
    /// Platform addresses it paid to, which may be the wallets' own.
    pub(super) addresses: bool,
    /// A shielded pool, the credit one it paid into or a token's.
    pub(super) shielded: bool,
}

/// What `transition` may have changed for the identity that signed it. The one place that
/// decides it: every kind of transition is listed, so a new kind must be classified here.
pub(super) fn changes_for_signer(transition: &StateTransition) -> Changes {
    match transition {
        StateTransition::Batch(batch) => {
            let mut changes = Changes::default();
            for item in batch.transitions_iter() {
                changes.shielded |= item.shielded_actions().is_some();
                match item {
                    BatchedTransitionRef::Document(document) => {
                        let contract_id = document.base().data_contract_id();
                        changes.dashpay |= contract_id == SystemDataContract::Dashpay.id();
                        changes.names |= contract_id == SystemDataContract::DPNS.id();
                        changes.tokens |= document.base().token_payment_info_ref().is_some();
                    }
                    BatchedTransitionRef::Token(_) => changes.tokens = true,
                    // A fee share transition (from protocol version 16): a transfer, the
                    // setting of a price or a purchase. The wallet keeps no holding and no
                    // offer of fee shares: it reads them from Platform, with a proof, when
                    // it is asked. So nothing it keeps changes but the signer's balance,
                    // which every transition changes.
                    BatchedTransitionRef::Share(_) => {}
                }
            }
            changes
        }
        StateTransition::IdentityUpdate(_) => Changes {
            keys: true,
            ..Default::default()
        },
        StateTransition::IdentityKeyLimitsUpdate(_) => Changes {
            keys: true,
            key_limits: true,
            ..Default::default()
        },
        StateTransition::IdentityCreditTransferToAddresses(_) => Changes {
            addresses: true,
            ..Default::default()
        },
        StateTransition::ShieldFromIdentity(_) => Changes {
            shielded: true,
            ..Default::default()
        },
        // Code may take tokens the call allows it to and pay out others, whatever is attached.
        StateTransition::SmartContract(transition) => Changes {
            tokens: matches!(
                transition.action(),
                SmartContractAction::Call(_) | SmartContractAction::Deposit(_)
            ),
            ..Default::default()
        },
        // Signed by an identity, and nothing the wallet keeps changes but its balance.
        StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
        | StateTransition::ContractUserModeration(_)
        | StateTransition::ContractFeeClaim(_)
        | StateTransition::IdentityCreditWithdrawal(_)
        | StateTransition::IdentityCreditTransfer(_)
        | StateTransition::MasternodeVote(_)
        // No identity signs these. One that credits an identity changes only its balance.
        | StateTransition::IdentityCreate(_)
        | StateTransition::IdentityTopUp(_)
        | StateTransition::IdentityCreateFromAddresses(_)
        | StateTransition::IdentityTopUpFromAddresses(_)
        | StateTransition::IdentityCreateFromShieldedPool(_)
        | StateTransition::IdentityTopUpFromShieldedPool(_)
        | StateTransition::AddressFundsTransfer(_)
        | StateTransition::AddressFundingFromAssetLock(_)
        | StateTransition::AddressCreditWithdrawal(_)
        | StateTransition::Shield(_)
        | StateTransition::ShieldFromAssetLock(_)
        | StateTransition::Unshield(_)
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => Changes::default(),
    }
}

/// How a transition involves one identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Involved {
    pub(super) identity_id: Identifier,
    /// The identity signed it.
    pub(super) signed: bool,
    /// The transition credits it.
    pub(super) credited: bool,
}

/// The wallets' identities, each with the filter that says which side of a transition it is on.
/// The subscription's own identity filters take either side, so they cannot tell.
#[derive(Debug, Clone, Default)]
pub(super) struct OwnIdentities {
    sides: Vec<(Identifier, Arc<ResolvedFilters>)>,
}

const SIGNED: u32 = 0;
const CREDITED: u32 = 1;

impl OwnIdentities {
    pub(super) fn of(
        identity_ids: impl IntoIterator<Item = Identifier>,
        platform_version: &PlatformVersion,
    ) -> Self {
        let sides = identity_ids
            .into_iter()
            .filter_map(|identity_id| {
                let side = |role| StateTransitionFilter::Identities {
                    identity_ids: vec![identity_id],
                    role,
                };
                let filters = vec![side(Role::Sender), side(Role::Recipient)];
                let resolved =
                    ResolvedFilters::resolve(filters, |_| None, platform_version).ok()?;
                Some((identity_id, Arc::new(resolved)))
            })
            .collect();
        Self { sides }
    }

    /// The identities `transition` involves, as the subscription's filter code decides it.
    pub(super) fn involved(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Vec<Involved> {
        self.sides
            .iter()
            .filter_map(|(identity_id, sides)| {
                let matched = sides.matches(transition, platform_version)?;
                Some(Involved {
                    identity_id: *identity_id,
                    signed: matched.matched_filters.contains(&SIGNED),
                    credited: matched.matched_filters.contains(&CREDITED),
                })
            })
            .collect()
    }
}
