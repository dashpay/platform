//! The activity row of a shield of public credits, from the send to the scan that confirms it.

use dashcore::OutPoint;
use dpp::shielded::SerializedAction;
use drive_proof_verifier::types::ShieldedEncryptedNote;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::test_support::prelude::*;
use crate::wallet::shielded::cancelled_scan_tests::{
    activity, chunked_pool_at, coordinator_over, viewing_keys, WALLET,
};

const AMOUNT: Credits = 30_000_000;
/// The height the scan reads the pool at.
const SCANNED_AT: u64 = 110;

/// The row of a shield reads pending until a scan confirms it. That also holds for a shield paid to
/// another wallet: its note is not this wallet's, and the scan recovers it with the outgoing viewing
/// key of the account. So whoever settles the shield's record can leave the row of a shield that
/// executed to the scan, whoever it pays.
#[tokio::test]
async fn should_confirm_the_pending_row_of_a_shield_whoever_it_pays() {
    let keys = viewing_keys();
    let third_party = fixtures::orchard_keys(&[0x43; 64], 0).default_address;
    for recipient in [None, Some(third_party)] {
        let address = recipient.unwrap_or(keys.default_address);
        let (note, _) = fixtures::encrypted_note(address, &keys.outgoing_viewing_key, AMOUNT, None);
        let (sdk, _) = chunked_pool_at(&[vec![note.clone()]], SCANNED_AT).await;
        let (coordinator, _host) = coordinator_over(sdk, &keys).await;
        ShieldOutput::new(
            SubwalletId::new(WALLET, 0),
            keys.clone(),
            recipient.as_ref(),
            ShieldedActivityKind::ShieldFromAssetLock,
            AMOUNT,
            [0; 36],
        )
        .unwrap()
        .stage_row(
            coordinator.store(),
            &fixtures::asset_lock_shield(
                OutPoint::null(),
                42,
                vec![action_of(note)],
                AMOUNT,
                PlatformVersion::latest().protocol_version,
            ),
        )
        .await
        .unwrap();
        let pending = activity(&coordinator).await;
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert_eq!(pending[0].status, ShieldedActivityStatus::Pending);

        let summary = coordinator.sync(true, &CancellationToken::new()).await;

        assert_eq!(summary.success_count(), 1);
        let confirmed = activity(&coordinator).await;
        assert_eq!(confirmed.len(), 1, "the same row: {confirmed:?}");
        assert_eq!(confirmed[0].id, pending[0].id);
        assert_eq!(confirmed[0].kind, pending[0].kind);
        assert_eq!(confirmed[0].status, ShieldedActivityStatus::Confirmed);
        assert_eq!(confirmed[0].block_height, Some(SCANNED_AT));
    }
}

/// The action of a bundle that carries `note`.
fn action_of(note: ShieldedEncryptedNote) -> SerializedAction {
    SerializedAction {
        nullifier: note.nullifier.try_into().unwrap(),
        rk: [2; 32],
        cmx: note.cmx.try_into().unwrap(),
        encrypted_note: note.encrypted_note,
        cv_net: note.cv_net.try_into().unwrap(),
        spend_auth_sig: [6; 64],
    }
}
