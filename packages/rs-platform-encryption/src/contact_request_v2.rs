//! What the sender of a DashPay contact request through a key exchange
//! (`privateContactRequestV2`) computes from its sender recovery secret, the request's masked
//! account reference and the salt of its entry, and what tells its recipient that it came from a
//! contact code they showed: the key of the code and the proof made with it.
//!
//! `H` is SHA-256, `HMAC` HMAC-SHA256 of a key and a message, `||` concatenation, `R` the
//! sender recovery secret of the identity's key exchanges
//! ([`key_exchange_recovery`](crate::key_exchange_recovery)), and an identity id its 32 raw
//! bytes. Labels are ASCII, with no length and no terminator.
//!
//! ```text
//! account reference (u32):
//!   key   = H("Dash/DashPay/v2/account-reference" || R)
//!   mask  = u32be(HMAC(key, recipient id || H(address roots))[28..32]) >> 4
//!   value = version << 28 | (account number XOR mask)
//!
//! salt of the entry (16 bytes):
//!   key   = H("Dash/DashPay/v2/own-entry" || R)
//!   salt  = HMAC(key, exchange id || u8(bucket) || u64le(counter) || H(payload))[..16]
//! ```
//!
//! For a contact code, `P` is the private key at `m/9'/coin_type'/16'/expiry'/0'`
//! ([`AUTO_ACCEPT_KEY_CHILD`]) of the wallet that shows it, `expiry` the Unix time in seconds it is
//! valid until, `sender` who scanned it and sends the request, and `recipient` who showed it:
//!
//! ```text
//! code key          = HMAC(H("Dash/DashPay/v2/auto-accept-key" || P), recipient id)
//! code (38 bytes)   = 0x80 || u32be(expiry) || 0x20 || code key
//! proof (38 bytes)  = 0x80 || u32be(expiry) || 0x20
//!                     || HMAC(code key, "Dash/DashPay/v2/auto-accept" || sender id
//!                             || recipient id || u32le(account reference))
//! ```
//!
//! `address roots` are the request's 16 roots in order, 512 bytes. `bucket` and `counter` are
//! the entry's, as in its tag and key (`private_document_exchange`), and `payload` is what it
//! opens to: the encoded properties, without the version, the length or the padding.
//!
//! **Why a computed salt.** Both parties of an exchange hold its secret, so either can write an
//! entry in the other's direction. Only the sender can compute the salt, so it knows its own
//! entries by it, also in a wallet restored from the seed, which has no other record of them. To
//! everyone else the salt is as good as random. It binds the entry's place and contents: an
//! entry repeated at another counter, in another bucket or under another exchange has another.
//! The same request at the same place gives the same entry again, which every reader ignores as
//! a copy; another request there gets another salt, so no key is used for two plaintexts.
//!
//! Every wallet that restores the same seed has to follow both rules, or it does not find the
//! requests another one sent.
//!
//! **What a proof shows.** Whoever holds the code key can make a proof for any sender, so a proof
//! shows that its maker had the code, not who the sender is: the exchange the request was written
//! under says that. The code key is one-way from `P`, which the code does not give away. It belongs
//! to the one identity that showed the code, whose id goes into it.
//!
//! **Why `P` is a child of its own.** DIP-15's code holds the private key at
//! `m/9'/coin_type'/16'/expiry'` itself. A hardened child cannot be computed from that key alone: it
//! takes the chain code beside it, which no code holds. So the DIP-15 code of a wallet does not give
//! away the key of its other code for the same second.
//!
//! No cryptographer has reviewed any of these formulas.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::account_reference::{
    account_reference_version, ACCOUNT_INDEX_MASK, ACCOUNT_REFERENCE_VERSION_SHIFT,
};
use crate::private_document_exchange::PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN;

const DOMAIN_ACCOUNT_REFERENCE: &[u8] = b"Dash/DashPay/v2/account-reference";
const DOMAIN_OWN_ENTRY: &[u8] = b"Dash/DashPay/v2/own-entry";

const DOMAIN_AUTO_ACCEPT_KEY: &[u8] = b"Dash/DashPay/v2/auto-accept-key";
const DOMAIN_AUTO_ACCEPT: &[u8] = b"Dash/DashPay/v2/auto-accept";

