use async_trait::async_trait;
use dpp::address_funds::AddressWitness;
use dpp::dashcore;
use dpp::dashcore::signer;
use dpp::dashcore::Network;
use dpp::dashcore::PrivateKey;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;
use tracing::{debug, warn};
use zeroize::Zeroizing;

/// A simple signer that uses a single private key
/// This is designed for WASM and other single-key use cases
#[derive(Debug, Clone)]
pub struct SingleKeySigner {
    private_key: PrivateKey,
}

impl SingleKeySigner {
    /// Create a new SingleKeySigner from a WIF-encoded private key
    pub fn new(private_key_wif: &str) -> Result<Self, String> {
        let private_key = PrivateKey::from_wif(private_key_wif)
            .map_err(|e| format!("Invalid WIF private key: {}", e))?;
        Ok(Self { private_key })
    }

    /// Create a new SingleKeySigner from raw 32 private-key bytes.
    ///
    /// `network` controls WIF encoding and address derivation; it does not
    /// affect signing itself.
    pub fn new_from_slice(private_key_data: &[u8], network: Network) -> Result<Self, String> {
        if private_key_data.len() != 32 {
            return Err("Private key must be 32 bytes".to_string());
        }
        let mut arr = Zeroizing::new([0u8; 32]);
        arr.copy_from_slice(private_key_data);
        let private_key = PrivateKey::from_byte_array(&arr, network)
            .map_err(|e| format!("Invalid private key: {}", e))?;
        Ok(Self { private_key })
    }

    /// Create a new SingleKeySigner from a hex-encoded private key
    pub fn from_hex(private_key_hex: &str, network: dashcore::Network) -> Result<Self, String> {
        if private_key_hex.len() != 64 {
            return Err("Private key hex must be exactly 64 characters".to_string());
        }

        let key_bytes =
            hex::decode(private_key_hex).map_err(|e| format!("Invalid hex private key: {}", e))?;

        if key_bytes.len() != 32 {
            return Err("Private key must be 32 bytes".to_string());
        }

        let mut arr = [0u8; 32];
        arr.copy_from_slice(&key_bytes);
        let private_key = PrivateKey::from_byte_array(&arr, network)
            .map_err(|e| format!("Invalid private key bytes: {}", e))?;

        Ok(Self { private_key })
    }

    /// Create a new SingleKeySigner from a private key
    pub fn from_private_key(private_key: PrivateKey) -> Self {
        Self { private_key }
    }

    /// Create from a hex or WIF string (auto-detect format)
    pub fn from_string(private_key_str: &str, network: dashcore::Network) -> Result<Self, String> {
        // Try hex first if it looks like hex, then WIF
        if private_key_str.len() == 64 && private_key_str.chars().all(|c| c.is_ascii_hexdigit()) {
            Self::from_hex(private_key_str, network)
        } else {
            Self::new(private_key_str)
        }
    }

    /// Get the private key
    pub fn private_key(&self) -> &PrivateKey {
        &self.private_key
    }

    /// Whether a signer of this kind signs for an identity key of `key_type`, whatever private
    /// key it holds. It signs ECDSA secp256k1, so it does for the two key types whose signature
    /// that is and for no other: a BLS key, an ML_DSA_65 or an SLH_DSA_SHA2_128S seed handed
    /// to it would be signed with the wrong scheme. This is what `sign` and `can_sign_with`
    /// answer for the key type, for a caller that has to know before it fetches the private
    /// key. The match is exhaustive on purpose: a key type added later does not compile until
    /// it is placed.
    pub fn signs_key_type(key_type: KeyType) -> bool {
        match key_type {
            KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160 => true,
            KeyType::BLS12_381
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_DSA_65
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::SLH_DSA_SHA2_128S
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ECDSA_P384
            | KeyType::ML_DSA_65_ECDSA_P384
            | KeyType::ML_DSA_44
            | KeyType::ML_KEM_768_ECDH_P384
            | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => false,
        }
    }
}

#[async_trait]
impl Signer<IdentityPublicKey> for SingleKeySigner {
    async fn sign(
        &self,
        identity_public_key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        // Only support ECDSA keys for now
        if !Self::signs_key_type(identity_public_key.key_type()) {
            warn!(key_type = ?identity_public_key.key_type(), "SingleKeySigner: unsupported key type");
            return Err(ProtocolError::Generic(format!(
                "SingleKeySigner only supports ECDSA keys, got {:?}",
                identity_public_key.key_type()
            )));
        }
        // Do not log private key material. Log data fingerprint only.
        debug!(data_hex = %hex::encode(data), "SingleKeySigner: signing data");
        let secret_bytes = self.private_key.inner.to_bytes();
        let signature = signer::sign(data, &secret_bytes[..])?;
        Ok(signature.to_vec().into())
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        // First, sign the data to get the signature
        let signature = self.sign(key, data).await?;

        // Create the appropriate AddressWitness based on the key type
        // SingleKeySigner only supports ECDSA keys
        match key.key_type() {
            KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160 => {
                // P2PKH witness only needs the signature - the public key is recovered
                // during verification, saving 33 bytes per witness
                Ok(AddressWitness::P2pkh { signature })
            }
            _ => Err(ProtocolError::Generic(format!(
                "SingleKeySigner only supports ECDSA keys, got {:?}",
                key.key_type()
            ))),
        }
    }

