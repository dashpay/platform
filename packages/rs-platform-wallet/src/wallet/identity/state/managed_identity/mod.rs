//! Managed identity combining a Platform [`Identity`] with wallet-specific metadata.

mod contact_requests;
mod contacts;
mod dashpay;
mod identity_ops;
mod sync;

use std::collections::{BTreeMap, BTreeSet};

use dpp::identity::Identity;
use dpp::prelude::Identifier;

pub(crate) use contact_requests::{freshness, predates, SentContactRequestOutcome};
pub use dashpay::{DashPayState, PrivateContact};
pub(crate) use identity_ops::with_raised_limits;

pub use crate::wallet::identity::types::block_time::{self, BlockTime};
pub use crate::wallet::identity::types::key_storage::{
    self, DpnsFetch, DpnsNameInfo, IdentityStatus, KeyStorage, PrivateKeyData,
};

use crate::changeset::PendingContactCrypto;
use crate::wallet::identity::{ContactProfileEntry, DashPayProfile, PaymentEntry};

/// Platform identity paired with wallet metadata and DashPay social state.
#[derive(Debug, Clone)]
pub struct ManagedIdentity {
    pub identity: Identity,
    /// BIP-9 HD identity index (`Some` for wallet-owned, `None` for observed/out-of-wallet).
    pub identity_index: Option<u32>,
    pub last_updated_balance_block_time: Option<BlockTime>,
    pending_balance_snapshot: Option<(u64, BlockTime)>,
    pub last_synced_keys_block_time: Option<BlockTime>,
    pub status: IdentityStatus,
    pub dpns_names: Vec<DpnsNameInfo>,
    pub contested_dpns_names: Vec<String>,
    pub wallet_id: Option<[u8; 32]>,
    dashpay: DashPayState,
}

impl ManagedIdentity {
    pub fn dashpay(&self) -> &DashPayState {
        &self.dashpay
    }

    pub fn dashpay_profile_mut(&mut self) -> &mut Option<DashPayProfile> {
        &mut self.dashpay.profile
    }

    pub fn dashpay_payments_mut(&mut self) -> &mut BTreeMap<String, PaymentEntry> {
        &mut self.dashpay.payments
    }

    pub fn dashpay_sent_payment_reconcile_swept_table_mut(
        &mut self,
    ) -> &mut BTreeMap<Identifier, [u8; 32]> {
        &mut self.dashpay.sent_payment_reconcile_swept_table
    }

    pub fn dashpay_contact_profiles_mut(
        &mut self,
    ) -> &mut BTreeMap<Identifier, ContactProfileEntry> {
        &mut self.dashpay.contact_profiles
    }

    pub fn dashpay_rescan_triggered_mut(&mut self) -> &mut BTreeSet<Identifier> {
        &mut self.dashpay.rescan_triggered
    }

    pub fn dashpay_pending_contact_crypto_mut(&mut self) -> &mut Vec<PendingContactCrypto> {
        &mut self.dashpay.pending_contact_crypto
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;

    use super::*;
    use crate::wallet::identity::ContactRequest;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};

    fn noop_persister() -> WalletPersister {
        WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
    }

