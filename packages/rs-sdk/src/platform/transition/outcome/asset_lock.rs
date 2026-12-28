//! What a proven read of an asset lock says about an identity create it funds.

use crate::Error;
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValueGettersV0;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::version::PlatformVersion;

/// Whether `lock` proves that the identity create `raw` failed in a block and paid for it.
///
/// `raw` is the transaction as it was broadcast, with or without its witness, and
/// `platform_version` the one it was built for. `lock` is the state of its asset lock from a read
/// whose proof the SDK verified ([`Fetch`](crate::platform::Fetch) of [`StoredAssetLockInfo`]).
///
/// `true` proves that a block refused an identity create with this content, in this wire form, and
/// charged its asset lock, and that Platform refuses the same from then on, without a fee. The
/// same registration in the other wire form is not refused for this. The lock keeps the rest of
/// its value for another transition: an identity create with other content, such as a higher user
/// fee increase or other keys, or anything else an asset lock can fund.
///
/// `false` proves nothing. The transition may still execute, may have executed, or may have
/// failed and paid: a lock charged too many times is used up, and its record of the attempts is
/// gone. The state of another asset lock also gives `false`, never a wrong `true`, since the
/// content names the lock.
///
/// Any other transition is refused with [`Error::InvalidRequest`]. A transaction that cannot be
/// decoded is an [`Error::Protocol`].
pub fn asset_lock_records_paid_failure(
    raw: &RawStateTransition,
    lock: &StoredAssetLockInfo,
    platform_version: &PlatformVersion,
) -> Result<bool, Error> {
    let tag = raw.asset_lock_usage_tag(platform_version)?.ok_or_else(|| {
        Error::InvalidRequest(
            "only an identity create can be looked up in its asset lock's record of paid failures"
                .to_string(),
        )
    })?;
    Ok(match lock {
        StoredAssetLockInfo::PartiallyConsumed(value) => value.used_tags_ref().contains(&tag),
        StoredAssetLockInfo::FullyConsumed | StoredAssetLockInfo::NotPresent => false,
    })
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{identity_create, shielded_transfer};
    use super::*;
    use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
    use dpp::platform_value::Bytes32;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::StateTransition;

    fn legacy(transition: &StateTransition) -> RawStateTransition {
        RawStateTransition {
            transaction: transition.serialize_to_bytes().expect("expected bytes"),
            witness: None,
        }
    }

    fn split(transition: &StateTransition) -> RawStateTransition {
        RawStateTransition::split(transition, None, PlatformVersion::latest())
            .expect("expected the split form")
    }

    fn tag(raw: &RawStateTransition) -> Bytes32 {
        raw.asset_lock_usage_tag(PlatformVersion::latest())
            .expect("expected to compute the tag")
            .expect("expected a tag")
    }

    fn charged_by(used_tags: Vec<Bytes32>) -> StoredAssetLockInfo {
        StoredAssetLockInfo::PartiallyConsumed(
            AssetLockValue::new(1_000, vec![], 400, used_tags, PlatformVersion::latest())
                .expect("expected an asset lock value"),
        )
    }

    fn records(raw: &RawStateTransition, lock: &StoredAssetLockInfo) -> bool {
        asset_lock_records_paid_failure(raw, lock, PlatformVersion::latest())
            .expect("expected an answer")
    }

    #[test]
    fn should_find_the_paid_failure_of_an_identity_create_in_either_form() {
        let other = tag(&legacy(&identity_create(1)));
        for raw in [legacy(&identity_create(0)), split(&identity_create(0))] {
            assert!(records(&raw, &charged_by(vec![other, tag(&raw)])));
        }
    }

    #[test]
    fn should_not_take_another_attempt_s_paid_failure_for_this_one() {
        let sent = split(&identity_create(0));
        // The same registration in the other form, and signed again with a higher fee.
        for other in [legacy(&identity_create(0)), split(&identity_create(1))] {
            assert!(!records(&sent, &charged_by(vec![tag(&other)])));
        }
    }

    #[test]
    fn should_find_nothing_in_an_asset_lock_that_is_untouched_or_used_up() {
        let raw = split(&identity_create(0));
        for lock in [
            StoredAssetLockInfo::NotPresent,
            StoredAssetLockInfo::FullyConsumed,
        ] {
            assert!(!records(&raw, &lock));
        }
    }

    #[test]
    fn should_refuse_a_transition_no_asset_lock_funds() {
        let result = asset_lock_records_paid_failure(
            &legacy(&shielded_transfer()),
            &StoredAssetLockInfo::NotPresent,
            PlatformVersion::latest(),
        );
        assert!(
            matches!(result, Err(Error::InvalidRequest(_))),
            "{result:?}"
        );
    }

    #[test]
    fn should_give_a_protocol_error_for_a_transaction_it_cannot_decode() {
        for mut raw in [legacy(&identity_create(0)), split(&identity_create(0))] {
            raw.transaction.pop();
            let result = asset_lock_records_paid_failure(
                &raw,
                &StoredAssetLockInfo::NotPresent,
                PlatformVersion::latest(),
            );
            assert!(matches!(result, Err(Error::Protocol(_))), "{result:?}");
        }
    }
}
