//! DashPay profile models.
//!
//! Two structs:
//!
//! - [`DashPayProfile`] — the persisted/displayed profile. Stored on
//!   [`ManagedIdentity`](crate::wallet::identity::ManagedIdentity),
//!   emitted through [`IdentityEntry`](crate::changeset::IdentityEntry)
//!   for round-trip via the persister. No raw avatar bytes — only
//!   the computed hashes survive after document creation.
//!
//! - [`ProfileUpdate`] — input for
//!   [`IdentityWallet::create_profile`](crate::wallet::identity::IdentityWallet)
//!   / [`IdentityWallet::update_profile`](crate::wallet::identity::IdentityWallet).
//!   Carries the user-provided fields plus raw avatar bytes
//!   (pre-downloaded by the app layer). Platform-wallet computes
//!   SHA-256 hash + DHash fingerprint from the bytes, includes them in
//!   the document, then drops the bytes.

use dpp::address_funds::PlatformAddress;
use orchard::Address as OrchardRawAddress;
use sha2::{Digest, Sha256};

/// A change to one profile payment address. The default keeps a published
/// address, so leaving a field out of an update never removes it.
pub use dash_sdk::platform::dashpay::PaymentAddressUpdate;

/// User-facing DashPay profile data published via the DashPay data
/// contract. This is the **output/stored** model — no raw image bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DashPayProfile {
    /// Display name (publicly visible, max 25 chars per DIP-15).
    pub display_name: Option<String>,
    /// Biography / about-me text (publicMessage field, max 140 chars).
    pub bio: Option<String>,
    /// URL of the avatar image (HTTPS, max 2048 chars per DIP-15).
    pub avatar_url: Option<String>,
    /// SHA-256 hash of the avatar image bytes (32 bytes).
    /// Required by the DashPay contract whenever `avatar_url` is set.
    pub avatar_hash: Option<[u8; 32]>,
    /// Perceptual hash (dHash) of the avatar image (8 bytes).
    /// Required by the DashPay contract whenever `avatar_url` is set.
    pub avatar_fingerprint: Option<[u8; 8]>,
    /// Public message broadcast to contacts.
    pub public_message: Option<String>,
    /// Core P2PKH/P2SH storage address (type byte plus HASH160, 21 bytes).
    /// The address defaults support map formats such as JSON. Positional
    /// bincode records require the storage layer's versioned legacy decoder.
    #[cfg_attr(feature = "serde", serde(default))]
    pub core_payment_address: Option<Vec<u8>>,
    /// The Platform address the profile publishes, in storage form: its
    /// post-quantum address when it has one (`postQuantumPlatformPaymentAddress`,
    /// DashPay v4: type byte 2 P2PQKH or 3 P2PQSH and a 32-byte hash, 33
    /// bytes), else its `platformPaymentAddress` (type byte 0 P2PKH or 1 P2SH
    /// and a HASH160, 21 bytes). See [`published_platform_address`].
    #[cfg_attr(feature = "serde", serde(default))]
    pub platform_payment_address: Option<Vec<u8>>,
    /// Complete raw Orchard address (11-byte diversifier + 32-byte pk_d).
    #[cfg_attr(feature = "serde", serde(default))]
    pub shielded_address: Option<Vec<u8>>,
}

/// Normalize profile data loaded from a host-owned persistence row.
///
/// Persistence adapters only marshal the row into this model; acceptance of
/// payment-address bytes belongs to platform-wallet so restore policy cannot
/// drift between FFI, JNI, Swift, and native callers.
pub fn normalize_persisted_profile(mut profile: DashPayProfile) -> DashPayProfile {
    profile.avatar_url = profile
        .avatar_url
        .filter(|url| !url.is_empty() && url.len() <= 2048 && url.starts_with("https://"));
    profile.core_payment_address = profile
        .core_payment_address
        .filter(|address| valid_transparent_payment_address(address));
    profile.platform_payment_address = profile
        .platform_payment_address
        .filter(|address| valid_platform_payment_address(address));
    profile.shielded_address = profile
        .shielded_address
        .and_then(|address| validated_shielded_address(&address).map(|address| address.to_vec()));
    profile
}

