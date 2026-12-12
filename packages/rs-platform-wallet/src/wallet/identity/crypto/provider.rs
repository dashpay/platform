//! Signer-backed cryptographic provider trait for seedless DashPay operations
//! and its test implementation (`SeedCryptoProvider`).

#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

use dash_sdk::platform::dashpay::PrivateContactRequest;
use dash_sdk::platform::private_document_entries::PrivateDocumentEntries;
use dash_sdk::platform::private_document_scan::PrivateDocumentScan;
#[cfg(test)]
use dash_sdk::platform::private_document_seal::seal_private_document;
use dash_sdk::platform::private_document_seal::PrivateDocumentEntryRequest;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::identity::{Identity, KeyID};
use dpp::platform_value::BinaryData;
use dpp::prelude::{DataContract, Identifier};
use dpp::version::PlatformVersion;
#[cfg(test)]
use key_wallet::bip32::{ChildIndex, ChildNumber};
use key_wallet::bip32::{DerivationPath, ExtendedPubKey};
#[cfg(test)]
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
#[cfg(test)]
use key_wallet::wallet::Wallet;
#[cfg(test)]
use key_wallet::Network;
use zeroize::Zeroizing;

use crate::error::PlatformWalletError;
#[cfg(test)]
use crate::wallet::identity::crypto::contact_info::{ENC_TO_USER_ID_CHILD, PRIVATE_DATA_CHILD};
use crate::wallet::identity::network::PrivateDocumentKeyPaths;

/// Supplies wallet-HD key material for seedless DashPay operations (deferred
/// contact-crypto drain, live send/accept, contactInfo, private documents,
/// invitations). All paths are built in Rust so path provenance stays here and
/// raw private scalars never enter `platform-wallet` (except the two deliberate
/// bearer-key exports: QR auto-accept and invitation voucher).
#[async_trait::async_trait]
pub trait ContactCryptoProvider {
    /// Extended public key at `path` (DashPay friendship xpub or BIP44 account-0
    /// xpub for seed-binding verification).
    async fn receiving_xpub(
        &self,
        path: &DerivationPath,
    ) -> Result<ExtendedPubKey, PlatformWalletError>;

    /// Extended public keys at each of `paths`, in order.
    async fn extended_public_keys(
        &self,
        paths: &[DerivationPath],
    ) -> Result<Vec<ExtendedPubKey>, PlatformWalletError> {
        let mut keys = Vec::with_capacity(paths.len());
        for path in paths {
            keys.push(self.receiving_xpub(path).await?);
        }
        Ok(keys)
    }

    /// ECDH shared secret between our key at `path` and `peer`.
    async fn ecdh_shared_secret(
        &self,
        path: &DerivationPath,
        peer: &secp256k1::PublicKey,
    ) -> Result<Zeroizing<[u8; 32]>, PlatformWalletError>;

    /// Export the raw DIP-15 QR auto-accept private key at `m/9'/coin'/16'/expiry'`.
    async fn export_auto_accept_private_key(
        &self,
        path: &DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError>;

    /// Export the raw DIP-13 invitation voucher private key at `m/9'/coin'/5'/3'/index'`.
    async fn export_invitation_private_key(
        &self,
        _path: &DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        Err(PlatformWalletError::InvalidIdentityData(
            "invitation private-key export is not supported by this crypto provider".to_string(),
        ))
    }

    /// DIP-15 masked `accountReference` computed in the signer.
    async fn account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_index: u32,
        version: u32,
    ) -> Result<u32, PlatformWalletError>;