/// The Core address roots of one request.
const ADDRESS_ROOTS: usize = 16;

/// The first byte of a contact code's key and of a proof made with it. Those of DIP-15, a
/// secp256k1 private key and a signature, start with 0.
pub const AUTO_ACCEPT_KEY_TYPE: u8 = 0x80;
/// The hardened child of DIP-15's auto-accept path, `m/9'/coin_type'/16'/expiry'`, whose private key a
/// contact code's key is made from.
pub const AUTO_ACCEPT_KEY_CHILD: u32 = 0;
/// The length of a contact code's key with its type and expiry, and of a proof made with it.
pub const AUTO_ACCEPT_LEN: usize = 38;
const AUTO_ACCEPT_BODY_LEN: usize = 32;
const AUTO_ACCEPT_HEADER_LEN: usize = AUTO_ACCEPT_LEN - AUTO_ACCEPT_BODY_LEN;

fn labelled_key(label: &[u8], secret: &[u8; 32]) -> Zeroizing<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(label);
    hasher.update(secret);
    Zeroizing::new(hasher.finalize().into())
}

fn hmac_of(key: &[u8; 32], parts: &[&[u8]]) -> Hmac<Sha256> {
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes a key of any length");
    for part in parts {
        mac.update(part);
    }
    mac
}

fn hmac_sha256(key: &[u8; 32], parts: &[&[u8]]) -> [u8; 32] {
    hmac_of(key, parts).finalize().into_bytes().into()
}

/// The two keys an identity makes its contact requests through key exchanges with, one for each
/// use (the module's rules). A signer derives them from the sender recovery secret, which neither
/// of them gives away. They open nothing: whoever holds them can read the identity's account
/// numbers and pass an entry off as the identity's own.
pub struct ContactRequestV2Keys {
    account_reference: Zeroizing<[u8; 32]>,
    own_entry: Zeroizing<[u8; 32]>,
}

// Secret, so nothing of them is printed
impl std::fmt::Debug for ContactRequestV2Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ContactRequestV2Keys(..)")
    }
}

impl ContactRequestV2Keys {
    /// The keys of the identity whose sender recovery secret is `recovery_secret`.
    pub fn derive(recovery_secret: &[u8; 32]) -> Self {
        Self {
            account_reference: labelled_key(DOMAIN_ACCOUNT_REFERENCE, recovery_secret),
            own_entry: labelled_key(DOMAIN_OWN_ENTRY, recovery_secret),
        }
    }

    fn account_mask(&self, recipient_id: &[u8; 32], roots: &[[u8; 32]; ADDRESS_ROOTS]) -> u32 {
        let mut roots_hash = Sha256::new();
        for root in roots {
            roots_hash.update(root);
        }
        let digest = hmac_sha256(
            &self.account_reference,
            &[recipient_id, &roots_hash.finalize()],
        );
        u32::from_be_bytes([digest[28], digest[29], digest[30], digest[31]]) >> 4
    }

    /// The account reference of the request to `recipient_id` that carries `address_roots`, of the
    /// identity's account `account_number`: `version` in the top 4 bits, in clear, and the number
    /// masked below it. `None` for a version above 15 or a number of more than 28 bits, which it
    /// has no room for.
    pub fn account_reference(
        &self,
        recipient_id: &[u8; 32],
        address_roots: &[[u8; 32]; ADDRESS_ROOTS],
        account_number: u32,
        version: u32,
    ) -> Option<u32> {
        let fits =
            account_number <= ACCOUNT_INDEX_MASK && version <= account_reference_version(u32::MAX);
        fits.then(|| {
            version << ACCOUNT_REFERENCE_VERSION_SHIFT
                | (account_number ^ self.account_mask(recipient_id, address_roots))
        })
    }

    /// The version and the account number of `account_reference`, from a request to `recipient_id`
    /// that carries `address_roots`: the inverse of [`Self::account_reference`].
    pub fn unmask_account_reference(
        &self,
        account_reference: u32,
        recipient_id: &[u8; 32],
        address_roots: &[[u8; 32]; ADDRESS_ROOTS],
    ) -> (u32, u32) {
        let mask = self.account_mask(recipient_id, address_roots);
        (
            account_reference_version(account_reference),
            (account_reference & ACCOUNT_INDEX_MASK) ^ mask,
        )
    }

