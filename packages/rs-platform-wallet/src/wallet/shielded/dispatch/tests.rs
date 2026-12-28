use std::sync::{Arc, Mutex};

use dpp::prelude::Identifier;
use dpp::shielded::SerializedAction;
use dpp::state_transition::batch_transition::batched_transition::token_burn_from_pool_transition::{
    TokenBurnFromPoolTransition, TokenBurnFromPoolTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::token_shielded_transfer_transition::{
    TokenShieldedTransferTransition, TokenShieldedTransferTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::token_unshield_transition::{
    TokenUnshieldTransition, TokenUnshieldTransitionV0,
};
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::v0::TokenShieldedTransferWithShieldedFeeTransitionV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::v0::TokenUnshieldWithShieldedFeeTransitionV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::error::PlatformWalletError;
use crate::wallet::shielded::{FileBackedShieldedStore, NetworkShieldedCoordinator};
use crate::PaymentDelivery;

/// What a hook's `admit` was asked: wallet, account, activity id and transition hash.
pub(in crate::wallet::shielded) type AdmitQuestion = (WalletId, u32, [u8; 32], [u8; 32]);

/// A hook that accepts or refuses every spend and every re-broadcast, and keeps what it was shown
/// and asked.
pub(in crate::wallet::shielded) struct RecordingHook {
    accepts: bool,
    shown: Mutex<Vec<ShieldedDispatchPayload>>,
    asked: Mutex<Vec<AdmitQuestion>>,
}

impl RecordingHook {
    pub(in crate::wallet::shielded) fn new(accepts: bool) -> Self {
        Self {
            accepts,
            shown: Mutex::default(),
            asked: Mutex::default(),
        }
    }

    fn answer(&self) -> Result<(), DispatchRefused> {
        if self.accepts {
            Ok(())
        } else {
            Err(DispatchRefused::new("refused by the host"))
        }
    }

    pub(in crate::wallet::shielded) fn asked(&self) -> Vec<AdmitQuestion> {
        self.asked.lock().unwrap().clone()
    }

    pub(in crate::wallet::shielded) fn shown(&self) -> Vec<ShieldedDispatchPayload> {
        self.shown.lock().unwrap().clone()
    }
}

#[async_trait]
impl ShieldedDispatch for RecordingHook {
    async fn dispatch(&self, payload: ShieldedDispatchPayload) -> Result<(), DispatchRefused> {
        self.shown.lock().unwrap().push(payload);
        self.answer()
    }

    async fn admit(
        &self,
        wallet_id: WalletId,
        account_index: u32,
        activity_id: [u8; 32],
        st_hash: [u8; 32],
    ) -> Result<(), DispatchRefused> {
        self.asked
            .lock()
            .unwrap()
            .push((wallet_id, account_index, activity_id, st_hash));
        self.answer()
    }
}

/// A hook that never answers a dispatch, and admits nothing.
pub(in crate::wallet::shielded) struct SilentHook;

#[async_trait]
impl ShieldedDispatch for SilentHook {
    async fn dispatch(&self, _: ShieldedDispatchPayload) -> Result<(), DispatchRefused> {
        std::future::pending().await
    }

    async fn admit(
        &self,
        _: WalletId,
        _: u32,
        _: [u8; 32],
        _: [u8; 32],
    ) -> Result<(), DispatchRefused> {
        Err(DispatchRefused::new("never accepted"))
    }
}

/// A hook whose `admit` stops the pass, then answers `answer`, or never answers.
pub(in crate::wallet::shielded) struct StopDuringAdmit {
    pub(in crate::wallet::shielded) cancel: CancellationToken,
    pub(in crate::wallet::shielded) answer: Option<bool>,
}

#[async_trait]
impl ShieldedDispatch for StopDuringAdmit {
    async fn dispatch(&self, _: ShieldedDispatchPayload) -> Result<(), DispatchRefused> {
        Err(DispatchRefused::new("unused"))
    }

    async fn admit(
        &self,
        _: WalletId,
        _: u32,
        _: [u8; 32],
        _: [u8; 32],
    ) -> Result<(), DispatchRefused> {
        self.cancel.cancel();
        match self.answer {
            Some(true) => Ok(()),
            Some(false) => Err(DispatchRefused::new("refused")),
            None => std::future::pending().await,
        }
    }
}

/// A coordinator's hook is set once, and a second one is refused and
/// changes nothing.
#[test]
fn should_set_the_hook_once() {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    let coordinator = NetworkShieldedCoordinator::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        dashcore::Network::Testnet,
        path.clone(),
        FileBackedShieldedStore::open_path(&path, 100).expect("the store"),
    );
    assert!(coordinator.shielded_dispatch().is_none());
    let hook: Arc<dyn ShieldedDispatch> = Arc::new(RecordingHook::new(true));
    coordinator
        .set_shielded_dispatch(Arc::clone(&hook))
        .expect("set");
    assert!(matches!(
        coordinator.set_shielded_dispatch(Arc::new(RecordingHook::new(true))),
        Err(PlatformWalletError::InvalidParameter(_))
    ));
    let set = coordinator.shielded_dispatch().expect("the hook is set");
    assert!(std::ptr::addr_eq(set, Arc::as_ptr(&hook)));
}

const TOKEN: [u8; 32] = [0x21; 32];
const RECIPIENT: [u8; 32] = [0x22; 32];
const TOKEN_ANCHOR: [u8; 32] = [0x23; 32];

fn action(nullifier: u8) -> SerializedAction {
    SerializedAction {
        nullifier: [nullifier; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    }
}

fn token_base() -> TokenBaseTransition {
    TokenBaseTransition::V0(TokenBaseTransitionV0 {
        identity_contract_nonce: 1,
        token_contract_position: 0,
        data_contract_id: Identifier::from([0x20; 32]),
        token_id: Identifier::from(TOKEN),
        using_group_info: None,
    })
}

fn batch(items: Vec<TokenTransition>) -> StateTransition {
    StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::from([0x24; 32]),
        transitions: items.into_iter().map(BatchedTransition::Token).collect(),
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: vec![0; 65].into(),
    }))
}

