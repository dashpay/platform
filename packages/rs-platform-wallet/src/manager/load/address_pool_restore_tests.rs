use super::*;
use crate::wallet::address_pool_restore::{derive_through, MAX_RESTORE_GAP_FILL};
use key_wallet::bip32::{ChildIndex, ExtendedPrivKey, ExtendedPubKey};
use key_wallet::managed_account::address_pool::AddressState;
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;

const BIP44_0: AccountType = AccountType::Standard {
    index: ChildIndex::ZERO,
    standard_account_type: StandardAccountType::BIP44Account,
};

fn wallet_and_info() -> (Wallet, ManagedWalletInfo) {
    let wallet = Wallet::from_seed_bytes(
        [5u8; 64],
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("wallet from seed");
    let info = ManagedWalletInfo::from_wallet(&wallet, 0);
    (wallet, info)
}

fn external_pool(info: &mut ManagedWalletInfo) -> &mut AddressPool {
    info.accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("BIP44 account 0")
        .managed_account_type_mut()
        .address_pools_mut()
        .into_iter()
        .find(|pool| pool.pool_type() == AddressPoolType::External)
        .expect("external pool")
}

fn entry(
    account_type: AccountType,
    pool_type: AddressPoolType,
    addresses: Vec<key_wallet::AddressInfo>,
) -> AccountAddressPoolEntry {
    AccountAddressPoolEntry {
        account_type,
        pool_type,
        addresses,
    }
}

#[test]
fn should_restore_a_row_leaving_a_gap_with_its_accounts_key_source() {
    let (wallet, mut info) = wallet_and_info();
    let mut probe = external_pool(&mut info).clone();
    let index = probe.highest_generated().map_or(0, |h| h + 1) + 5;
    derive_through(&mut probe, &wallet.key_source_for_account(BIP44_0), index)
        .expect("derive the persisted row");
    let mut row = probe.addresses()[&index].clone();
    row.state = AddressState::Used;

    let stats = restore_account_address_pools(
        &wallet,
        &mut info,
        vec![entry(BIP44_0, AddressPoolType::External, vec![row])],
    );

    assert_eq!(
        stats,
        AddressPoolRestoreStats {
            routed: 1,
            dropped: 0,
            ..Default::default()
        }
    );
    let pool = external_pool(&mut info);
    assert!((0..index).all(|i| pool.addresses().contains_key(&i)));
    assert!(pool.addresses()[&(index - 1)].is_available());
    assert_eq!(pool.highest_used(), Some(index));
}

/// A lost invitation row may hold a key already exported in a voucher,
/// and the chain cannot show it was used, so the next voucher after a
/// restart must take a never-issued index instead.
#[test]
fn should_not_reissue_a_lost_invitation_row_after_restart() {
    let (wallet, mut info) = wallet_and_info();
    let key_source = wallet.key_source_for_account(AccountType::IdentityInvitation);
    let mut probe = info
        .accounts
        .identity_invitation
        .as_mut()
        .expect("managed invitation account")
        .managed_account_type_mut()
        .address_pools_mut()
        .remove(0)
        .clone();
    let lost = probe.highest_generated().map_or(0, |h| h + 1);
    // Used rows through `lost + 1`, then the unused window the wallet
    // derived past them.
    let last = lost + 1 + probe.gap_limit();
    derive_through(&mut probe, &key_source, last).expect("derive the probe rows");
    let rows = (0..=last)
        .filter(|index| *index != lost)
        .map(|index| {
            let mut row = probe.addresses()[&index].clone();
            if index <= lost + 1 {
                row.state = AddressState::Used;
            }
            row
        })
        .collect();

    restore_account_address_pools(
        &wallet,
        &mut info,
        vec![entry(
            AccountType::IdentityInvitation,
            probe.pool_type(),
            rows,
        )],
    );

    // The selection `AssetLockManager::peek_next_funding_address` makes:
    // no key source, so only an already derived, unused row is eligible.
    let next = info
        .accounts
        .identity_invitation
        .as_mut()
        .expect("managed invitation account")
        .next_address(None)
        .expect("next funding address");
    assert_eq!(next, probe.addresses()[&(lost + 2)].address);
}

/// A lost invitation row may hold an exported voucher key whether it
/// lies inside the window `from_wallet` pre-derives (index 2) or is
/// derived to close the gap below a later row (index 5): with used rows
/// 0–6 persisted except the lost one, the next voucher takes index 7.
#[test]
fn should_not_reissue_a_lost_invitation_row_below_the_highest_persisted_row() {
    let highest_used = 6;
    for lost in [2, 5] {
        let (wallet, mut info) = wallet_and_info();
        let key_source = wallet.key_source_for_account(AccountType::IdentityInvitation);
        let mut pool = info
            .accounts
            .identity_invitation
            .as_mut()
            .expect("managed invitation account")
            .managed_account_type_mut()
            .address_pools_mut()
            .remove(0)
            .clone();
        // The unused window the wallet derived past the used rows.
        let last = highest_used + pool.gap_limit();
        derive_through(&mut pool, &key_source, last).expect("derive the persisted rows");
        let rows = (0..=last)
            .filter(|index| *index != lost)
            .map(|index| {
                let mut row = pool.addresses()[&index].clone();
                if index <= highest_used {
                    row.state = AddressState::Used;
                }
                row
            })
            .collect();

        restore_account_address_pools(
            &wallet,
            &mut info,
            vec![entry(
                AccountType::IdentityInvitation,
                pool.pool_type(),
                rows,
            )],
        );

        // The selection `AssetLockManager::peek_next_funding_address` makes.
        let next = info
            .accounts
            .identity_invitation
            .as_mut()
            .expect("managed invitation account")
            .next_address(None)
            .expect("next funding address");
        assert_ne!(next, pool.addresses()[&lost].address, "lost index {lost}");
        assert_eq!(
            next,
            pool.addresses()[&(highest_used + 1)].address,
            "lost index {lost}"
        );
    }
}

#[test]
fn should_issue_the_next_invitation_key_despite_an_invalid_persisted_index() {
    let (wallet, mut info) = wallet_and_info();
    let pool = info
        .accounts
        .identity_invitation
        .as_mut()
        .expect("managed invitation account")
        .managed_account_type_mut()
        .address_pools_mut()
        .remove(0);
    let mut used = pool.addresses()[&0].clone();
    used.state = AddressState::Used;
    let expected = pool.addresses()[&1].address.clone();
    let mut corrupt = pool.addresses()[&2].clone();
    corrupt.index = u32::MAX;
    let pool_type = pool.pool_type();

    let stats = restore_account_address_pools(
        &wallet,
        &mut info,
        vec![entry(
            AccountType::IdentityInvitation,
            pool_type,
            vec![used, corrupt],
        )],
    );

    assert_eq!(stats.routed, 1);
    assert_eq!(stats.dropped, 1);
    assert!(stats.funding_issuance_floors.is_empty());
    let next = info
        .accounts
        .identity_invitation
        .as_mut()
        .expect("managed invitation account")
        .next_address(None)
        .expect("next funding address");
    assert_eq!(next, expected);
}

#[test]
fn should_share_one_gap_fill_budget_across_entries_for_the_same_pool() {
    let (wallet, mut info) = wallet_and_info();
    let mut probe = external_pool(&mut info).clone();
    let first = probe.highest_generated().map_or(0, |h| h + 1) + MAX_RESTORE_GAP_FILL / 2;
    let second = first + 1 + MAX_RESTORE_GAP_FILL / 2 + 1;
    derive_through(&mut probe, &wallet.key_source_for_account(BIP44_0), second)
        .expect("derive the persisted rows");
    let row = |index: u32| vec![probe.addresses()[&index].clone()];

    let stats = restore_account_address_pools(
        &wallet,
        &mut info,
        vec![
            entry(BIP44_0, AddressPoolType::External, row(first)),
            entry(BIP44_0, AddressPoolType::External, row(second)),
        ],
    );

    assert_eq!(
        stats,
        AddressPoolRestoreStats {
            routed: 1,
            dropped: 1,
            ..Default::default()
        }
    );
}

#[test]
fn should_drop_a_pool_whose_account_the_wallet_does_not_hold() {
    let (wallet, mut info) = wallet_and_info();
    let row = external_pool(&mut info).addresses()[&0].clone();

    let stats = restore_account_address_pools(
        &wallet,
        &mut info,
        vec![entry(
            AccountType::CoinJoin {
                index: ChildIndex::new_const(9),
            },
            AddressPoolType::External,
            vec![row],
        )],
    );

    assert_eq!(
        stats,
        AddressPoolRestoreStats {
            routed: 0,
            dropped: 1,
            ..Default::default()
        }
    );
}

#[test]
fn should_drop_a_pool_whose_type_the_account_lacks() {
    let (wallet, mut info) = wallet_and_info();
    let row = external_pool(&mut info).addresses()[&0].clone();

    let stats = restore_account_address_pools(
        &wallet,
        &mut info,
        vec![entry(BIP44_0, AddressPoolType::AbsentHardened, vec![row])],
    );

    assert_eq!(
        stats,
        AddressPoolRestoreStats {
            routed: 0,
            dropped: 1,
            ..Default::default()
        }
    );
}

/// A DashPay payout address reserved for a withdrawal is used whether or
/// not the withdrawal reached Core, so a lost row of the contact's pool
/// must not be handed out again after a restart.
#[test]
fn should_not_reissue_a_lost_dashpay_payment_address_after_restart() {
    let (mut wallet, mut info) = wallet_and_info();
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: [0xAA; 32],
        friend_identity_id: [0x01; 32],
    };
    let account_type = AccountType::DashpayExternalAccount {
        index: key.index,
        user_identity_id: key.user_identity_id,
        friend_identity_id: key.friend_identity_id,
    };
    let contact_xpub = ExtendedPubKey::from_priv(
        &ExtendedPrivKey::new_master(Network::Testnet, &[1; 32]).expect("master"),
    );
    wallet
        .add_account(account_type, Some(contact_xpub))
        .expect("add the contact account");
    let managed = ManagedCoreFundsAccount::from_account(
        wallet
            .accounts
            .account_of_type(account_type)
            .expect("contact account"),
    )
    .expect("managed contact account");
    info.accounts
        .insert_funds_bearing_account(managed)
        .expect("register the managed contact account");
    let key_source = wallet.key_source_for_account(account_type);
    let mut probe = info.accounts.dashpay_external_accounts[&key]
        .managed_account_type()
        .address_pools()[0]
        .clone();
    let lost = probe.highest_generated().map_or(0, |h| h + 1);
    // Used rows through `lost + 1`, then the unused window past them.
    let last = lost + 1 + probe.gap_limit();
    derive_through(&mut probe, &key_source, last).expect("derive the probe rows");
    let rows = (0..=last)
        .filter(|index| *index != lost)
        .map(|index| {
            let mut row = probe.addresses()[&index].clone();
            if index <= lost + 1 {
                row.state = AddressState::Used;
            }
            row
        })
        .collect();

    restore_account_address_pools(
        &wallet,
        &mut info,
        vec![entry(account_type, probe.pool_type(), rows)],
    );

    // The selection `reserve_contact_payment_address` makes.
    let next = info
        .accounts
        .dashpay_external_accounts
        .get_mut(&key)
        .expect("managed contact account")
        .next_address(Some(&contact_xpub))
        .expect("next payment address");
    assert_eq!(next, probe.addresses()[&(lost + 2)].address);
}