    /// The salt of the identity's own entry under the exchange `exchange_id`, in `bucket` at
    /// `counter`, whose payload has the SHA-256 `payload_hash`. An entry in the identity's
    /// direction with any other salt was not written by the identity.
    pub fn entry_salt(
        &self,
        exchange_id: &[u8; 32],
        bucket: u8,
        counter: u64,
        payload_hash: &[u8; 32],
    ) -> [u8; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN] {
        let digest = hmac_sha256(
            &self.own_entry,
            &[exchange_id, &[bucket], &counter.to_le_bytes(), payload_hash],
        );
        let mut salt = [0u8; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN];
        salt.copy_from_slice(&digest[..PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN]);
        salt
    }
}

/// `0x80 || u32be(expiry) || 0x20 || body`: the form a contact code's key and a proof share.
fn auto_accept_bytes(expiry: u32, body: &[u8; AUTO_ACCEPT_BODY_LEN]) -> [u8; AUTO_ACCEPT_LEN] {
    let mut bytes = [0u8; AUTO_ACCEPT_LEN];
    bytes[0] = AUTO_ACCEPT_KEY_TYPE;
    bytes[1..5].copy_from_slice(&expiry.to_be_bytes());
    bytes[5] = AUTO_ACCEPT_BODY_LEN as u8;
    bytes[AUTO_ACCEPT_HEADER_LEN..].copy_from_slice(body);
    bytes
}

/// The expiry and the body of bytes [`auto_accept_bytes`] gives, `None` for any others.
fn auto_accept_parts(bytes: &[u8]) -> Option<(u32, &[u8; AUTO_ACCEPT_BODY_LEN])> {
    let (header, body) = bytes.split_first_chunk::<AUTO_ACCEPT_HEADER_LEN>()?;
    let [AUTO_ACCEPT_KEY_TYPE, e0, e1, e2, e3, size] = *header else {
        return None;
    };
    let body = <&[u8; AUTO_ACCEPT_BODY_LEN]>::try_from(body).ok()?;
    (usize::from(size) == AUTO_ACCEPT_BODY_LEN)
        .then(|| (u32::from_be_bytes([e0, e1, e2, e3]), body))
}

/// The expiry a proof for a request through a key exchange names, in Unix seconds. `None` when the
/// bytes do not have the form of one, a DIP-15 proof among them. The key that checks the proof is
/// the one of this expiry, so a proof with another expiry written into it does not hold.
pub fn auto_accept_proof_expiry(proof: &[u8]) -> Option<u32> {
    auto_accept_parts(proof).map(|(expiry, _)| expiry)
}

/// The key a contact code carries for requests through a key exchange (the module's rules): that of
/// one identity, for one expiry. The wallet that shows the code checks a proof with it. Whoever
/// holds it can prove that their request came from the code. It signs nothing and opens nothing.
pub struct AutoAcceptKey(Zeroizing<[u8; AUTO_ACCEPT_BODY_LEN]>);

// Secret, so nothing of it is printed
impl std::fmt::Debug for AutoAcceptKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AutoAcceptKey(..)")
    }
}

impl AutoAcceptKey {
    /// The key of the code that the identity `owner_id` shows, from the private key at
    /// `m/9'/coin_type'/16'/expiry'/0'`.
    pub fn derive(private_key: &[u8; 32], owner_id: &[u8; 32]) -> Self {
        let of_the_wallet = labelled_key(DOMAIN_AUTO_ACCEPT_KEY, private_key);
        Self(Zeroizing::new(hmac_sha256(&of_the_wallet, &[owner_id])))
    }

    /// The key and the expiry of a contact code's `code` bytes. `None` when they do not have the
    /// form of this kind of code, a DIP-15 one among them.
    pub fn from_code(code: &[u8]) -> Option<(Self, u32)> {
        auto_accept_parts(code).map(|(expiry, key)| (Self(Zeroizing::new(*key)), expiry))
    }

    /// The bytes a contact code valid until `expiry` carries. The key has to be the one derived
    /// for that expiry.
    pub fn to_code(&self, expiry: u32) -> Zeroizing<[u8; AUTO_ACCEPT_LEN]> {
        Zeroizing::new(auto_accept_bytes(expiry, &self.0))
    }

