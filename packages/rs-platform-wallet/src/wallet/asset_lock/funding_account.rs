//! The one mapping between asset-lock funding families and the accounts
//! whose pools fund them. Restore, reconstruction and the lock builder all
//! classify funding accounts through it.

use key_wallet::account::AccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

/// The family `account_type` funds, and the account's index within it. Only a bound top-up has an
/// account of its own per identity slot; every other family has one account, at index 0. So the 0
/// of a registration says nothing about the slot a lock was made for.
pub(crate) fn funding_family(
    account_type: &AccountType,
) -> Option<(AssetLockFundingType, ChildIndex)> {
    match account_type {
        AccountType::IdentityRegistration => {
            Some((AssetLockFundingType::IdentityRegistration, ChildIndex::ZERO))
        }
        AccountType::IdentityTopUp { registration_index } => {
            Some((AssetLockFundingType::IdentityTopUp, *registration_index))
        }
        AccountType::IdentityTopUpNotBoundToIdentity => Some((
            AssetLockFundingType::IdentityTopUpNotBound,
            ChildIndex::ZERO,
        )),
        AccountType::IdentityInvitation => {
            Some((AssetLockFundingType::IdentityInvitation, ChildIndex::ZERO))
        }
        AccountType::AssetLockAddressTopUp => Some((
            AssetLockFundingType::AssetLockAddressTopUp,
            ChildIndex::ZERO,
        )),
        AccountType::AssetLockShieldedAddressTopUp => Some((
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            ChildIndex::ZERO,
        )),
        _ => None,
    }
}

pub(crate) fn funding_account_type(
    funding_type: AssetLockFundingType,
    identity_index: ChildIndex,
) -> AccountType {
    match funding_type {
        AssetLockFundingType::IdentityRegistration => AccountType::IdentityRegistration,
        AssetLockFundingType::IdentityTopUp => AccountType::IdentityTopUp {
            registration_index: identity_index,
        },
        AssetLockFundingType::IdentityTopUpNotBound => AccountType::IdentityTopUpNotBoundToIdentity,
        AssetLockFundingType::IdentityInvitation => AccountType::IdentityInvitation,
        AssetLockFundingType::AssetLockAddressTopUp => AccountType::AssetLockAddressTopUp,
        AssetLockFundingType::AssetLockShieldedAddressTopUp => {
            AccountType::AssetLockShieldedAddressTopUp
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_classify_every_funding_familys_account_as_that_family() {
        let families = [
            AssetLockFundingType::IdentityRegistration,
            AssetLockFundingType::IdentityTopUp,
            AssetLockFundingType::IdentityTopUpNotBound,
            AssetLockFundingType::IdentityInvitation,
            AssetLockFundingType::AssetLockAddressTopUp,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
        ];
        for family in families {
            match family {
                AssetLockFundingType::IdentityRegistration
                | AssetLockFundingType::IdentityTopUp
                | AssetLockFundingType::IdentityTopUpNotBound
                | AssetLockFundingType::IdentityInvitation
                | AssetLockFundingType::AssetLockAddressTopUp
                | AssetLockFundingType::AssetLockShieldedAddressTopUp => {}
            }
            let identity_index = match family {
                AssetLockFundingType::IdentityTopUp => ChildIndex::new_const(7),
                _ => ChildIndex::ZERO,
            };

            assert_eq!(
                funding_family(&funding_account_type(family, identity_index)),
                Some((family, identity_index)),
                "{family:?}"
            );
        }
    }
}
