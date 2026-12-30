//! The shielded payment address a contact request carries.

use super::contact_requests::ContactCryptoProvider;
use super::identity_handle::IdentityWallet;
#[cfg(feature = "shielded")]
use super::private_contact_requests::removed_before_send;
use crate::broadcaster::TransactionBroadcaster;
#[cfg(feature = "shielded")]
use crate::error::PlatformWalletError;
#[cfg(feature = "shielded")]
use crate::wallet::identity::ManagedIdentity;
#[cfg(feature = "shielded")]
use crate::wallet::platform_wallet::PlatformWalletInfo;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::shielded_identity_account_index;
use crate::WalletResult;
#[cfg(feature = "shielded")]
use dash_sdk::platform::dashpay::dashpay_contact_requests_carry_shielded_address;
#[cfg(feature = "shielded")]
use dash_sdk::platform::identity_keys::{carries_master_key, master_key_types_of, MasterKeyHash};
#[cfg(feature = "shielded")]
use dash_sdk::platform::Fetch;
#[cfg(feature = "shielded")]
use dpp::data_contracts::SystemDataContract;
#[cfg(feature = "shielded")]
use dpp::identity::KeyType;
#[cfg(feature = "shielded")]
use dpp::prelude::DataContract;
use dpp::prelude::Identifier;

/// Why a contact request of DashPay's older types went out without the shielded address its sender
/// gives the contact, so that the contact cannot pay them privately at one of their own.
///
/// It says nothing of who the two are, of a key or of an account. A request through a key exchange
/// is never sent without the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingShieldedAddress {
    /// The network's contact requests do not carry one yet, whoever sends them.
    NetworkDoesNotCarryIt,
    /// This build of the wallet has no shielded support.
    BuiltWithoutShielded,
    /// The wallet's shielded side was not set up when the request was sent
    /// (`PlatformWallet::bind_shielded`). Another request sent once it is can carry the address. The
    /// network was not asked whether its requests do.
    ShieldedNotSetUp,
    /// The wallet could not prove that the identity is its own: its seed derives none of the
    /// identity's MASTER keys at the index the wallet holds it at. Finding the identity again helps
    /// where that index is wrong, and then another request carries the address.
    IdentityNotProved,
    /// The identity moved to another index in the wallet while the address was derived. Another
    /// request carries it.
    IdentityChanged,
    /// The identity's index is past the ones that have a shielded account.
    NoShieldedAccount,
    /// The user did not want the contact to get one ([`ShieldedAddressChoice::LeaveOut`]).
    NotWanted,
}

impl MissingShieldedAddress {
    /// Whether there is nothing to tell the user: the reason is the network or the build, and so the
    /// same for every request this wallet sends, or the user's own choice. The other reasons concern
    /// them, as their request could have carried the address.
    pub const fn is_expected(self) -> bool {
        match self {
            Self::NetworkDoesNotCarryIt | Self::BuiltWithoutShielded | Self::NotWanted => true,
            Self::ShieldedNotSetUp
            | Self::IdentityNotProved
            | Self::IdentityChanged
            | Self::NoShieldedAccount => false,
        }
    }
}