/// The one Platform address a profile publishes for payment, from the two
/// properties a `profile` document can hold: `post_quantum`, the bytes of its
/// `postQuantumPlatformPaymentAddress`, when they are a post-quantum address,
/// else `older`, the bytes of its `platformPaymentAddress`.
///
/// A profile can hold both under DashPay v4, which lets it keep the older
/// address it had. From protocol version 16 no transition credits a P2PKH or
/// P2SH Platform address, so the post-quantum one is the one that can be paid.
pub fn published_platform_address(
    post_quantum: Option<&[u8]>,
    older: Option<&[u8]>,
) -> Option<Vec<u8>> {
    post_quantum
        .filter(|address| is_post_quantum_platform_address(address))
        .or(older)
        .map(<[u8]>::to_vec)
}

/// The changes to a profile's two Platform address properties that `update`,
/// a change to the one Platform address it publishes, stands for:
/// `(platformPaymentAddress, postQuantumPlatformPaymentAddress)`. The other
/// way of [`published_platform_address`].
///
/// A post-quantum address is set in its own property and removes the older
/// one, which it replaces. A P2PKH or P2SH address is set in
/// `platformPaymentAddress` and leaves a post-quantum one alone: DashPay v4
/// takes it only when it is the address the profile already holds, and then
/// nothing changes. Removing removes both, and keeping keeps both.
pub(crate) fn platform_address_updates(
    update: PaymentAddressUpdate,
) -> (PaymentAddressUpdate, PaymentAddressUpdate) {
    match update {
        PaymentAddressUpdate::Keep => (PaymentAddressUpdate::Keep, PaymentAddressUpdate::Keep),
        PaymentAddressUpdate::Remove => {
            (PaymentAddressUpdate::Remove, PaymentAddressUpdate::Remove)
        }
        PaymentAddressUpdate::Set(address) if is_post_quantum_platform_address(&address) => (
            PaymentAddressUpdate::Remove,
            PaymentAddressUpdate::Set(address),
        ),
        PaymentAddressUpdate::Set(address) => (
            PaymentAddressUpdate::Set(address),
            PaymentAddressUpdate::Keep,
        ),
    }
}

/// A cached **contact** profile, keyed by the contact's identity id on the
/// owning [`ManagedIdentity`](crate::wallet::identity::ManagedIdentity).
///
/// Unlike the owner's own `dashpay_profile`, this cache is relationship-
/// independent — it serves established contacts, pending incoming-request
/// senders, and (later) ignored senders from one map. Holds **only the public
/// profile fields** parsed from the on-chain `profile` document; it must never
/// receive anything derived from the encrypted `contactInfo` path.
///
/// `profile` distinguishes three states:
/// - `Some(p)` — fetched and present;
/// - `None` — **confirmed absent** (the contact published no profile). The
///   sweep re-checks it once per refresh window, like a present profile.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ContactProfileEntry {
    /// The fetched profile, or `None` for a confirmed-absent profile.
    pub profile: Option<DashPayProfile>,
    /// Wall-clock ms of the last check, a refused older answer included. The
    /// sweep skips the contact until a refresh window has passed since it, a
    /// restored entry too. A change of it alone does not trigger a store, but
    /// a later snapshot carries it.
    pub checked_at_ms: u64,
}

/// Input for profile create/update operations. Only caller-provided
/// fields — platform-wallet computes `avatar_hash` + `avatar_fingerprint`
/// from `avatar_bytes` internally.
#[derive(Debug, Clone, Default)]
pub struct ProfileUpdate {
    /// Display name (max 25 chars per DIP-15).
    pub display_name: Option<String>,
    /// Public message / bio (max 140 chars per DIP-15).
    pub public_message: Option<String>,
    /// Avatar URL (HTTPS, max 2048 chars per DIP-15).
    pub avatar_url: Option<String>,
    /// Raw image bytes pre-downloaded by the app layer.
    /// Platform-wallet computes SHA-256 hash + DHash fingerprint,
    /// includes them in the document, then drops the bytes.
    /// `None` = no avatar / remove avatar.
    pub avatar_bytes: Option<Vec<u8>>,
    /// Change to `corePaymentAddress` (21 bytes: type byte, then HASH160).
    pub core_payment_address: PaymentAddressUpdate,
    /// Change to the Platform address the profile publishes, in storage form.
    /// A post-quantum address (33 bytes: type byte 2 P2PQKH or 3 P2PQSH, then
    /// the 32-byte hash) is written to `postQuantumPlatformPaymentAddress` and
    /// takes the place of a published `platformPaymentAddress`. A P2PKH or
    /// P2SH address (21 bytes: type byte, then HASH160) is written to
    /// `platformPaymentAddress`, which a network whose DashPay is v4 (protocol
    /// version 16) refuses unless it is the address already published.
    /// Removing removes both.
    pub platform_payment_address: PaymentAddressUpdate,
    /// Change to `shieldedAddress` (the raw 43-byte Orchard address).
    pub shielded_address: PaymentAddressUpdate,
}