    fn create_test_identity() -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::from([1u8; 32]),
            public_keys: BTreeMap::new(),
            balance: 1000,
            revision: 1,
        })
    }

    fn contact_request(from: Identifier, to: Identifier, ts: u64) -> ContactRequest {
        ContactRequest::new(from, to, 0, 0, 0, vec![0u8; 96], 100000, ts)
    }

    #[test]
    fn test_creation_and_sync_timestamps() {
        let mut managed = ManagedIdentity::new(create_test_identity(), 0);
        let p = noop_persister();
        assert_eq!(managed.id(), Identifier::from([1u8; 32]));
        assert_eq!((managed.balance(), managed.revision()), (1000, 1));
        assert_eq!(managed.last_updated_balance_block_time, None);
        assert_eq!(managed.last_synced_keys_block_time, None);

        assert!(managed.needs_balance_update(1000, 100));
        let bt = BlockTime::new(100000, 900000, 1000);
        managed.update_balance_block_time(bt, &p);
        assert_eq!(managed.last_updated_balance_block_time, Some(bt));
        assert!(!managed.needs_balance_update(1050, 100));
        assert!(managed.needs_balance_update(1200, 100));

        assert!(managed.needs_keys_sync(1000, 100));
        let kt = BlockTime::new(50000, 450000, 1000);
        managed.update_keys_sync_block_time(kt, &p);
        assert_eq!(managed.last_synced_keys_block_time, Some(kt));
        assert!(!managed.needs_keys_sync(1050, 100));
        assert!(managed.needs_keys_sync(1200, 100));
    }

    #[test]
    fn test_auto_establish_contact_requests() {
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let other_id = Identifier::from([3u8; 32]);
        let p = noop_persister();

        // Incoming then sent -> established
        let mut m = ManagedIdentity::new(create_test_identity(), 0);
        m.add_incoming_contact_request(contact_request(contact_id, our_id, 10), &p)
            .unwrap();
        assert_eq!(
            (
                m.dashpay.incoming_contact_requests.len(),
                m.dashpay.established_contacts.len()
            ),
            (1, 0)
        );
        m.add_sent_contact_request(contact_request(our_id, contact_id, 11), &p)
            .unwrap();
        assert_eq!(
            (
                m.dashpay.incoming_contact_requests.len(),
                m.dashpay.sent_contact_requests.len(),
                m.dashpay.established_contacts.len()
            ),
            (0, 0, 1)
        );
        assert!(m.dashpay.established_contacts.contains_key(&contact_id));

        // Sent then incoming -> established
        let mut m = ManagedIdentity::new(create_test_identity(), 0);
        m.add_sent_contact_request(contact_request(our_id, contact_id, 10), &p)
            .unwrap();
        assert_eq!(
            (
                m.dashpay.sent_contact_requests.len(),
                m.dashpay.established_contacts.len()
            ),
            (1, 0)
        );
        m.add_incoming_contact_request(contact_request(contact_id, our_id, 11), &p)
            .unwrap();
        assert_eq!(
            (
                m.dashpay.incoming_contact_requests.len(),
                m.dashpay.sent_contact_requests.len(),
                m.dashpay.established_contacts.len()
            ),
            (0, 0, 1)
        );
        assert!(m.dashpay.established_contacts.contains_key(&contact_id));

        // Non-reciprocal stays separate
        let mut m = ManagedIdentity::new(create_test_identity(), 0);
        m.add_sent_contact_request(contact_request(our_id, contact_id, 10), &p)
            .unwrap();
        m.add_incoming_contact_request(contact_request(other_id, our_id, 11), &p)
            .unwrap();
        assert_eq!(
            (
                m.dashpay.sent_contact_requests.len(),
                m.dashpay.incoming_contact_requests.len(),
                m.dashpay.established_contacts.len()
            ),
            (1, 1, 0)
        );
    }

    #[test]
    fn test_disable_keys_stamps_disabled_at() {
        let make_key = |id: u32| {
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id,
                key_type: KeyType::ECDSA_SECP256K1,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                read_only: false,
                data: BinaryData::new(vec![0x02; 33]),
                disabled_at: None,
            })
        };
        let mut identity = create_test_identity();
        identity.set_public_keys(BTreeMap::from([(0, make_key(0)), (1, make_key(1))]));
        let mut managed = ManagedIdentity::new(identity, 0);
        managed.disable_keys(&[1, 9], 1_700_000_000, &noop_persister());

        assert_eq!(
            managed
                .identity
                .get_public_key_by_id(0)
                .unwrap()
                .disabled_at(),
            None
        );
        assert_eq!(
            managed
                .identity
                .get_public_key_by_id(1)
                .unwrap()
                .disabled_at(),
            Some(1_700_000_000)
        );
        assert!(managed.identity.get_public_key_by_id(9).is_none());
    }
}
