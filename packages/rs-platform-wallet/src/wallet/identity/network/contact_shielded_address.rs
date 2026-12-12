//! The shielded payment address a contact request carries.

use super::contact_requests::ContactCryptoProvider;
use super::identity_handle::IdentityWallet;
#[cfg(feature = "shielded")]
use super::identity_handle::{identity_auth_derivation_path_for_type, MASTER_KEY_INDEX};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
#[cfg(feature = "shielded")]
use crate::wallet::identity::ManagedIdentity;
#[cfg(feature = "shielded")]
use crate::wallet::platform_wallet::PlatformWalletInfo;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::shielded_identity_account_index;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::tips::carries_master_key;
#[cfg(feature = "shielded")]
use dash_sdk::platform::dashpay::dashpay_contact_requests_carry_shielded_address;
#[cfg(feature = "shielded")]
use dash_sdk::platform::Fetch;
#[cfg(feature = "shielded")]
use dpp::data_contracts::SystemDataContract;
#[cfg(feature = "shielded")]
use dpp::prelude::DataContract;
use dpp::prelude::Identifier;
#[cfg(feature = "shielded")]
use dpp::util::hash::ripemd160_sha256;
#[cfg(feature = "shielded")]
use key_wallet::bip32::KeyDerivationType;
#[cfg(feature = "shielded")]
use key_wallet_manager::WalletManager;

#[cfg(feature = "shielded")]
fn without_address(owner_id: &Identifier, reason: &str) {
    tracing::debug!(
        identity = %owner_id,
        reason,
        "contact request sent without a shielded address"
    );
}

/// The slot (identity index) an identity is recorded at and the shielded account that
/// slot selects (`shielded_identity_account_index`), named so the two are not swapped.
#[cfg(feature = "shielded")]
#[derive(Clone, Copy, PartialEq, Eq)]
struct IdentityShieldedAccount {
    slot: u32,
    account: u32,
}

/// The shielded address a contact request carries, with the viewing key it was derived
/// from, which the send checks is still the account's bound key right before the
/// request leaves the wallet ([`IdentityWallet::check_contact_shielded_address`]).
pub(crate) struct ContactShieldedAddress {
    pub(crate) address: [u8; 43],
    #[cfg(feature = "shielded")]
    derived_from: Option<ContactAddressKey>,
}

