use super::*;
use crate::wallet::shielded::keys::OrchardKeySet;
use dashcore::Network;
use key_wallet::PlatformP2PKHAddress;

fn keyset(seed_byte: u8) -> OrchardKeySet {
    OrchardKeySet::from_seed(&[seed_byte; 32], Network::Testnet, 0)
        .expect("ZIP-32 derivation from a fixed seed should succeed")
}

#[test]
fn should_route_payout_fees_and_activity_by_destination() {
    let recipient = default_orchard_address(&keyset(42).viewing_keys()).unwrap();
    let raw = recipient.to_raw_bytes();
    let identity = Identifier::from([6; 32]);
    let top_up = Payout::IdentityTopUp(identity);
    assert_eq!(
        top_up.terms(),
        (
            "identity top up from shielded pool",
            ShieldedFeeKind::IdentityTopUp,
            ShieldedActivityKind::IdentityTopUp {
                identity_id: identity.to_buffer()
            }
        )
    );
    assert_eq!(top_up.counterparty(), identity.to_vec());
    assert_eq!(top_up.memo(), [0; 36]);

    let transfer = Payout::Transfer {
        recipient,
        memo: [7; 36],
    };
    assert_eq!(
        transfer.terms(),
        (
            "transfer",
            ShieldedFeeKind::Base,
            ShieldedActivityKind::Sent
        )
    );
    assert_eq!(transfer.counterparty(), raw);
    assert_eq!(transfer.memo(), [7; 36]);

    let address = PlatformAddress::P2pkh([5; 20]);
    let unshield = Payout::Unshield(address);
    assert_eq!(
        unshield.terms(),
        (
            "unshield",
            ShieldedFeeKind::Unshield,
            ShieldedActivityKind::Unshield
        )
    );
    assert_eq!(unshield.counterparty(), address.to_bytes());
    assert_eq!(unshield.memo(), [0; 36]);

    let address = PlatformP2PKHAddress::new([5; 20]).to_address(Network::Testnet);
    let withdrawal = Payout::Withdrawal {
        address: &address,
        core_fee_per_byte: 2,
    };
    assert_eq!(
        withdrawal.terms(),
        (
            "withdraw",
            ShieldedFeeKind::Withdrawal,
            ShieldedActivityKind::Withdrawal
        )
    );
    assert_eq!(
        withdrawal.counterparty(),
        address.script_pubkey().to_bytes()
    );
    assert_eq!(withdrawal.memo(), [0; 36]);
}

/// `None` = the self-shield: the default address, `Shield`/`In`,
/// no counterparty — exactly what the pre-recipient path produced.
#[test]
fn no_recipient_resolves_to_the_default_address_as_shield_in() {
    let keys = keyset(0x42).viewing_keys();

    let resolved = resolve_shield_recipient(&keys, None).expect("self-shield must always resolve");

    assert_eq!(
        resolved.address.to_raw_bytes(),
        keys.default_address.to_raw_address_bytes(),
        "the self-shield note must go to the account's default address"
    );
    assert_eq!(resolved.counterparty, None);
    assert_eq!(resolved.kind, ShieldedActivityKind::Shield);
    assert_eq!(resolved.direction, ShieldedDirection::In);
}

/// A third-party address resolves to `Sent`/`Out` with the raw
/// 43-byte address as counterparty — the classification the scan
/// deriver produces for an OVK-recovered send to a non-own address,
/// so live and restored rows agree.
#[test]
fn external_recipient_resolves_as_sent_out_with_raw_counterparty() {
    let keys = keyset(0x42).viewing_keys();
    let external = keyset(0x24).viewing_keys().default_address;

    let resolved = resolve_shield_recipient(&keys, Some(&external))
        .expect("a third-party recipient must resolve");

    assert_eq!(
        resolved.address.to_raw_bytes(),
        external.to_raw_address_bytes(),
        "the note must be built for the recipient's address"
    );
    assert_eq!(
        resolved.counterparty,
        Some(external.to_raw_address_bytes().to_vec()),
        "the activity row must carry the recipient as raw 43 bytes"
    );
    assert_eq!(resolved.kind, ShieldedActivityKind::Sent);
    assert_eq!(resolved.direction, ShieldedDirection::Out);
}

/// The account's own default address is not a third party: a
/// `Sent`/`Out` live row for it would diverge from the self-pay row
/// a restore's scan derives, so it must be rejected up front.
#[test]
fn own_default_address_as_recipient_is_rejected() {
    let keys = keyset(0x42).viewing_keys();
    let own = keys.default_address;

    let error = resolve_shield_recipient(&keys, Some(&own))
        .expect_err("the account's own address must be rejected");
    assert!(
        error
            .to_string()
            .contains("belongs to this shielded account"),
        "unexpected error: {error}"
    );
}

/// Orchard addresses are diversified, so ownership cannot be a
/// fixed-address comparison: a non-default diversified index of the
/// SAME account must also be recognized (via the IVK) and rejected.
#[test]
fn own_diversified_address_as_recipient_is_rejected() {
    let ks = keyset(0x42);
    let diversified = ks.address_at(7);
    let keys = ks.viewing_keys();
    assert_ne!(
        diversified.to_raw_address_bytes(),
        keys.default_address.to_raw_address_bytes(),
        "test needs a non-default diversified address"
    );

    resolve_shield_recipient(&keys, Some(&diversified))
        .expect_err("an own diversified address must be rejected");
}