/// `reason`, logged with the `detail` that only a developer needs. The identity is left out: a
/// private request is paid for at about this time, and nothing may tie the two.
#[cfg(feature = "shielded")]
fn left_out(reason: MissingShieldedAddress, detail: &str) -> MissingShieldedAddress {
    tracing::debug!(?reason, detail, "no shielded address for a contact request");
    reason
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

/// The shielded account a contact request's address was derived from and that account's full
/// viewing key, in its 96-byte encoding. The address is a function of that key alone, so comparing
/// the encoding tells exactly whether the key bound now derives the same address; the encoding is a
/// copy of bytes the key already holds, so taking it costs no derivation.
#[cfg(feature = "shielded")]
struct ContactAddressKey {
    account: u32,
    full_viewing_key: [u8; 96],
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// The shielded address `owner_id` gives `to_user_id` in a request of the older types, from the
    /// shielded account of its slot. An account that is not bound, as of an identity registered or
    /// found after the wallet was bound, is bound here first
    /// (`PlatformWallet::bind_identity_account`), so a caller must hold none of the locks a
    /// bind takes.
    ///
    /// The inner `Err` is why the request cannot carry one, and the request goes without it. An
    /// address that could be given and could not be had is an error instead: the seed `crypto`
    /// answers from could not be read, or the account could not be bound. So is a wallet whose
    /// private payments are held as unrestored by the time the address is derived.
    pub(crate) async fn contact_shielded_address<C>(
        &self,
        owner_id: &Identifier,
        to_user_id: &Identifier,
        account_reference: u32,
        crypto: &C,
    ) -> WalletResult<Result<ContactShieldedAddress, MissingShieldedAddress>>
    where
        C: ContactCryptoProvider + Sync,
    {
        #[cfg(test)]
        if let Some(address) = test_hooks::given() {
            return Ok(Ok(ContactShieldedAddress {
                address,
                #[cfg(feature = "shielded")]
                derived_from: None,
            }));
        }
        #[cfg(not(feature = "shielded"))]
        {
            let _ = (owner_id, to_user_id, account_reference, crypto);
            Ok(Err(MissingShieldedAddress::BuiltWithoutShielded))
        }
        #[cfg(feature = "shielded")]
        {
            let bound = &self.operations.contact_shielded_addresses;
            if !bound.has_shielded_side() {
                return Ok(Err(left_out(
                    MissingShieldedAddress::ShieldedNotSetUp,
                    "the wallet has no shielded side",
                )));
            }
            let (held, key_types) = {
                let state = self.core.ledger().read().await;
                let (held, managed) =
                    match self.held_identity_account(state.as_deref().ok(), owner_id) {
                        Ok(held) => held,
                        Err(reason) => return Ok(Err(reason)),
                    };
                match master_key_types_of(&managed.identity) {
                    Ok(key_types) => (held, key_types),
                    Err(error) => {
                        return Ok(Err(left_out(
                            MissingShieldedAddress::IdentityNotProved,
                            &format!("the identity's master key types are unknown: {error}"),
                        )))
                    }
                }
            };
            // Before the provider is asked for a key: where a request cannot carry an address, a key
            // the provider cannot give must not hold it back.
            if !self.contact_requests_carry_shielded_address().await? {
                return Ok(Err(left_out(
                    MissingShieldedAddress::NetworkDoesNotCarryIt,
                    "the network's contact requests do not carry a shielded address yet",
                )));
            }
            let (master_keys, unanswered) = self
                .seed_master_key_hashes(held.slot, &key_types, crypto)
                .await;
            let proof = if master_keys.is_empty() {
                Err(MissingShieldedAddress::IdentityNotProved)
            } else {
                let state = self.core.ledger().read().await;
                self.proved_identity(state.as_deref().ok(), owner_id, held, &master_keys)
                    .map(|_| ())
            };
            if let Err(reason) = proof {
                // The key that was not answered for may be the one that proves the slot
                return unanswered.map_or(Ok(Err(reason)), Err);
            }
            let wallet = bound.wallet().ok_or_else(|| {
                PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
            })?;
            if !wallet.is_shielded_account_watched(held.account).await {
                let bind = Box::pin(wallet.bind_identity_account(held.account, crypto)).await;
                // Another bind can have done it while this one failed
                if let Err(error) = bind {
                    if !wallet.is_shielded_account_watched(held.account).await {
                        return Err(removed_before_send(error));
                    }
                }
            }
            // A bind restores the wallet's private payments, and holds every request back when that
            // fails: a public one could publish a pair whose private request is unresolved. The send
            // looked for the hold before this one could raise it.
            if Box::pin(self.dashpay().private_payments_still_unrestored(owner_id)).await? {
                return Err(PlatformWalletError::PrivateContactPaymentsNotRestored);
            }

            // The waits released both locks. Check the identity and slot again, then return the
            // derivation key for a final binding check before dispatch. Do not hold a read lock
            // across another read: a queued writer can deadlock it.
            {
                let state = self.core.ledger().read().await;
                if let Err(reason) =
                    self.proved_identity(state.as_deref().ok(), owner_id, held, &master_keys)
                {
                    return Ok(Err(reason));
                }
            }
            self.contact_shielded_address_of_account(
                owner_id,
                to_user_id,
                u64::from(account_reference),
                held.account,
            )
            .await?
            .map(Ok)
            .ok_or(PlatformWalletError::ShieldedNotBound)
        }
    }

    /// The shielded address `owner_id` gives `to_user_id` in its request, derived at
    /// `address_reference` (`ContactRequest::shielded_address_reference`) from the bound keys of
    /// `account`, which the caller has proved to be `owner_id`'s. `None` when that account is not
    /// bound. An address already given to another contact is refused.
    #[cfg(feature = "shielded")]
    pub(crate) async fn contact_shielded_address_of_account(
        &self,
        owner_id: &Identifier,
        to_user_id: &Identifier,
        address_reference: u64,
        account: u32,
    ) -> WalletResult<Option<ContactShieldedAddress>> {
        let others = {
            let info = self.core.ledger().read().await?;
            info.identity_manager
                .managed_identity(owner_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*owner_id))?
                .other_sent_account_references(to_user_id)
        };
        let Some(keys) = self
            .operations
            .contact_shielded_addresses
            .account_keys(account)
            .await
        else {
            return Ok(None);
        };
        let owner = owner_id.as_bytes();
        let index = keys.contact_index(owner, to_user_id.as_bytes(), address_reference);
        let taken = others.iter().any(|(other, other_reference)| {
            keys.contact_index(owner, other.as_bytes(), *other_reference) == index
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
                .contact_address(owner, to_user_id.as_bytes(), address_reference)
                .to_raw_address_bytes(),
            derived_from: Some(ContactAddressKey {
                account,
                full_viewing_key: keys.to_fvk_bytes(),
            }),
        }))
    }

    /// Refuses a request about to leave whose address may not be given any more: the account is bound
    /// to another key, or it is not watched (`PlatformWallet::is_shielded_account_watched`), as after
    /// a bind that failed meanwhile. A bind that is still queued is not waited for: it can wait long
    /// for a payment, and the account is watched until it begins.
    pub(crate) async fn check_contact_shielded_address(
        &self,
        address: &ContactShieldedAddress,
    ) -> WalletResult<()> {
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
            let bound = &self.operations.contact_shielded_addresses;
            let same_key = bound
                .account_keys(derived_from.account)
                .await
                .is_some_and(|keys| keys.to_fvk_bytes() == derived_from.full_viewing_key);
            let watched = match bound.wallet() {
                Some(wallet) => {
                    wallet
                        .is_shielded_account_watched(derived_from.account)
                        .await
                }
                None => false,
            };
            if same_key && watched {
                Ok(())
            } else {
                Err(PlatformWalletError::InvalidIdentityData(
                    "The shielded account the contact request's address was derived from is \
                     no longer bound to that key, or the wallet no longer watches it; nothing \
                     was sent, send the contact request again"
                        .to_string(),
                ))
            }
        }
    }

    #[cfg(feature = "shielded")]
    fn held_identity_account<'a>(
        &self,
        info: Option<&'a PlatformWalletInfo>,
        owner_id: &Identifier,
    ) -> Result<(IdentityShieldedAccount, &'a ManagedIdentity), MissingShieldedAddress> {
        let managed = info
            .and_then(|info| info.identity_manager.managed_identity(owner_id))
            .filter(|identity| identity.wallet_id == Some(self.core.wallet_id))
            .ok_or_else(|| {
                left_out(
                    MissingShieldedAddress::IdentityNotProved,
                    "the wallet does not hold the identity",
                )
            })?;
        let slot = managed.identity_index.ok_or_else(|| {
            left_out(
                MissingShieldedAddress::IdentityNotProved,
                "the wallet holds the identity at no index",
            )
        })?;
        let account = shielded_identity_account_index(slot).map_err(|_| {
            left_out(
                MissingShieldedAddress::NoShieldedAccount,
                "the identity has no shielded account",
            )
        })?;
        Ok((IdentityShieldedAccount { slot, account }, managed))
    }

    #[cfg(feature = "shielded")]
    fn proved_identity<'a>(
        &self,
        info: Option<&'a PlatformWalletInfo>,
        owner_id: &Identifier,
        proved: IdentityShieldedAccount,
        master_keys: &[MasterKeyHash],
    ) -> Result<&'a ManagedIdentity, MissingShieldedAddress> {
        let (held, managed) = self.held_identity_account(info, owner_id)?;
        if held != proved {
            return Err(left_out(
                MissingShieldedAddress::IdentityChanged,
                "the identity moved to another slot while the address was derived",
            ));
        }
        if !master_keys
            .iter()
            .any(|master_key| carries_master_key(&managed.identity, master_key))
        {
            return Err(left_out(
                MissingShieldedAddress::IdentityNotProved,
                "the identity does not carry the master key the wallet's seed derives \
                 at its slot",
            ));
        }
        Ok(managed)
    }

    /// The MASTER keys of `key_types`, the types the identity carries at MASTER, that the
    /// wallet's seed derives at `slot`, through the crypto provider
    /// ([`ContactCryptoProvider::master_key_hash`]): secp256k1 for an identity registered before
    /// protocol version 16, a post-quantum type after. A type it derives no key of
    /// ([`PlatformWalletError::KeyDerivation`]) is left out; empty, with the reason logged, when it
    /// derives none. Any other error says that the provider could not answer for a type, which leaves
    /// open whether that key proves the slot: the first one is given beside the keys. Called with no
    /// lock held: the provider can wait on the host's key store.
    #[cfg(feature = "shielded")]
    pub(crate) async fn seed_master_key_hashes<C>(
        &self,
        slot: u32,
        key_types: &[KeyType],
        crypto: &C,
    ) -> (Vec<MasterKeyHash>, Option<PlatformWalletError>)
    where
        C: ContactCryptoProvider + Sync,
    {
        let mut derived = Vec::with_capacity(key_types.len());
        let (mut failure, mut unanswered) = (None, None);
        for &key_type in key_types {
            match crypto
                .master_key_hash(self.core.sdk.network, key_type, slot)
                .await
            {
                Ok(hash) => derived.push(MasterKeyHash { key_type, hash }),
                Err(error @ PlatformWalletError::KeyDerivation(_)) => failure = Some(error),
                Err(error) => unanswered = unanswered.or(Some(error)),
            }
        }
        if derived.is_empty() && unanswered.is_none() {
            let detail = match failure {
                Some(error) => {
                    format!("the crypto provider did not derive the identity's master key: {error}")
                }
                None => "the identity carries no master key a wallet's seed derives".to_string(),
            };
            left_out(MissingShieldedAddress::IdentityNotProved, &detail);
        }
        (derived, unanswered)
    }

    #[cfg(feature = "shielded")]
    async fn contact_requests_carry_shielded_address(&self) -> WalletResult<bool> {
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