/// The shielded account a contact request's address was derived from and that
/// account's full viewing key, in its 96-byte encoding. The address is a function of
/// that key alone, so comparing the encoding tells exactly whether the key bound now
/// derives the same address; the encoding is a copy of bytes the key already holds,
/// so taking it costs no derivation.
#[cfg(feature = "shielded")]
struct ContactAddressKey {
    account: u32,
    full_viewing_key: [u8; 96],
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// The shielded payment address `owner_id` gives `to_user_id` in the contact request
    /// it sends under `account_reference`, or `None` when the request goes without one.
    pub(crate) async fn contact_shielded_address<C>(
        &self,
        owner_id: &Identifier,
        to_user_id: &Identifier,
        account_reference: u32,
        crypto: &C,
    ) -> Result<Option<ContactShieldedAddress>, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        #[cfg(test)]
        if let Some(address) = test_hooks::given() {
            return Ok(Some(ContactShieldedAddress {
                address,
                #[cfg(feature = "shielded")]
                derived_from: None,
            }));
        }
        #[cfg(not(feature = "shielded"))]
        {
            let _ = (owner_id, to_user_id, account_reference, crypto);
            Ok(None)
        }
        #[cfg(feature = "shielded")]
        {
            let held = {
                let wm = self.core.wallet_manager.read().await;
                let Some((held, _)) = self.held_identity_account(&wm, owner_id) else {
                    return Ok(None);
                };
                held
            };
            if self
                .operations
                .contact_shielded_addresses
                .account_keys(held.account)
                .await
                .is_none()
            {
                without_address(owner_id, "the identity's shielded account is not bound");
                return Ok(None);
            }
            let Some(master_key_hash) =
                self.seed_master_key_hash(owner_id, held.slot, crypto).await
            else {
                return Ok(None);
            };
            {
                let wm = self.core.wallet_manager.read().await;
                if self
                    .proved_identity(&wm, owner_id, held, &master_key_hash)
                    .is_none()
                {
                    return Ok(None);
                }
            }
            if !self.contact_requests_carry_shielded_address().await? {
                without_address(
                    owner_id,
                    "the network's contact requests do not carry a shielded address yet",
                );
                return Ok(None);
            }

            // The waits above released both locks, and meanwhile the identity can have
            // been removed and added back, at another slot or with other keys, and the
            // wallet can have been bound again with other keys for the account. The
            // keys are read again here and held until the address is derived: no bind
            // replaces them in between, as a bind takes the key map for writing. The
            // identity is proved again under the wallet-manager lock, with no wait
            // between it and the derivation. Holding the key guard while that lock is
            // taken cannot deadlock: no path takes the key map while it holds the
            // wallet manager. What this does not cover is a change after the address
            // is derived. The paragraph on the pair claim above says what keeps the
            // identity in place from here. The keys are not held past this call:
            // holding the key guard through the send would hold it across the
            // private send's payment, which reads the key map again
            // (`derive_spend_keyset`), and with a bind waiting to write in between
            // that second read would never be granted. Instead the key the address
            // is derived from goes back with it, and the send checks it is still the
            // account's bound key right before the request leaves
            // (`Self::check_contact_shielded_address`).
            let Some(keys) = self
                .operations
                .contact_shielded_addresses
                .account_keys(held.account)
                .await
            else {
                without_address(
                    owner_id,
                    "the identity's shielded account is no longer bound",
                );
                return Ok(None);
            };
            let others = {
                let wm = self.core.wallet_manager.read().await;
                let Some(managed) = self.proved_identity(&wm, owner_id, held, &master_key_hash)
                else {
                    return Ok(None);
                };
                managed.other_sent_account_references(to_user_id)
            };

            let owner = owner_id.as_bytes();
            let reference = u64::from(account_reference);
            let index = keys.contact_index(owner, to_user_id.as_bytes(), reference);
            let taken = others.iter().any(|(other, other_reference)| {
                keys.contact_index(owner, other.as_bytes(), u64::from(*other_reference)) == index
            });
            if taken {
                return Err(PlatformWalletError::InvalidIdentityData(
                    "The shielded address of this contact request is one already given to \
                     another contact; send the request under another account reference"
                        .to_string(),
                ));
            }
            Ok(Some(ContactShieldedAddress {
                address: keys
                    .contact_address(owner, to_user_id.as_bytes(), reference)
                    .to_raw_address_bytes(),
                derived_from: Some(ContactAddressKey {
                    account: held.account,
                    full_viewing_key: keys.to_fvk_bytes(),
                }),
            }))
        }
    }

    pub(crate) async fn check_contact_shielded_address(
        &self,
        address: &ContactShieldedAddress,
    ) -> Result<(), PlatformWalletError> {
        #[cfg(not(feature = "shielded"))]
        {
            let _ = address;
            Ok(())
        }
        #[cfg(feature = "shielded")]
        {
            let Some(derived_from) = &address.derived_from else {
                return Ok(());
            };
            let still_bound = self
                .operations
                .contact_shielded_addresses
                .account_keys(derived_from.account)
                .await
                .is_some_and(|keys| keys.to_fvk_bytes() == derived_from.full_viewing_key);
            if still_bound {
                Ok(())
            } else {
                Err(PlatformWalletError::InvalidIdentityData(
                    "The shielded account the contact request's address was derived from is \
                     no longer bound to that key; nothing was sent, send the contact request \
                     again"
                        .to_string(),
                ))
            }
        }
    }

    #[cfg(feature = "shielded")]
    fn held_identity_account<'a>(
        &self,
        wm: &'a WalletManager<PlatformWalletInfo>,
        owner_id: &Identifier,
    ) -> Option<(IdentityShieldedAccount, &'a ManagedIdentity)> {
        let Some(managed) = wm
            .get_wallet_info(&self.core.wallet_id)
            .and_then(|info| info.identity_manager.managed_identity(owner_id))
            .filter(|identity| identity.wallet_id == Some(self.core.wallet_id))
        else {
            without_address(owner_id, "the wallet does not hold the identity");
            return None;
        };
        let Some(held) = managed.identity_index.and_then(|slot| {
            shielded_identity_account_index(slot)
                .ok()
                .map(|account| IdentityShieldedAccount { slot, account })
        }) else {
            without_address(owner_id, "the identity has no shielded account");
            return None;
        };
        Some((held, managed))
    }

    #[cfg(feature = "shielded")]
    fn proved_identity<'a>(
        &self,
        wm: &'a WalletManager<PlatformWalletInfo>,
        owner_id: &Identifier,
        proved: IdentityShieldedAccount,
        master_key_hash: &[u8; 20],
    ) -> Option<&'a ManagedIdentity> {
        let (held, managed) = self.held_identity_account(wm, owner_id)?;
        if held != proved {
            without_address(
                owner_id,
                "the identity moved to another slot while the address was derived",
            );
            return None;
        }
        if !carries_master_key(&managed.identity, master_key_hash) {
            without_address(
                owner_id,
                "the identity does not carry the master key the wallet's seed derives \
                 at its slot",
            );
            return None;
        }
        Some(managed)
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn seed_master_key_hash<C>(
        &self,
        owner_id: &Identifier,
        slot: u32,
        crypto: &C,
    ) -> Option<[u8; 20]>
    where
        C: ContactCryptoProvider + Sync,
    {
        let derived = match identity_auth_derivation_path_for_type(
            self.core.sdk.network,
            KeyDerivationType::ECDSA,
            slot,
            MASTER_KEY_INDEX,
        ) {
            Ok(path) => crypto.receiving_xpub(&path).await,
            Err(error) => Err(error),
        };
        match derived {
            Ok(xpub) => Some(ripemd160_sha256(&xpub.public_key.to_compressed())),
            Err(error) => {
                without_address(
                    owner_id,
                    &format!(
                        "the crypto provider did not derive the identity's master key: {error}"
                    ),
                );
                None
            }
        }
    }

    #[cfg(feature = "shielded")]
    async fn contact_requests_carry_shielded_address(&self) -> Result<bool, PlatformWalletError> {
        let contract = DataContract::fetch(&self.core.sdk, SystemDataContract::Dashpay.id())
            .await?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "DashPay contract is not available".to_string(),
                )
            })?;
        Ok(dashpay_contact_requests_carry_shielded_address(&contract))
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::cell::Cell;

    thread_local! {
        static GIVEN: Cell<Option<[u8; 43]>> = const { Cell::new(None) };
    }

    /// While it lives, every contact request sent from this thread carries the address.
    /// Dropped, it puts back what the thread's requests carried before it.
    #[must_use = "the address is given only while the guard lives"]
    pub(crate) struct GivenAddress(Option<[u8; 43]>);

    pub(crate) fn give_every_contact(address: [u8; 43]) -> GivenAddress {
        GivenAddress(GIVEN.replace(Some(address)))
    }

    impl Drop for GivenAddress {
        fn drop(&mut self) {
            GIVEN.set(self.0);
        }
    }

    pub(super) fn given() -> Option<[u8; 43]> {
        GIVEN.get()
    }
}
