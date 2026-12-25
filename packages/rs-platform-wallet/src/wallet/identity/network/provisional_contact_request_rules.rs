//! What a DashPay contact request through a key exchange (`privateContactRequestV2`, protocol
//! version 16) does where the rule every wallet has to follow is not decided yet. Each function
//! names the decision it waits on, and is told what an answer to it could need, so a decision
//! changes them and their tests. Two rules that go with them stand elsewhere: which of two
//! requests of one sender wins (`freshness`, D-73), and the reference a shielded address is derived
//! at (`key_exchange_address_reference`), which [`provisional_is_own_request`] tells by (D-69).
//!
//! None of it is a format to build on: no released wallet has sent such a request.

use dash_sdk::platform::dashpay::PrivateContactRequestV2;
use dpp::prelude::Identifier;
#[cfg(feature = "shielded")]
use {
    super::private_contact_request_v2_send::RequestPlace,
    crate::error::PlatformWalletError,
    crate::wallet::identity::types::dashpay::contact_request::key_exchange_address_reference,
    crate::wallet::shielded::{shielded_identity_account_index, AccountViewingKeys},
    crate::WalletResult,
    dash_sdk::platform::dashpay::{
        AddressRoot, PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS,
        PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN,
    },
    dpp::dashcore::key::rand::{rngs::StdRng, RngCore, SeedableRng},
    platform_encryption::{
        account_reference_version, ACCOUNT_REFERENCE_VERSION_SHIFT,
        PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN,
    },
};

use super::{ContactCryptoProvider, IdentityWallet, KeyExchangeCryptoProvider};
use crate::broadcaster::TransactionBroadcaster;
use crate::wallet::identity::StoredPrivateContactRequestV2;

/// PROVISIONAL, waits on decision D-68: the 16 `addressRoots` of a request while Dash Core cannot
/// pay them.
///
/// Every root is zero. No output pays one, so the shielded address is the only way to pay the
/// sender. Nothing here tells a reader so: no client pays a root yet, and one that does has to
/// refuse a zero root first.
#[cfg(feature = "shielded")]
pub(super) fn provisional_address_roots() -> [AddressRoot; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS]
{
    [[0; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN]; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS]
}

/// PROVISIONAL, waits on decision D-69: the account reference of the request after `previous`, the
/// reference of the latest request through a key exchange to the same contact.
///
/// The top 4 bits are the request's version, one more than the last. The 28 bits below hold the
/// account number masked, and are zero until the mask is decided. `None` once the 16 versions are
/// used up: what follows then is not decided either.
#[cfg(feature = "shielded")]
pub(super) fn provisional_account_reference(previous: Option<u32>) -> Option<u32> {
    let version = previous.map_or(0, |previous| account_reference_version(previous) + 1);
    (version <= u32::MAX >> ACCOUNT_REFERENCE_VERSION_SHIFT)
        .then_some(version << ACCOUNT_REFERENCE_VERSION_SHIFT)
}

/// What an identity makes its own requests with and knows them by
/// ([`provisional_entry_salt`], [`provisional_is_own_request`]).
pub(crate) struct OwnRequestKeys {
    /// The viewing keys of the identity's shielded account.
    #[cfg(feature = "shielded")]
    account: AccountViewingKeys,
}

impl OwnRequestKeys {
    /// Those of the identity at `identity_index`, `None` while they cannot be had: its shielded
    /// account is not bound, or the build has none. `_crypto`, the wallet's signer, is what a key
    /// derived from the seed would come from.
    pub(crate) async fn of<B, C>(
        wallet: &IdentityWallet<B>,
        identity_index: u32,
        _crypto: &C,
    ) -> Option<Self>
    where
        B: TransactionBroadcaster + ?Sized,
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        #[cfg(feature = "shielded")]
        {
            let account = shielded_identity_account_index(identity_index).ok()?;
            let account = wallet
                .operations
                .contact_shielded_addresses
                .account_keys(account)
                .await?
                .clone();
            Some(Self { account })
        }
        #[cfg(not(feature = "shielded"))]
        {
            let _ = (wallet, identity_index);
            None
        }
    }
}