/// The Orchard address `bytes` encode, if they are the raw 43 bytes of one.
/// The one definition of a valid `shieldedAddress`: reading a profile and
/// the shielded publication check both go through it. Independent of
/// spending support, so a wallet without the `shielded` feature reads other
/// identities' shielded addresses too.
pub(crate) fn parse_shielded_address(bytes: &[u8]) -> Option<OrchardRawAddress> {
    let raw: [u8; 43] = bytes.try_into().ok()?;
    OrchardRawAddress::from_raw_address_bytes(&raw).into()
}

/// The raw 43 bytes of a valid Orchard address, or `None`.
pub fn validated_shielded_address(bytes: &[u8]) -> Option<[u8; 43]> {
    parse_shielded_address(bytes).map(|address| address.to_raw_address_bytes())
}

/// Storage-form transparent address validation, matching the DashPay trigger.
pub fn valid_transparent_payment_address(bytes: &[u8]) -> bool {
    bytes.len() == 21 && matches!(bytes.first(), Some(0x00 | 0x01))
}

/// Whether `bytes` are the storage form of a Platform address and nothing
/// more, as dpp's codec reads it: 21 bytes for P2PKH and P2SH, 33 for P2PQKH
/// and P2PQSH.
pub fn valid_platform_payment_address(bytes: &[u8]) -> bool {
    PlatformAddress::from_bytes_exact(bytes).is_ok()
}

/// Whether `bytes` are the storage form of a post-quantum Platform address
/// (P2PQKH or P2PQSH) and nothing more: what a profile's
/// `postQuantumPlatformPaymentAddress` holds (DashPay v4).
pub fn is_post_quantum_platform_address(bytes: &[u8]) -> bool {
    PlatformAddress::from_bytes_exact(bytes)
        .is_ok_and(|address| address.is_p2pqkh() || address.is_p2pqsh())
}

/// Compute SHA-256 hash of image bytes (DIP-15 `avatarHash` field).
pub fn calculate_avatar_hash(image_bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(image_bytes);
    let result = hasher.finalize();
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&result);
    hash
}