fn batched_transfer() -> TokenTransition {
    TokenTransition::ShieldedTransfer(TokenShieldedTransferTransition::V0(
        TokenShieldedTransferTransitionV0 {
            base: token_base(),
            actions: vec![action(0x31), action(0x32)],
            anchor: TOKEN_ANCHOR,
            proof: vec![],
            binding_signature: [0; 64],
        },
    ))
}

/// Every token spend the wallet makes, with its fee paid by the credit pool
/// or by an identity, is shown under its own kind, with the token pool side
/// apart from the credit pool side.
#[test]
fn should_name_every_token_spend_and_its_token_pool_side() {
    let token_actions = || vec![action(0x31), action(0x32)];
    let fee_actions = || vec![action(0x41), action(0x42)];
    let transfer = ShieldedDispatchKind::TokenTransfer { token_id: TOKEN };
    let unshield = ShieldedDispatchKind::TokenUnshield {
        token_id: TOKEN,
        recipient_id: RECIPIENT,
    };
    let purchase = StateTransition::TokenPurchaseFromShieldedPool(
        TokenPurchaseFromShieldedPoolTransition::V0(TokenPurchaseFromShieldedPoolTransitionV0 {
            data_contract_id: Identifier::from([0x20; 32]),
            token_contract_position: 0,
            token_id: Identifier::from(TOKEN),
            token_count: 1,
            total_agreed_price: 1,
            token_actions: token_actions(),
            token_anchor: TOKEN_ANCHOR,
            token_proof: vec![],
            token_binding_signature: [0; 64],
            fee_actions: fee_actions(),
            fee_anchor: [0; 32],
            fee_proof: vec![],
            fee_binding_signature: [0; 64],
            credit_amount: 1,
        }),
    );
    let pool_paid_transfer = StateTransition::TokenShieldedTransferWithShieldedFee(
        TokenShieldedTransferWithShieldedFeeTransition::V0(
            TokenShieldedTransferWithShieldedFeeTransitionV0 {
                data_contract_id: Identifier::from([0x20; 32]),
                token_contract_position: 0,
                token_id: Identifier::from(TOKEN),
                token_actions: token_actions(),
                token_anchor: TOKEN_ANCHOR,
                token_proof: vec![],
                token_binding_signature: [0; 64],
                fee_actions: fee_actions(),
                fee_anchor: [0; 32],
                fee_proof: vec![],
                fee_binding_signature: [0; 64],
                credit_amount: 1,
            },
        ),
    );
    let pool_paid_unshield = StateTransition::TokenUnshieldWithShieldedFee(
        TokenUnshieldWithShieldedFeeTransition::V0(TokenUnshieldWithShieldedFeeTransitionV0 {
            data_contract_id: Identifier::from([0x20; 32]),
            token_contract_position: 0,
            token_id: Identifier::from(TOKEN),
            recipient_id: Identifier::from(RECIPIENT),
            amount: 1,
            token_actions: token_actions(),
            token_anchor: TOKEN_ANCHOR,
            token_proof: vec![],
            token_binding_signature: [0; 64],
            fee_actions: fee_actions(),
            fee_anchor: [0; 32],
            fee_proof: vec![],
            fee_binding_signature: [0; 64],
            credit_amount: 1,
        }),
    );
    let batched_unshield =
        TokenTransition::Unshield(TokenUnshieldTransition::V0(TokenUnshieldTransitionV0 {
            base: token_base(),
            amount: 1,
            recipient_id: Identifier::from(RECIPIENT),
            actions: token_actions(),
            anchor: TOKEN_ANCHOR,
            proof: vec![],
            binding_signature: [0; 64],
        }));
    let batched_burn = TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(
        TokenBurnFromPoolTransitionV0 {
            base: token_base(),
            amount: 1,
            actions: token_actions(),
            anchor: TOKEN_ANCHOR,
            proof: vec![],
            binding_signature: [0; 64],
            public_note: None,
        },
    ));
    let id = SubwalletId::new([0x25; 32], 7);
    let note = TokenPoolNote {
        id,
        token_id: Identifier::from(TOKEN),
        position: 3,
        cmx: [0x51; 32],
        nullifier: [0x31; 32],
        value: 9,
        note_data: vec![0; 115],
        block_height: 1,
        is_spent: false,
        reserved_by: None,
    };
    let credit_side = vec![[0x41; 32], [0x42; 32]];
    for (transition, kind, spends_token_notes, published) in [
        (
            purchase,
            ShieldedDispatchKind::TokenPurchase { token_id: TOKEN },
            false,
            credit_side.clone(),
        ),
        (pool_paid_transfer, transfer, true, credit_side.clone()),
        (pool_paid_unshield, unshield, true, credit_side),
        (batch(vec![batched_transfer()]), transfer, true, vec![]),
        (batch(vec![batched_unshield]), unshield, true, vec![]),
        (
            batch(vec![batched_burn]),
            ShieldedDispatchKind::TokenBurn { token_id: TOKEN },
            true,
            vec![],
        ),
    ] {
        let payload = ShieldedDispatchPayload::of(
            id,
            [0x26; 32],
            [0x27; 32],
            &[],
            std::slice::from_ref(&note),
            &transition,
        )
        .expect("shown");
        assert_eq!(payload.kind, kind);
        assert_eq!(payload.published_nullifiers, published, "{kind:?}");
        assert_eq!(
            payload.token_spend,
            spends_token_notes.then(|| DispatchedTokenSpend {
                token_id: TOKEN,
                anchor: TOKEN_ANCHOR,
                selected_notes: vec![DispatchedNote {
                    nullifier: [0x31; 32],
                    cmx: [0x51; 32],
                    value: 9,
                    position: 3,
                }],
                published_nullifiers: vec![[0x31; 32], [0x32; 32]],
            }),
            "{kind:?}"
        );
    }
}

/// The wallet makes no spend out of a batch of several items, so one is not
/// shown under the kind of its first item.
#[test]
fn should_not_name_a_batch_of_several_items() {
    let transition = batch(vec![batched_transfer(), batched_transfer()]);
    assert_eq!(classify(&transition, &[]), None);
}

/// A spend the wallet itself cannot show is no refusal of the host's: the hook is not asked, and
/// the error says the wallet failed and nothing was sent.
#[tokio::test]
async fn should_not_report_a_spend_it_cannot_show_as_a_refusal_of_the_host() {
    let hook = RecordingHook::new(true);
    let failure = crate::wallet::shielded::operations::await_dispatch(
        SpendDispatch::of_credit_spend(&hook),
        SubwalletId::new([0x25; 32], 7),
        None,
        [0; 32],
        &[],
        &batch(vec![batched_transfer()]),
    )
    .await
    .unwrap_err();
    assert!(failure.never_delivered);
    assert_eq!(failure.error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(matches!(
        failure.error,
        PlatformWalletError::RefusedBeforeDispatch { source }
            if matches!(*source, PlatformWalletError::ShieldedBuildError(_))
    ));
    assert!(hook.shown().is_empty());
}