    fn mac(
        &self,
        sender_id: &[u8; 32],
        recipient_id: &[u8; 32],
        account_reference: u32,
    ) -> Hmac<Sha256> {
        hmac_of(
            &self.0,
            &[
                DOMAIN_AUTO_ACCEPT,
                sender_id,
                recipient_id,
                &account_reference.to_le_bytes(),
            ],
        )
    }

    /// The proof for the request of `account_reference` from `sender_id`, who scanned the code, to
    /// `recipient_id`, who showed it. `expiry` is the code's.
    pub fn proof(
        &self,
        expiry: u32,
        sender_id: &[u8; 32],
        recipient_id: &[u8; 32],
        account_reference: u32,
    ) -> [u8; AUTO_ACCEPT_LEN] {
        let mac = self.mac(sender_id, recipient_id, account_reference);
        auto_accept_bytes(expiry, &mac.finalize().into_bytes().into())
    }

    /// Whether `proof` is the one [`Self::proof`] gives for this request, compared in constant
    /// time. Not whether it has expired: compare [`auto_accept_proof_expiry`] with the time too.
    pub fn verifies(
        &self,
        proof: &[u8],
        sender_id: &[u8; 32],
        recipient_id: &[u8; 32],
        account_reference: u32,
    ) -> bool {
        auto_accept_parts(proof).is_some_and(|(_, tag)| {
            self.mac(sender_id, recipient_id, account_reference)
                .verify_slice(tag)
                .is_ok()
        })
    }
}

/// The check values another wallet can hold itself to, computed outside this crate (Python's
/// `hmac` and OpenSSL). They are in the book too (`book/src/dashpay/contacts.md`).
#[cfg(test)]
mod tests {
    use super::*;

    const RECOVERY_SECRET: [u8; 32] = [0x11; 32];
    const RECIPIENT_ID: [u8; 32] = [0x44; 32];
    const EXCHANGE_ID: [u8; 32] = [0x55; 32];
    const BUCKET: u8 = 0x37;
    const ZERO_ROOTS: [[u8; 32]; ADDRESS_ROOTS] = [[0; 32]; ADDRESS_ROOTS];

    const ACCOUNT_REFERENCE_KEY: &str =
        "a4882b166b14e0e12b778370b416ef06dc11e9edbed2f81b449a737832543cf9";
    const OWN_ENTRY_KEY: &str = "841020bd04eb62eb1b498d5103bd3b46632559791fabc69aaf49029407744967";
    const ZERO_ROOTS_MASK: u32 = 0x0000_e3d9;
    const ROOTS_MASK: u32 = 0x0aa9_a520;
    const PAYLOAD_HASH: &str = "fdeab9acf3710362bd2658cdc9a29e8f9c757fcf9811603a8c447cd1d9151108";
    /// By counter. 258 has two bytes that differ, so it tells the byte order.
    const SALTS: [(u64, &str); 2] = [
        (0, "058dfb4001d240b0fc71f9880c4073d5"),
        (258, "ff73b848c5f4ffac52b65d6636806a31"),
    ];