/// Compute DHash (Difference Hash) perceptual fingerprint of an image
/// (DIP-15 `avatarFingerprint` field, 8 bytes / 64 bits).
///
/// Algorithm:
/// 1. Decode image from bytes
/// 2. Convert to grayscale, resize to 9x8
/// 3. Compare each pixel with its right neighbor
/// 4. Generate 64-bit hash from comparisons
///
/// Compare fingerprints by Hamming distance, never by equality. The bit
/// layout matches dashj, but the pixel pipeline differs (grayscale weighting,
/// resize filter, 9x9 vs 9x8), so the same image hashed by another client
/// gives a close fingerprint, not an identical one. A cross-client test that
/// expects identical bytes is wrong by construction.
///
/// Returns `Err` if the bytes are not a valid image.
pub fn calculate_dhash_fingerprint(image_bytes: &[u8]) -> Result<[u8; 8], String> {
    let img =
        image::load_from_memory(image_bytes).map_err(|e| format!("Failed to load image: {e}"))?;
    let grayscale = img.grayscale();
    let resized = grayscale.resize_exact(9, 8, image::imageops::FilterType::Lanczos3);

    let mut hash = 0u64;
    let mut bit_position = 0;
    for y in 0..8u32 {
        for x in 0..8u32 {
            let left = image::GenericImageView::get_pixel(&resized, x, y).0[0];
            let right = image::GenericImageView::get_pixel(&resized, x + 1, y).0[0];
            if left > right {
                hash |= 1 << bit_position;
            }
            bit_position += 1;
        }
    }
    Ok(hash.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_avatar_hash_deterministic() {
        let data = b"test image data";
        assert_eq!(calculate_avatar_hash(data), calculate_avatar_hash(data));
    }

    #[test]
    fn test_avatar_hash_different_data() {
        assert_ne!(
            calculate_avatar_hash(b"first"),
            calculate_avatar_hash(b"second")
        );
    }

    #[test]
    fn test_dhash_valid_png() {
        use image::{ImageBuffer, Rgb};
        let img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_fn(100, 100, |x, y| {
            Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let fp = calculate_dhash_fingerprint(&png).unwrap();
        assert_eq!(fp.len(), 8);
    }

    #[test]
    fn test_dhash_invalid_data() {
        assert!(calculate_dhash_fingerprint(b"not an image").is_err());
    }
}

#[cfg(test)]
mod normalize_tests {
    use super::*;

    #[test]
    fn should_drop_invalid_addresses_and_keep_the_rest_of_a_persisted_profile() {
        let profile = normalize_persisted_profile(DashPayProfile {
            avatar_url: Some("http://example.com/avatar.png".to_string()),
            core_payment_address: Some(vec![5; 21]),
            platform_payment_address: Some(vec![1; 20]),
            shielded_address: Some(vec![0xff; 43]),
            display_name: Some("Alice".to_string()),
            ..Default::default()
        });

        assert_eq!(profile.display_name.as_deref(), Some("Alice"));
        assert_eq!(profile.avatar_url, None);
        assert_eq!(profile.core_payment_address, None);
        assert_eq!(profile.platform_payment_address, None);
        assert_eq!(profile.shielded_address, None);
    }

    /// A persisted Platform address is kept in each of its four types, at the
    /// size of its type and no other: 21 bytes for P2PKH and P2SH, 33 for the
    /// post-quantum ones.
    #[test]
    fn should_keep_a_persisted_platform_address_of_each_type_at_its_own_size() {
        for address in PlatformAddress::one_of_each_type() {
            let bytes = address.to_bytes();
            assert!(valid_platform_payment_address(&bytes), "{address:?}");
            assert_eq!(
                is_post_quantum_platform_address(&bytes),
                bytes.len() == 33,
                "{address:?}"
            );
            for wrong_size in [
                bytes[..bytes.len() - 1].to_vec(),
                [bytes.clone(), vec![0]].concat(),
            ] {
                assert!(!valid_platform_payment_address(&wrong_size), "{address:?}");
                assert!(!is_post_quantum_platform_address(&wrong_size));
            }
            let profile = normalize_persisted_profile(DashPayProfile {
                platform_payment_address: Some(bytes.clone()),
                ..Default::default()
            });
            assert_eq!(profile.platform_payment_address, Some(bytes));
        }
        // An older type byte over 33 bytes, and a type byte no address has.
        assert!(!valid_platform_payment_address(&[1; 33]));
        assert!(!valid_platform_payment_address(&[9; 21]));
    }

    /// A profile that publishes both addresses is shown by the post-quantum
    /// one, the one protocol version 16 can pay. Bytes that are not a
    /// post-quantum address do not hide the older one.
    #[test]
    fn should_publish_the_post_quantum_platform_address_over_the_older_one() {
        let post_quantum = PlatformAddress::P2pqkh([7; 32]).to_bytes();
        let older = PlatformAddress::P2pkh([7; 20]).to_bytes();

        assert_eq!(
            published_platform_address(Some(&post_quantum), Some(&older)),
            Some(post_quantum.clone())
        );
        assert_eq!(
            published_platform_address(Some(&post_quantum), None),
            Some(post_quantum)
        );
        assert_eq!(
            published_platform_address(None, Some(&older)),
            Some(older.clone())
        );
        assert_eq!(
            published_platform_address(Some(&[1; 33]), Some(&older)),
            Some(older)
        );
        assert_eq!(published_platform_address(Some(&[1; 33]), None), None);
        assert_eq!(published_platform_address(None, None), None);
    }

    /// One change to the published Platform address is a change to each of
    /// the profile's two properties: a post-quantum address replaces the
    /// older one, an older address is set beside whatever is there, and
    /// keeping or removing does the same to both.
    #[test]
    fn should_turn_a_platform_address_change_into_a_change_to_each_property() {
        use PaymentAddressUpdate::{Keep, Remove, Set};

        let post_quantum = PlatformAddress::P2pqsh([7; 32]).to_bytes();
        let older = PlatformAddress::P2sh([7; 20]).to_bytes();

        assert_eq!(platform_address_updates(Keep), (Keep, Keep));
        assert_eq!(platform_address_updates(Remove), (Remove, Remove));
        assert_eq!(
            platform_address_updates(Set(post_quantum.clone())),
            (Remove, Set(post_quantum))
        );
        assert_eq!(
            platform_address_updates(Set(older.clone())),
            (Set(older), Keep)
        );
    }
}
