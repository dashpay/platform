use crate::wallet::identity::ManagedIdentity;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use dashcore::{Transaction, TxIn, TxOut};
use dpp::identity::{v0::IdentityV0, Identity, IdentityPublicKey};
use dpp::prelude::Identifier;
use key_wallet_manager::WalletManager;
use std::collections::BTreeMap;

pub(crate) trait FixtureWallets {
    fn info(&self, id: &WalletId) -> &PlatformWalletInfo;
    fn info_mut(&mut self, id: &WalletId) -> &mut PlatformWalletInfo;
}

impl FixtureWallets for WalletManager<PlatformWalletInfo> {
    #[track_caller]
    fn info(&self, id: &WalletId) -> &PlatformWalletInfo {
        self.get_wallet_info(id)
            .unwrap_or_else(|| panic!("missing fixture wallet {id:?}"))
    }

    #[track_caller]
    fn info_mut(&mut self, id: &WalletId) -> &mut PlatformWalletInfo {
        self.get_wallet_info_mut(id)
            .unwrap_or_else(|| panic!("missing fixture wallet {id:?}"))
    }
}

impl PlatformWalletInfo {
    #[track_caller]
    pub(crate) fn managed(&self, id: &Identifier) -> &ManagedIdentity {
        self.identity_manager
            .managed_identity(id)
            .unwrap_or_else(|| panic!("missing fixture identity {id}"))
    }

    #[track_caller]
    pub(crate) fn managed_mut(&mut self, id: &Identifier) -> &mut ManagedIdentity {
        self.identity_manager
            .managed_identity_mut(id)
            .unwrap_or_else(|| panic!("missing fixture identity {id}"))
    }
}

pub(crate) fn identifier(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

pub(crate) fn identity(id: Identifier, public_keys: BTreeMap<u32, IdentityPublicKey>) -> Identity {
    Identity::V0(IdentityV0 {
        id,
        public_keys,
        balance: 0,
        revision: 0,
    })
}

pub(crate) fn transaction(version: u16, input: Vec<TxIn>, output: Vec<TxOut>) -> Transaction {
    Transaction {
        version,
        lock_time: 0,
        input,
        output,
        special_transaction_payload: None,
    }
}

#[cfg(feature = "shielded")]
mod shielded {
    use crate::wallet::shielded::activity::{
        ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
    };
    use crate::wallet::shielded::store::{PendingRedrive, ShieldedNote};
    use crate::wallet::shielded::{FileBackedShieldedStore, OrchardKeySet};
    use dashcore::Network;
    use std::path::Path;

    pub(crate) fn open_store(path: impl AsRef<Path>) -> FileBackedShieldedStore {
        FileBackedShieldedStore::open_path(path, 100).unwrap()
    }

    pub(crate) fn orchard_keys(seed: &[u8], account: u32) -> OrchardKeySet {
        OrchardKeySet::from_seed(seed, Network::Testnet, account).unwrap()
    }

    pub(crate) fn redrive(
        activity_id: [u8; 32],
        anchor: [u8; 32],
        nullifiers: Vec<[u8; 32]>,
        st_bytes: Vec<u8>,
    ) -> PendingRedrive {
        PendingRedrive {
            activity_id,
            anchor,
            nullifiers,
            st_bytes,
            attempts: 0,
            identity_nonce_finalized: false,
            identity_user_abandoned: false,
            spend_context: None,
            anchor_height: None,
        }
    }

    pub(crate) fn note(
        cmx: [u8; 32],
        nullifier: [u8; 32],
        value: u64,
        note_data: Vec<u8>,
    ) -> ShieldedNote {
        ShieldedNote {
            position: 0,
            cmx,
            nullifier,
            block_height: 1,
            is_spent: false,
            value,
            note_data,
        }
    }

    pub(crate) fn outgoing(
        id: [u8; 32],
        kind: ShieldedActivityKind,
        amount: u64,
    ) -> ShieldedActivityEntry {
        ShieldedActivityEntry {
            id,
            kind,
            direction: ShieldedDirection::Out,
            amount,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Pending,
            created_at_ms: 1,
            min_note_position: None,
            note_cmxs: vec![],
            spent_nullifiers: vec![],
        }
    }
}

#[cfg(feature = "shielded")]
pub(crate) use shielded::*;