    fn can_sign_with(&self, identity_public_key: &IdentityPublicKey) -> bool {
        if !Self::signs_key_type(identity_public_key.key_type()) {
            return false;
        }
        // Whether the private key is this key's is dpp's ownership check: an
        // `ECDSA_SECP256K1` key is matched by its point, held compressed or uncompressed, an
        // `ECDSA_HASH160` key by the hash of the compressed point.
        let secret_bytes = self.private_key.inner.to_bytes();
        identity_public_key
            .key_type()
            .private_key_matches_public_key_data(
                identity_public_key.data().as_slice(),
                &secret_bytes[..],
                self.private_key.network,
            )
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashcore::Network;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;

    fn identity_key(key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: BinaryData::new(data),
            disabled_at: None,
        })
    }

    #[test]
    fn test_single_key_signer_from_wif() -> Result<(), String> {
        // Create a valid testnet WIF
        let private_key = PrivateKey::from_byte_array(&[0x01; 32], Network::Testnet)
            .map_err(|e| format!("failed to create test key: {}", e))?;
        let wif = private_key.to_wif();

        let signer =
            SingleKeySigner::new(&wif).map_err(|e| format!("signer init failed: {}", e))?;
        assert!(signer.private_key().to_wif().starts_with('c')); // Testnet WIF
        assert_eq!(signer.private_key().to_wif(), wif);
        Ok(())
    }

    #[test]
    fn test_single_key_signer_from_hex() -> Result<(), String> {
        let hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let signer = SingleKeySigner::from_hex(hex, Network::Testnet)
            .map_err(|e| format!("signer init failed: {}", e))?;
        assert_eq!(signer.private_key().inner.to_bytes().len(), 32);
        Ok(())
    }

    #[test]
    fn test_single_key_signer_from_slice_threads_network() -> Result<(), String> {
        let bytes = [0x03u8; 32];
        let testnet_signer = SingleKeySigner::new_from_slice(&bytes, Network::Testnet)
            .map_err(|e| format!("signer init failed: {}", e))?;
        assert!(testnet_signer.private_key().to_wif().starts_with('c'));

        let mainnet_signer = SingleKeySigner::new_from_slice(&bytes, Network::Mainnet)
            .map_err(|e| format!("signer init failed: {}", e))?;
        assert!(!mainnet_signer.private_key().to_wif().starts_with('c'));
        Ok(())
    }

    #[test]
    fn test_single_key_signer_from_slice_rejects_wrong_length() {
        let bytes = [0x01u8; 16];
        assert!(SingleKeySigner::new_from_slice(&bytes, Network::Testnet).is_err());
    }

    #[test]
    fn test_can_sign_with_ecdsa_key_types() -> Result<(), String> {
        use dpp::dashcore::hashes::hash160;

        let signer = SingleKeySigner::new_from_slice(&[0x03; 32], Network::Testnet)?;
        let public_key = signer.private_key.inner.public_key().to_compressed();

        let full_key = identity_key(KeyType::ECDSA_SECP256K1, public_key.to_vec());
        assert!(signer.can_sign_with(&full_key));
        let wrong_full_key = identity_key(KeyType::ECDSA_SECP256K1, vec![0; public_key.len()]);
        assert!(!signer.can_sign_with(&wrong_full_key));

        let public_key_hash = hash160::Hash::hash(&public_key).to_byte_array();
        let hash_key = identity_key(KeyType::ECDSA_HASH160, public_key_hash.to_vec());
        assert!(signer.can_sign_with(&hash_key));
        let wrong_hash_key = identity_key(KeyType::ECDSA_HASH160, vec![0; public_key_hash.len()]);
        assert!(!signer.can_sign_with(&wrong_hash_key));

        // An ECDSA_SECP256K1 key held uncompressed is matched by its point.
        let uncompressed = signer.private_key.inner.public_key().to_uncompressed();
        let uncompressed_key = identity_key(KeyType::ECDSA_SECP256K1, uncompressed.to_vec());
        assert!(signer.can_sign_with(&uncompressed_key));
        let other_signer = SingleKeySigner::new_from_slice(&[0x04; 32], Network::Testnet)?;
        assert!(!other_signer.can_sign_with(&uncompressed_key));

        Ok(())
    }

    #[test]
    fn test_single_key_signer_auto_detect() -> Result<(), String> {
        // Test hex detection
        let hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let signer = SingleKeySigner::from_string(hex, Network::Testnet)
            .map_err(|e| format!("signer init failed: {}", e))?;
        assert_eq!(signer.private_key().inner.to_bytes().len(), 32);

        // Test WIF detection
        let private_key = PrivateKey::from_byte_array(&[0x02; 32], Network::Testnet)
            .map_err(|e| format!("failed to create test key: {}", e))?;
        let wif = private_key.to_wif();

        let signer = SingleKeySigner::from_string(&wif, Network::Testnet)
            .map_err(|e| format!("signer init failed: {}", e))?;
        assert!(signer.private_key().to_wif().starts_with('c'));
        assert_eq!(signer.private_key().to_wif(), wif);
        Ok(())
    }
}