/// PROVISIONAL, waits on decision D-69: the 16-byte salt of the entry that holds `request`, written
/// at `place`.
///
/// Fresh random bytes. A salt computed from the entry's place and contents, which only the sender
/// could compute, would have all it needs here.
#[cfg(feature = "shielded")]
pub(super) fn provisional_entry_salt(
    _keys: &OwnRequestKeys,
    _place: &RequestPlace,
    _request: &PrivateContactRequestV2,
) -> WalletResult<[u8; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN]> {
    let mut salt = [0u8; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN];
    StdRng::try_from_os_rng()
        .map_err(PlatformWalletError::identity_failure(
            "the OS RNG failed while sealing a private contact request",
        ))?
        .fill_bytes(&mut salt);
    Ok(salt)
}

/// PROVISIONAL, waits on decision D-69: whether `owner_id` wrote `request`, read as `stored` in its
/// own direction to `contact_id`. Both parties hold the exchange's secret, so the contact can
/// write there too.
///
/// It did when the request carries the shielded address the wallet derives for that contact and
/// reference, which nobody else can compute. A contact can repeat one it was given, so of several
/// entries with one reference only the first appended is the owner's. `stored` has the entry's
/// salt, for a rule that tells by that.
pub(super) fn provisional_is_own_request(
    keys: &OwnRequestKeys,
    owner_id: &Identifier,
    contact_id: &Identifier,
    _stored: &StoredPrivateContactRequestV2,
    request: &PrivateContactRequestV2,
) -> bool {
    #[cfg(feature = "shielded")]
    {
        let address = keys.account.contact_address(
            owner_id.as_bytes(),
            contact_id.as_bytes(),
            key_exchange_address_reference(request.account_reference),
        );
        request.shielded_address == Some(address.to_raw_address_bytes())
    }
    #[cfg(not(feature = "shielded"))]
    {
        let _ = (keys, owner_id, contact_id, request);
        false
    }
}

/// The two kinds of contact request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestKind {
    /// DashPay's older types: a `contactRequest` document, or a `privateContactRequest`.
    Older,
    /// A `privateContactRequestV2`.
    ThroughKeyExchange,
}

/// PROVISIONAL, waits on decision D-73: the kind the next request to a contact is of.
/// `older_works` is whether DashPay takes an older type and both identities hold the keys for it,
/// `exchange_works` whether both hold the keys for a key exchange, and `exchange_used` whether a
/// request through one went between them, in either direction.
///
/// An older type wherever one works, as only those give a key Dash Core can pay. Two identities
/// that used a key exchange stay with it.
pub(super) fn provisional_request_kind(
    older_works: bool,
    _exchange_works: bool,
    exchange_used: bool,
) -> RequestKind {
    if older_works && !exchange_used {
        RequestKind::Older
    } else {
        RequestKind::ThroughKeyExchange
    }
}

/// PROVISIONAL, waits on decision D-73: whether a request of an older type to a contact is refused
/// because one through a key exchange was `sent` to them.
///
/// It is: that one ranks above every older request of the same sender (`freshness`), so an older
/// one sent after it would be paid for and ignored.
pub(super) fn provisional_refuses_older_request(sent: bool) -> bool {
    sent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_go_the_older_way_only_where_it_works_and_no_key_exchange_was_used() {
        use RequestKind::{Older, ThroughKeyExchange};
        for (older_works, exchange_used, kind) in [
            (true, false, Older),
            (false, false, ThroughKeyExchange),
            (true, true, ThroughKeyExchange),
        ] {
            for exchange_works in [false, true] {
                assert_eq!(
                    provisional_request_kind(older_works, exchange_works, exchange_used),
                    kind
                );
            }
        }
        assert!(provisional_refuses_older_request(true));
        assert!(!provisional_refuses_older_request(false));
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_version_sixteen_requests_and_no_more() {
        let mut previous = None;
        for version in 0..16 {
            let reference = provisional_account_reference(previous).expect("a version is left");
            assert_eq!(account_reference_version(reference), version);
            previous = Some(reference);
        }
        assert_eq!(provisional_account_reference(previous), None);
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_give_no_core_address() {
        assert!(provisional_address_roots()
            .iter()
            .all(|root| *root == [0; 32]));
    }
}
