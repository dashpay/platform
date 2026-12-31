//! C mirror of one of the wallet's own `P2pqkh` platform addresses.
//!
//! These addresses stand apart from the `P2pkh` ones
//! ([`AddressBalanceEntryFFI`](crate::platform_address_types::AddressBalanceEntryFFI)):
//! their hash is 32 bytes, their key is found by a key class and a key type
//! as well as an account and an index, and one may be held before any proof
//! has spoken for what it holds.

use dash_sdk::platform::address_sync::AddressFunds;
use dpp::identity::KeyType;
use platform_wallet::{
    P2pqkhAddressBranch, P2pqkhAddressEntry, P2pqkhAddressHash, P2pqkhAddressRecord,
    P2pqkhAddressSlot,
};

/// One `P2pqkh` address of a wallet: where its key is derived, its hash,
/// its proven state when there is one, and its used marker.
///
/// A host stores one row per `(wallet_id, account_index, key_class,
/// key_type, address_index)` and hands every row back as it stored it.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pqkhAddressEntryFFI {
    /// The platform payment account, the `account'` level of the path.
    pub account_index: u32,
    /// The key class, the `key_class'` level of the path.
    pub key_class: u32,
    /// The index of the address in its branch, the `index'` level.
    pub address_index: u32,
    /// The key type of the address (`dpp::identity::KeyType` as `u8`), the
    /// `key_type'` level of the path.
    pub key_type: u8,
    /// Whether the address is known to have held credits at some time. A
    /// store only ever sets this: an entry that says `false` leaves a
    /// stored `true` as it is.
    pub used: bool,
    /// Whether `balance`, `nonce` and `as_of_height` carry a proven state.
    /// `false` on a persisted entry records the address alone and leaves
    /// what is stored of its funds as it is; the three fields are then zero.
    /// `false` on a loaded row says no proof has spoken for the address.
    pub has_funds: bool,
    /// Address nonce of the proven state. `as_of_height` speaks for the
    /// balance, not for the nonce: a sync pass that moves the balance on may
    /// keep the nonce it started with, so a spend asks Platform for the
    /// nonce instead of using this one.
    pub nonce: u32,
    /// Credits of the proven state.
    pub balance: u64,
    /// Platform block height the proven state is current as of.
    pub as_of_height: u64,
    /// The 32-byte hash of the address.
    pub hash: [u8; 32],
}

impl P2pqkhAddressEntryFFI {
    fn new(
        slot: P2pqkhAddressSlot,
        hash: P2pqkhAddressHash,
        funds: Option<AddressFunds>,
        used: bool,
    ) -> Self {
        let proven = funds.unwrap_or(AddressFunds {
            nonce: 0,
            balance: 0,
            as_of_height: 0,
        });
        Self {
            account_index: slot.branch.account_index,
            key_class: slot.branch.key_class,
            address_index: slot.address_index,
            key_type: slot.branch.key_type as u8,
            used,
            has_funds: funds.is_some(),
            nonce: proven.nonce,
            balance: proven.balance,
            as_of_height: proven.as_of_height,
            hash,
        }
    }
}

impl From<&P2pqkhAddressEntry> for P2pqkhAddressEntryFFI {
    fn from(entry: &P2pqkhAddressEntry) -> Self {
        Self::new(entry.slot, entry.hash, entry.funds, entry.used)
    }
}

impl From<&P2pqkhAddressRecord> for P2pqkhAddressEntryFFI {
    fn from(record: &P2pqkhAddressRecord) -> Self {
        Self::new(record.slot, record.hash, record.funds, record.used)
    }
}

/// A stored row as the wallet's address book takes it: the slot, the hash,
/// the proven state when the row carries one, and the used marker.
pub(crate) type P2pqkhAddressRow = (
    P2pqkhAddressSlot,
    P2pqkhAddressHash,
    Option<AddressFunds>,
    bool,
);

impl P2pqkhAddressEntryFFI {
    /// Read a row a host handed back.
    ///
    /// Fails when `key_type` is not a key type: the row cannot say where
    /// its key is derived, and an address the wallet cannot sign for must
    /// not be counted in what it holds.
    pub(crate) fn to_row(self) -> Result<P2pqkhAddressRow, &'static str> {
        let key_type = KeyType::try_from(self.key_type)
            .map_err(|_| "a stored P2PQKH address row names a key type that does not exist")?;
        let slot = P2pqkhAddressSlot {
            branch: P2pqkhAddressBranch {
                account_index: self.account_index,
                key_class: self.key_class,
                key_type,
            },
            address_index: self.address_index,
        };
        let funds = self.has_funds.then_some(AddressFunds {
            nonce: self.nonce,
            balance: self.balance,
            as_of_height: self.as_of_height,
        });
        Ok((slot, self.hash, funds, self.used))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(funds: Option<AddressFunds>, used: bool) -> P2pqkhAddressEntry {
        P2pqkhAddressEntry {
            wallet_id: [9u8; 32],
            slot: P2pqkhAddressBranch::new(3, KeyType::ML_DSA_65).slot(7),
            hash: [0xAB; 32],
            funds,
            used,
        }
    }

    #[test]
    fn should_carry_a_proven_state_both_ways() {
        let funds = AddressFunds {
            nonce: 4,
            balance: 1_000,
            as_of_height: 55,
        };
        let source = entry(Some(funds), true);
        let ffi = P2pqkhAddressEntryFFI::from(&source);
        assert!(ffi.has_funds);
        assert_eq!(ffi.key_type, KeyType::ML_DSA_65 as u8);

        let (slot, hash, read_funds, used) = ffi.to_row().expect("the row reads");
        assert_eq!(slot, source.slot);
        assert_eq!(hash, source.hash);
        assert_eq!(read_funds, Some(funds));
        assert!(used);
    }

    #[test]
    fn should_keep_an_address_without_a_proven_state_apart_from_an_empty_one() {
        let ffi = P2pqkhAddressEntryFFI::from(&entry(None, false));
        assert!(!ffi.has_funds);
        assert_eq!((ffi.balance, ffi.nonce, ffi.as_of_height), (0, 0, 0));

        let (_, _, funds, used) = ffi.to_row().expect("the row reads");
        assert_eq!(funds, None);
        assert!(!used);
    }

    #[test]
    fn should_refuse_a_row_whose_key_type_does_not_exist() {
        let mut ffi = P2pqkhAddressEntryFFI::from(&entry(None, false));
        ffi.key_type = u8::MAX;
        assert!(ffi.to_row().is_err());
    }
}