    /// Root `i` is 32 times `0xa0 + i`.
    fn roots() -> [[u8; 32]; ADDRESS_ROOTS] {
        std::array::from_fn(|index| [0xa0 + index as u8; 32])
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn keys() -> ContactRequestV2Keys {
        ContactRequestV2Keys::derive(&RECOVERY_SECRET)
    }

    #[test]
    fn should_derive_the_vectors_keys_and_print_neither() {
        let keys = keys();
        assert_eq!(hex(&*keys.account_reference), ACCOUNT_REFERENCE_KEY);
        assert_eq!(hex(&*keys.own_entry), OWN_ENTRY_KEY);
        assert_eq!(format!("{keys:?}"), "ContactRequestV2Keys(..)");
    }

    #[test]
    fn should_give_the_vectors_account_references_and_read_them_back() {
        let keys = keys();
        assert_eq!(
            keys.account_mask(&RECIPIENT_ID, &ZERO_ROOTS),
            ZERO_ROOTS_MASK
        );
        assert_eq!(keys.account_mask(&RECIPIENT_ID, &roots()), ROOTS_MASK);
        for (roots, version, account, reference) in [
            (ZERO_ROOTS, 0, 0, 0x0000_e3d9),
            (ZERO_ROOTS, 1, 0, 0x1000_e3d9),
            (ZERO_ROOTS, 2, 5, 0x2000_e3dc),
            (roots(), 0, 0, 0x0aa9_a520),
            (roots(), 15, 0, 0xfaa9_a520),
        ] {
            assert_eq!(
                keys.account_reference(&RECIPIENT_ID, &roots, account, version),
                Some(reference)
            );
            assert_eq!(
                keys.unmask_account_reference(reference, &RECIPIENT_ID, &roots),
                (version, account)
            );
        }
    }

    #[test]
    fn should_refuse_a_version_or_an_account_number_there_is_no_room_for() {
        let keys = keys();
        let reference =
            |account, version| keys.account_reference(&RECIPIENT_ID, &ZERO_ROOTS, account, version);
        assert_eq!(reference(0, 16), None);
        assert_eq!(reference(1 << 28, 0), None);
        assert!(reference((1 << 28) - 1, 15).is_some());
    }

    /// Two contacts, two senders and two sets of roots each have a mask of their own.
    #[test]
    fn should_mask_each_contact_apart() {
        let keys = keys();
        let to_recipient = keys.account_mask(&RECIPIENT_ID, &ZERO_ROOTS);
        assert_ne!(to_recipient, keys.account_mask(&[0x45; 32], &ZERO_ROOTS));
        assert_ne!(
            to_recipient,
            ContactRequestV2Keys::derive(&[0x12; 32]).account_mask(&RECIPIENT_ID, &ZERO_ROOTS)
        );
    }

    /// The vectors' payload is the 64 bytes 0x00 to 0x3f: a stand-in, not a request.
    #[test]
    fn should_give_the_vectors_salts() {
        let payload: [u8; 64] = std::array::from_fn(|index| index as u8);
        let payload_hash: [u8; 32] = Sha256::digest(payload).into();
        assert_eq!(hex(&payload_hash), PAYLOAD_HASH);
        for (counter, salt) in SALTS {
            assert_eq!(
                hex(&keys().entry_salt(&EXCHANGE_ID, BUCKET, counter, &payload_hash)),
                salt
            );
        }
    }

    /// Every input changes the salt, so an entry moved, repeated or altered has another.
    #[test]
    fn should_bind_the_salt_to_the_entrys_place_contents_and_sender() {
        let keys = keys();
        let salt = keys.entry_salt(&EXCHANGE_ID, BUCKET, 7, &[0x66; 32]);
        for other in [
            keys.entry_salt(&[0x56; 32], BUCKET, 7, &[0x66; 32]),
            keys.entry_salt(&EXCHANGE_ID, BUCKET + 1, 7, &[0x66; 32]),
            keys.entry_salt(&EXCHANGE_ID, BUCKET, 8, &[0x66; 32]),
            keys.entry_salt(&EXCHANGE_ID, BUCKET, 7, &[0x67; 32]),
            ContactRequestV2Keys::derive(&[0x12; 32]).entry_salt(
                &EXCHANGE_ID,
                BUCKET,
                7,
                &[0x66; 32],
            ),
        ] {
            assert_ne!(salt, other);
        }
    }

    const CODE_PRIVATE_KEY: [u8; 32] = [0x66; 32];
    const CODE_EXPIRY: u32 = 1_798_243_200;
    const SENDER_ID: [u8; 32] = [0x22; 32];
    const CODE_KEY: &str = "1ab4dbbcc63e510a0dfb074cfd7f589e51eb8425d67c504c4555747a163617c7";
    const PROOF: &str =
        "806b2f038020af9323d33c03a737da73b1b99dc3071d9b79fd468b5282d9a3cda1bcb1127e59";

    fn code_key() -> AutoAcceptKey {
        AutoAcceptKey::derive(&CODE_PRIVATE_KEY, &RECIPIENT_ID)
    }

    fn proof() -> [u8; AUTO_ACCEPT_LEN] {
        code_key().proof(CODE_EXPIRY, &SENDER_ID, &RECIPIENT_ID, ZERO_ROOTS_MASK)
    }

    #[test]
    fn should_give_the_vectors_code_and_read_it_back() {
        let key = code_key();
        assert_eq!(hex(&*key.0), CODE_KEY);
        assert_eq!(format!("{key:?}"), "AutoAcceptKey(..)");
        let code = key.to_code(CODE_EXPIRY);
        assert_eq!(hex(&*code), format!("806b2f038020{CODE_KEY}"));
        let (read, expiry) = AutoAcceptKey::from_code(&*code).expect("a code");
        assert_eq!((hex(&*read.0), expiry), (CODE_KEY.to_string(), CODE_EXPIRY));
    }

    #[test]
    fn should_give_the_vectors_proof_and_verify_it() {
        assert_eq!(hex(&proof()), PROOF);
        assert_eq!(auto_accept_proof_expiry(&proof()), Some(CODE_EXPIRY));
        assert!(code_key().verifies(&proof(), &SENDER_ID, &RECIPIENT_ID, ZERO_ROOTS_MASK));
    }

    /// A proof holds for its own request, its own two identities in their own roles, and the key
    /// of its code, and no byte of it can be another.
    #[test]
    fn should_bind_a_proof_to_its_request_its_two_identities_and_its_code() {
        let (key, proof) = (code_key(), proof());
        let other_id = [0x23; 32];
        for (sender, recipient, reference) in [
            (&other_id, &RECIPIENT_ID, ZERO_ROOTS_MASK),
            (&SENDER_ID, &other_id, ZERO_ROOTS_MASK),
            (&RECIPIENT_ID, &SENDER_ID, ZERO_ROOTS_MASK),
            (&SENDER_ID, &RECIPIENT_ID, ZERO_ROOTS_MASK + 1),
            (&SENDER_ID, &RECIPIENT_ID, ZERO_ROOTS_MASK.swap_bytes()),
        ] {
            assert!(!key.verifies(&proof, sender, recipient, reference));
        }
        let of_another_code = AutoAcceptKey::derive(&[0x67; 32], &RECIPIENT_ID);
        assert!(!of_another_code.verifies(&proof, &SENDER_ID, &RECIPIENT_ID, ZERO_ROOTS_MASK));
        // The four bytes of the expiry are held by the key a reader derives for them, not by the
        // tag
        for index in (0..AUTO_ACCEPT_LEN).filter(|index| !(1..5).contains(index)) {
            let mut altered = proof;
            altered[index] ^= 1;
            assert!(
                !key.verifies(&altered, &SENDER_ID, &RECIPIENT_ID, ZERO_ROOTS_MASK),
                "byte {index}"
            );
        }
    }

    /// Of the same private key, each identity has a code key of its own, and what one of them proves
    /// does not hold for the other, whichever recipient it names.
    #[test]
    fn should_give_each_identity_a_code_of_its_own() {
        let other_id = [0x45; 32];
        let of_the_other = AutoAcceptKey::derive(&CODE_PRIVATE_KEY, &other_id);
        assert_eq!(
            hex(&*of_the_other.0),
            "2c1c1e68694124c9d034dc36a4c34459a66119cbd38f64dc4d600302f079bdac"
        );
        for recipient in [&RECIPIENT_ID, &other_id] {
            let made = code_key().proof(CODE_EXPIRY, &SENDER_ID, recipient, ZERO_ROOTS_MASK);
            assert!(!of_the_other.verifies(&made, &SENDER_ID, recipient, ZERO_ROOTS_MASK));
        }
    }

    #[test]
    fn should_read_neither_a_code_nor_a_proof_of_another_form() {
        let good = proof();
        let with = |index: usize, value: u8| {
            let mut bytes = good.to_vec();
            bytes[index] = value;
            bytes
        };
        let longer = [&good[..], &[0]].concat();
        for bytes in [
            Vec::new(),
            good[..5].to_vec(),
            good[..37].to_vec(),
            longer,
            // DIP-15's type, and one of no kind
            with(0, 0),
            with(0, 0x81),
            // DIP-15's signature size
            with(5, 0x40),
            // A DIP-15 proof's length
            vec![AUTO_ACCEPT_KEY_TYPE; 70],
        ] {
            assert!(
                AutoAcceptKey::from_code(&bytes).is_none(),
                "{}",
                hex(&bytes)
            );
            assert_eq!(auto_accept_proof_expiry(&bytes), None, "{}", hex(&bytes));
            assert!(!code_key().verifies(&bytes, &SENDER_ID, &RECIPIENT_ID, ZERO_ROOTS_MASK));
        }
    }
}
