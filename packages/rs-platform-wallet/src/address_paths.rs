//! BIP32 path rendering for upstream-emitted [`DerivedAddress`]
//! event payloads.

use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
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
    let mut path: DerivationPath = derived.account_type.derivation_path(network);
    let index = ChildIndex::new(derived.derivation_index).ok()?;
    let leaf = match derived.pool_type {
        AddressPoolType::External => {
            path = path.child(ChildNumber::Normal(ChildIndex::ZERO));
            ChildNumber::Normal(index)
        }
        AddressPoolType::Internal => {
            path = path.child(ChildNumber::Normal(ChildIndex::new_const(1)));
            ChildNumber::Normal(index)
        }
        AddressPoolType::Absent => ChildNumber::Normal(index),
        AddressPoolType::AbsentHardened => ChildNumber::Hardened(index),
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
