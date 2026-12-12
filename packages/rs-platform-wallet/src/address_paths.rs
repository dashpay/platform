//! BIP32 path rendering for upstream-emitted [`DerivedAddress`]
//! event payloads.

use key_wallet::bip32::{ChildNumber, DerivationPath};
use key_wallet::managed_account::address_pool::AddressPoolType;
use key_wallet::Network;

use crate::DerivedAddress;

/// Render the BIP32 derivation path for a `DerivedAddress` event
/// payload. See module-level docs for the path layout rules.
pub fn derivation_path_for_derived_address(derived: &DerivedAddress) -> Option<DerivationPath> {
    let network = if derived
        .address
        .as_unchecked()
        .is_valid_for_network(Network::Mainnet)
    {
        Network::Mainnet
    } else {
        Network::Testnet
    };
    let mut path: DerivationPath = derived.account_type.derivation_path(network).ok()?;
    let leaf = match derived.pool_type {
        AddressPoolType::External => {
            path = path.child(ChildNumber::from_normal_idx(0).ok()?);
            ChildNumber::from_normal_idx(derived.derivation_index).ok()?
        }
        AddressPoolType::Internal => {
            path = path.child(ChildNumber::from_normal_idx(1).ok()?);
            ChildNumber::from_normal_idx(derived.derivation_index).ok()?
        }
        AddressPoolType::Absent => ChildNumber::from_normal_idx(derived.derivation_index).ok()?,
        AddressPoolType::AbsentHardened => {
            ChildNumber::from_hardened_idx(derived.derivation_index).ok()?
        }
    };
    path = path.child(leaf);
    Some(path)
}

/// Display-string variant of
/// [`derivation_path_for_derived_address`]. Returns `None` for the
/// same cases.
pub fn derivation_path_string_for_derived_address(derived: &DerivedAddress) -> Option<String> {
    derivation_path_for_derived_address(derived).map(|p| p.to_string())
}
