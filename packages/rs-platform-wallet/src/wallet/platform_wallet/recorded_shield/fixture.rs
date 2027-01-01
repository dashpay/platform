//! What the tests of the shields of public credits share: bundles made without a proof, the
//! nullifiers Platform proves of them, and the rows the wallet and its host hold.

use dash_sdk::query_types::ShieldedNullifierStatus;
use dpp::fee::Credits;
use grovedb_commitment_tree::PaymentAddress;

use super::*;
use crate::test_support::prelude::*;
use crate::test_support::RecordingPersister;
use crate::wallet::identity::network::SpendAnswer;
use crate::wallet::shielded::{
    NetworkShieldedCoordinator, ShieldedActivityEntry, ShieldedStore, SubwalletId,
};

/// The seed of the wallet of the tests.
pub(crate) const SEED: [u8; 64] = [7; 64];
/// The shielded account the shields are of.
pub(crate) const SHIELDED_ACCOUNT: u32 = 0;
/// A second shielded account of the same wallet.
pub(crate) const OTHER_SHIELDED_ACCOUNT: u32 = 1;

/// The address of another wallet.
pub(crate) fn third_party() -> PaymentAddress {
    fixtures::orchard_keys(&[0x43; 64], 0).default_address
}

/// Who a shield pays: the wallet itself, or another one.
pub(crate) fn recipients() -> [Option<PaymentAddress>; 2] {
    [None, Some(third_party())]
}

pub(crate) fn timed_out() -> SpendAnswer {
    SpendAnswer::Waited(Err(dash_sdk::Error::Generic(
        "the wait timed out".to_string(),
    )))
}

/// The actions of a bundle the wallet's `account` pays `amount` to `recipient` with, or to itself
/// with none, and that is not proved: one that pays, and one whose output nobody sees.
pub(crate) fn unproved_actions(
    account: u32,
    recipient: Option<PaymentAddress>,
    amount: Credits,
) -> Vec<SerializedAction> {
    let keys = fixtures::orchard_keys(&SEED, account).viewing_keys();
    let stranger = fixtures::orchard_keys(&[0x44; 64], 0).viewing_keys();
    let action = |address, ovk, value| {
        let (note, _) = fixtures::encrypted_note(address, ovk, value, None);
        SerializedAction {
            nullifier: note.nullifier.try_into().unwrap(),
            rk: [2; 32],
            cmx: note.cmx.try_into().unwrap(),
            encrypted_note: note.encrypted_note,
            cv_net: note.cv_net.try_into().unwrap(),
            spend_auth_sig: [6; 64],
        }
    };
    vec![
        action(
            recipient.unwrap_or(keys.default_address),
            &keys.outgoing_viewing_key,
            amount,
        ),
        action(stranger.default_address, &stranger.outgoing_viewing_key, 0),
    ]
}

/// Platform proves which of the nullifiers of `actions` are recorded.
pub(crate) async fn expect_nullifiers(
    sdk: &mut dash_sdk::Sdk,
    actions: &[SerializedAction],
    recorded: [bool; 2],
) {
    let own: Vec<[u8; 32]> = actions.iter().map(|action| action.nullifier).collect();
    let statuses = own
        .iter()
        .zip(recorded)
        .map(|(nullifier, is_spent)| ShieldedNullifierStatus {
            nullifier: *nullifier,
            is_spent,
        })
        .collect();
    sdk.mock()
        .expect_fetch::<ShieldedNullifierStatuses, _>(
            ShieldedNullifiersQuery(own),
            Some(ShieldedNullifierStatuses(statuses)),
        )
        .await
        .unwrap();
}

/// The activity rows of the shielded account `account` of `wallet`.
pub(crate) async fn activity_rows(
    coordinator: &NetworkShieldedCoordinator,
    wallet: &PlatformWallet,
    account: u32,
) -> Vec<ShieldedActivityEntry> {
    let store = coordinator.store().read().await;
    store
        .get_activity(SubwalletId::new(wallet.wallet_id(), account), 0, 10)
        .unwrap()
}

/// The activity rows of `wallet` its `host` has on disk, each as often as it was written, in order.
pub(crate) fn rows_on_disk(
    host: &RecordingPersister,
    wallet: &PlatformWallet,
) -> Vec<ShieldedActivityEntry> {
    host.committed(&wallet.wallet_id())
        .into_iter()
        .flat_map(|changes| changes.shielded)
        .flat_map(|shielded| shielded.activity_entries.into_values().flatten())
        .collect()
}

/// The statuses `host` was given of the wallet's rows, in order.
pub(crate) fn statuses_given(host: &RecordingPersister) -> Vec<ShieldedActivityStatus> {
    host.stored_changesets()
        .into_iter()
        .flat_map(|changes| changes.shielded)
        .flat_map(|shielded| shielded.activity_entries.into_values().flatten())
        .map(|row| row.status)
        .collect()
}