    /// Recover `(version, account_index)` from a masked `accountReference`.
    async fn unmask_account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_reference: u32,
    ) -> Result<(u32, u32), PlatformWalletError>;

    /// DIP-15 `contactInfo` seal under hardened children of `root_path`.
    async fn contact_info_seal(
        &self,
        root_path: &DerivationPath,
        derivation_index: u32,
        contact_id: &[u8; 32],
        private_data_plaintext: &[u8],
        private_data_iv: &[u8; 16],
    ) -> Result<ContactInfoSealed, PlatformWalletError>;

    /// Inverse of [`Self::contact_info_seal`].
    async fn contact_info_open(
        &self,
        root_path: &DerivationPath,
        derivation_index: u32,
        enc_to_user_id: &[u8; 32],
        private_data_blob: &[u8],
    ) -> Result<ContactInfoOpened, PlatformWalletError>;

    /// Scan one private-document page with the keys at `keys`.
    async fn scan_private_document_page(
        &self,
        _keys: &PrivateDocumentKeyPaths,
        _data_contract_id: Identifier,
        _document_type_name: &str,
        _start_position: u64,
        _page: &PrivateDocumentEntries,
    ) -> Result<PrivateDocumentScan, PlatformWalletError> {
        Err(private_documents_unsupported())
    }

    /// Scan several private-document pages with one key derivation.
    async fn scan_private_document_pages(
        &self,
        keys: &PrivateDocumentKeyPaths,
        data_contract_id: Identifier,
        document_type_name: &str,
        pages: &[(u64, &PrivateDocumentEntries)],
    ) -> Result<Vec<PrivateDocumentScan>, PlatformWalletError> {
        let mut scans = Vec::with_capacity(pages.len());
        for (start_position, page) in pages {
            scans.push(
                self.scan_private_document_page(
                    keys,
                    data_contract_id,
                    document_type_name,
                    *start_position,
                    page,
                )
                .await?,
            );
        }
        Ok(scans)
    }

    /// Seal a private contact request entry in the signer.
    #[allow(clippy::too_many_arguments)]
    async fn seal_private_contact_request(
        &self,
        _sender_encryption_key_path: &DerivationPath,
        _dashpay_contract: &DataContract,
        _sender: &Identity,
        _sender_encryption_key_id: KeyID,
        _signing_key_id: KeyID,
        _signature: &[u8; 65],
        _recipient: &Identity,
        _recipient_key_id: KeyID,
        _request: &PrivateContactRequest,
        _esk_seed: &[u8; 32],
        _platform_version: &PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        Err(private_documents_unsupported())
    }

    /// Seal an arbitrary private document entry in the signer.
    async fn seal_private_document_entry(
        &self,
        _sender_encryption_key_path: &DerivationPath,
        _request: &PrivateDocumentEntryRequest<'_>,
        _esk_seed: &[u8; 32],
        _platform_version: &PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        Err(PlatformWalletError::InvalidIdentityData(
            "sealing private document entries is not supported by this crypto provider".to_string(),
        ))
    }
}

fn private_documents_unsupported() -> PlatformWalletError {
    PlatformWalletError::InvalidIdentityData(
        "private contact requests are not supported by this crypto provider".to_string(),
    )
}

/// Result of [`ContactCryptoProvider::contact_info_seal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactInfoSealed {
    /// `encToUserId` ciphertext (AES-256-ECB of the 32-byte contact id).
    pub enc_to_user_id: [u8; 32],
    /// `privateData` ciphertext (`iv ‖ AES-256-CBC`).
    pub private_data: Vec<u8>,
}

/// Result of [`ContactCryptoProvider::contact_info_open`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactInfoOpened {
    /// Recovered 32-byte contact id (`toUserId`).
    pub contact_id: [u8; 32],
    /// Recovered `privateData` plaintext.
    pub private_data: Vec<u8>,
}

/// Seed-backed test [`ContactCryptoProvider`] deriving via `key_wallet` at the
/// exact Rust-built paths the production signer receives.
#[cfg(test)]
pub(crate) struct SeedCryptoProvider {
    wallet: Wallet,
    /// Number of `scan_private_document_pages` derivations performed.
    pub(crate) scan_key_derivations: AtomicUsize,
    /// Number of `extended_public_keys` batch calls answered.
    pub(crate) public_key_batches: AtomicUsize,
}

#[cfg(test)]
impl SeedCryptoProvider {
    pub(crate) fn from_seed(seed: [u8; 64], network: Network) -> Self {
        Self {
            wallet: Wallet::from_seed_bytes(seed, network, WalletAccountCreationOptions::None)
                .expect("test seed wallet"),
            scan_key_derivations: AtomicUsize::new(0),
            public_key_batches: AtomicUsize::new(0),
        }
    }

    fn derive_xprv(
        &self,
        path: &DerivationPath,
        ctx: &str,
    ) -> Result<key_wallet::bip32::ExtendedPrivKey, PlatformWalletError> {
        self.wallet
            .derive_extended_private_key(path)
            .map_err(|e| PlatformWalletError::InvalidIdentityData(format!("test {ctx}: {e}")))
    }

    fn secret_key_at(
        &self,
        path: &DerivationPath,
    ) -> Result<secp256k1::SecretKey, PlatformWalletError> {
        let xprv = self.derive_xprv(path, "derive")?;
        secp256k1::SecretKey::from_secret_bytes(*xprv.private_key.to_bytes())
            .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
    }

    fn contact_info_child(
        &self,
        root_path: &DerivationPath,
        derivation_index: u32,
        enc: bool,
    ) -> Result<[u8; 32], PlatformWalletError> {
        let feature = if enc {
            ENC_TO_USER_ID_CHILD
        } else {
            PRIVATE_DATA_CHILD
        };
        let path = root_path.clone().extend([
            ChildIndex::new(feature)
                .map(ChildNumber::Hardened)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "test contactInfo feature: {e}"
                    ))
                })?,
            ChildIndex::new(derivation_index)
                .map(ChildNumber::Hardened)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!("test contactInfo index: {e}"))
                })?,
        ]);
        Ok(*self
            .derive_xprv(&path, "contactInfo derive")?
            .private_key
            .to_bytes())
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl ContactCryptoProvider for SeedCryptoProvider {
    async fn receiving_xpub(
        &self,
        path: &DerivationPath,
    ) -> Result<ExtendedPubKey, PlatformWalletError> {
        self.wallet.derive_extended_public_key(path).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!("test receiving_xpub: {e}"))
        })
    }

    async fn extended_public_keys(
        &self,
        paths: &[DerivationPath],
    ) -> Result<Vec<ExtendedPubKey>, PlatformWalletError> {
        self.public_key_batches.fetch_add(1, Ordering::SeqCst);
        paths
            .iter()
            .map(|path| {
                self.wallet.derive_extended_public_key(path).map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "test extended_public_keys: {e}"
                    ))
                })
            })
            .collect()
    }

    async fn ecdh_shared_secret(
        &self,
        path: &DerivationPath,
        peer: &secp256k1::PublicKey,
    ) -> Result<Zeroizing<[u8; 32]>, PlatformWalletError> {
        let sk = self.secret_key_at(path)?;
        Ok(Zeroizing::new(platform_encryption::derive_shared_key_ecdh(
            &sk, peer,
        )))
    }

    async fn export_auto_accept_private_key(
        &self,
        path: &DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        let xprv = self.derive_xprv(path, "export auto-accept")?;
        EcdsaSecretKey::from_bytes(&xprv.private_key.to_bytes())
            .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
    }

    async fn export_invitation_private_key(
        &self,
        path: &DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        let xprv = self.derive_xprv(path, "export invitation")?;
        EcdsaSecretKey::from_bytes(&xprv.private_key.to_bytes())
            .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
    }

    async fn account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_index: u32,
        version: u32,
    ) -> Result<u32, PlatformWalletError> {
        let xprv = self.derive_xprv(path, "accountRef derive")?;
        Ok(platform_encryption::calculate_account_reference(
            &xprv.private_key.to_bytes(),
            compact_xpub,
            account_index,
            version,
        ))
    }

    async fn unmask_account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_reference: u32,
    ) -> Result<(u32, u32), PlatformWalletError> {
        let xprv = self.derive_xprv(path, "unmask derive")?;
        Ok(platform_encryption::unmask_account_reference(
            account_reference,
            &xprv.private_key.to_bytes(),
            compact_xpub,
        ))
    }

    async fn contact_info_seal(
        &self,
        root_path: &DerivationPath,
        derivation_index: u32,
        contact_id: &[u8; 32],
        private_data_plaintext: &[u8],
        private_data_iv: &[u8; 16],
    ) -> Result<ContactInfoSealed, PlatformWalletError> {
        let enc_key = self.contact_info_child(root_path, derivation_index, true)?;
        let priv_key = self.contact_info_child(root_path, derivation_index, false)?;
        Ok(ContactInfoSealed {
            enc_to_user_id: platform_encryption::encrypt_enc_to_user_id(&enc_key, contact_id),
            private_data: platform_encryption::encrypt_private_data(
                &priv_key,
                private_data_iv,
                private_data_plaintext,
            ),
        })
    }

    async fn contact_info_open(
        &self,
        root_path: &DerivationPath,
        derivation_index: u32,
        enc_to_user_id: &[u8; 32],
        private_data_blob: &[u8],
    ) -> Result<ContactInfoOpened, PlatformWalletError> {
        let enc_key = self.contact_info_child(root_path, derivation_index, true)?;
        let priv_key = self.contact_info_child(root_path, derivation_index, false)?;
        let private_data = platform_encryption::decrypt_private_data(&priv_key, private_data_blob)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!("test contactInfo decrypt: {e}"))
            })?;
        Ok(ContactInfoOpened {
            contact_id: platform_encryption::decrypt_enc_to_user_id(&enc_key, enc_to_user_id),
            private_data,
        })
    }

    async fn scan_private_document_page(
        &self,
        keys: &PrivateDocumentKeyPaths,
        data_contract_id: Identifier,
        document_type_name: &str,
        start_position: u64,
        page: &PrivateDocumentEntries,
    ) -> Result<PrivateDocumentScan, PlatformWalletError> {
        self.scan_private_document_pages(
            keys,
            data_contract_id,
            document_type_name,
            &[(start_position, page)],
        )
        .await?
        .pop()
        .ok_or_else(|| PlatformWalletError::InvalidIdentityData("no scan".to_string()))
    }

    async fn scan_private_document_pages(
        &self,
        keys: &PrivateDocumentKeyPaths,
        data_contract_id: Identifier,
        document_type_name: &str,
        pages: &[(u64, &PrivateDocumentEntries)],
    ) -> Result<Vec<PrivateDocumentScan>, PlatformWalletError> {
        self.scan_key_derivations.fetch_add(1, Ordering::SeqCst);
        let keys = keys.scan_keys(|path| self.secret_key_at(path))?;
        let target = platform_encryption::PrivateDocumentTarget {
            contract_id: data_contract_id.to_buffer(),
            document_type_name,
        };
        Ok(pages
            .iter()
            .map(|(start_position, page)| keys.scan_page(&target, *start_position, page))
            .collect())
    }

    async fn seal_private_contact_request(
        &self,
        sender_encryption_key_path: &DerivationPath,
        dashpay_contract: &DataContract,
        sender: &Identity,
        sender_encryption_key_id: KeyID,
        signing_key_id: KeyID,
        signature: &[u8; 65],
        recipient: &Identity,
        recipient_key_id: KeyID,
        request: &PrivateContactRequest,
        esk_seed: &[u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        let mut encryption_secret_key = self.secret_key_at(sender_encryption_key_path)?;
        let sealed = dash_sdk::platform::dashpay::seal_private_contact_request(
            dashpay_contract,
            &dash_sdk::platform::dashpay::PrivateContactRequestSender {
                identity: sender,
                encryption_key_id: sender_encryption_key_id,
                encryption_secret_key: &encryption_secret_key,
                signing_key_id,
                signature,
            },
            recipient,
            recipient_key_id,
            request,
            esk_seed,
            platform_version,
        );
        encryption_secret_key.non_secure_erase();
        Ok(sealed?)
    }

    async fn seal_private_document_entry(
        &self,
        sender_encryption_key_path: &DerivationPath,
        request: &PrivateDocumentEntryRequest<'_>,
        esk_seed: &[u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        let mut encryption_secret_key = self.secret_key_at(sender_encryption_key_path)?;
        let sealed =
            seal_private_document(request, &encryption_secret_key, esk_seed, platform_version);
        encryption_secret_key.non_secure_erase();
        Ok(sealed?)
    }
}
