use super::*;
use dash_sdk::platform::dashpay::{is_contact_code_key_path, is_older_contact_code_path};
use dash_sdk::platform::identity_keys::master_key_hash_of_type;
use dpp::identity::dashpay_address_roots::derive_dashpay_address_roots;
use key_wallet::Seed;

/// Test [`ContactCryptoProvider`] that derives from a resident test seed via `key_wallet` — the
/// seedless-test stand-in for the production Keychain signer. It derives at exactly the Rust-built
/// paths the production glue feeds, so a test wired through this provider exercises the same key
/// material the resident seed would have produced, with no resident seed on the wallet under test —
/// faithful, unlike the canned/stub providers used by the queue-mechanics drain tests.
pub(crate) struct SeedCryptoProvider {
    wallet: key_wallet::wallet::Wallet,
    /// The seed itself, for the post-quantum keys, which no extended key derives.
    seed: zeroize::Zeroizing<[u8; 64]>,
    pub(crate) scan_key_derivations: std::sync::atomic::AtomicUsize,
    pub(crate) public_key_batches: std::sync::atomic::AtomicUsize,
    /// A MASTER key type it cannot answer for, as when the key store fails for one read of several.
    pub(crate) unanswered_master_key: Option<KeyType>,
}

impl SeedCryptoProvider {
    pub(crate) fn from_seed(seed: [u8; 64], network: key_wallet::Network) -> Self {
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;
        use key_wallet::wallet::Wallet;
        Self {
            wallet: Wallet::from_seed(Seed::new(seed), network, WalletAccountCreationOptions::None)
                .unwrap(),
            seed: zeroize::Zeroizing::new(seed),
            scan_key_derivations: std::sync::atomic::AtomicUsize::new(0),
            public_key_batches: std::sync::atomic::AtomicUsize::new(0),
            unanswered_master_key: None,
        }
    }

    /// Refuses a path the production signer refuses for the call.
    fn refuse_unless(
        &self,
        takes_it: bool,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<(), PlatformWalletError> {
        takes_it.then_some(()).ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "the signer does not answer at {path}"
            ))
        })
    }

    /// The addresses a contact request gives, derived as the signer does. Each set is made once per
    /// test run, since that takes a while.
    pub(crate) fn address_roots(
        &self,
        account: u32,
        own_id: &Identifier,
        contact_id: &Identifier,
        version: u32,
    ) -> Result<[[u8; 32]; 16], PlatformWalletError> {
        type Request = ([u8; 64], key_wallet::Network, u32, [u8; 32], [u8; 32], u32);
        static DERIVED: std::sync::Mutex<BTreeMap<Request, [[u8; 32]; 16]>> =
            std::sync::Mutex::new(BTreeMap::new());
        let network = self.wallet.network;
        let (own, contact) = (own_id.to_buffer(), contact_id.to_buffer());
        let request = (*self.seed, network, account, own, contact, version);
        if let Some(roots) = DERIVED.lock().unwrap().get(&request) {
            return Ok(*roots);
        }
        let roots =
            derive_dashpay_address_roots(&self.seed, network, account, own_id, contact_id, version)
                .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))?;
        DERIVED.lock().unwrap().insert(request, roots);
        Ok(roots)
    }
}

#[async_trait::async_trait]
impl ContactCryptoProvider for SeedCryptoProvider {
    async fn receiving_xpub(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<key_wallet::bip32::ExtendedPubKey, PlatformWalletError> {
        self.wallet
            .derive_extended_public_key(path)
            .map_err(PlatformWalletError::identity_failure("test receiving_xpub"))
    }

    async fn extended_public_keys(
        &self,
        paths: &[key_wallet::bip32::DerivationPath],
    ) -> Result<Vec<key_wallet::bip32::ExtendedPubKey>, PlatformWalletError> {
        self.public_key_batches
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        paths
            .iter()
            .map(|path| {
                self.wallet.derive_extended_public_key(path).map_err(
                    PlatformWalletError::identity_failure("test extended_public_keys"),
                )
            })
            .collect()
    }

    async fn master_key_hash(
        &self,
        network: key_wallet::Network,
        key_type: KeyType,
        identity_index: u32,
    ) -> Result<[u8; 20], PlatformWalletError> {
        if self.unanswered_master_key == Some(key_type) {
            return Err(PlatformWalletError::WalletLocked);
        }
        master_key_hash_of_type(&self.seed, network, key_type, identity_index)
            .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
    }

    #[cfg(feature = "shielded")]
    async fn shielded_viewing_keys(
        &self,
        network: key_wallet::Network,
        accounts: &[u32],
    ) -> Result<Vec<[u8; 96]>, PlatformWalletError> {
        use crate::wallet::shielded::OrchardKeySet;
        accounts
            .iter()
            .map(|&account| {
                let keys = OrchardKeySet::from_seed(&self.seed[..], network, account)?;
                Ok(keys.viewing_keys().to_fvk_bytes())
            })
            .collect()
    }

    async fn ecdh_shared_secret(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        peer: &secp256k1::PublicKey,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
        let xprv = self
            .wallet
            .derive_extended_private_key(path)
            .map_err(PlatformWalletError::identity_failure("test ecdh derive"))?;
        Ok(zeroize::Zeroizing::new(
            platform_encryption::derive_shared_key_ecdh(
                &secp256k1::SecretKey::from_secret_bytes(*xprv.private_key.to_bytes())
                    .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))?,
                peer,
            ),
        ))
    }

    async fn export_auto_accept_private_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        self.refuse_unless(is_older_contact_code_path(self.wallet.network, path), path)?;
        let xprv = self.wallet.derive_extended_private_key(path).map_err(
            PlatformWalletError::identity_failure("test export auto-accept"),
        )?;
        EcdsaSecretKey::from_bytes(&xprv.private_key.to_bytes())
            .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
    }

    async fn auto_accept_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        owner_id: &Identifier,
    ) -> Result<AutoAcceptKey, PlatformWalletError> {
        self.refuse_unless(is_contact_code_key_path(self.wallet.network, path), path)?;
        let xprv = self.wallet.derive_extended_private_key(path).map_err(
            PlatformWalletError::identity_failure("test auto-accept key"),
        )?;
        Ok(AutoAcceptKey::derive(
            &xprv.private_key.to_bytes(),
            owner_id.as_bytes(),
        ))
    }

    async fn export_invitation_private_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        let xprv = self.wallet.derive_extended_private_key(path).map_err(
            PlatformWalletError::identity_failure("test export invitation"),
        )?;
        EcdsaSecretKey::from_bytes(&xprv.private_key.to_bytes())
            .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
    }

    async fn account_reference(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        compact_xpub: &[u8],
        account_index: u32,
        version: u32,
    ) -> Result<u32, PlatformWalletError> {
        let xprv = self.wallet.derive_extended_private_key(path).map_err(
            PlatformWalletError::identity_failure("test accountRef derive"),
        )?;
        Ok(platform_encryption::calculate_account_reference(
            &xprv.private_key.to_bytes(),
            compact_xpub,
            account_index,
            version,
        ))
    }

    async fn unmask_account_reference(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        compact_xpub: &[u8],
        account_reference: u32,
    ) -> Result<(u32, u32), PlatformWalletError> {
        let xprv = self
            .wallet
            .derive_extended_private_key(path)
            .map_err(PlatformWalletError::identity_failure("test unmask derive"))?;
        Ok(platform_encryption::unmask_account_reference(
            account_reference,
            &xprv.private_key.to_bytes(),
            compact_xpub,
        ))
    }

    async fn contact_info_seal(
        &self,
        root_path: &key_wallet::bip32::DerivationPath,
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
        root_path: &key_wallet::bip32::DerivationPath,
        derivation_index: u32,
        enc_to_user_id: &[u8; 32],
        private_data_blob: &[u8],
    ) -> Result<ContactInfoOpened, PlatformWalletError> {
        let enc_key = self.contact_info_child(root_path, derivation_index, true)?;
        let priv_key = self.contact_info_child(root_path, derivation_index, false)?;
        let private_data = platform_encryption::decrypt_private_data(&priv_key, private_data_blob)
            .map_err(PlatformWalletError::identity_failure(
                "test contactInfo decrypt",
            ))?;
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
        self.scan_key_derivations
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
        sender_encryption_key_path: &key_wallet::bip32::DerivationPath,
        dashpay_contract: &dpp::prelude::DataContract,
        sender: &Identity,
        sender_encryption_key_id: KeyID,
        signing_key_id: KeyID,
        signature: &[u8; 65],
        recipient: &Identity,
        recipient_key_id: KeyID,
        request: &PrivateContactRequest,
        esk_seed: &[u8; 32],
        platform_version: &dpp::version::PlatformVersion,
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
        sender_encryption_key_path: &key_wallet::bip32::DerivationPath,
        request: &PrivateDocumentEntryRequest<'_>,
        esk_seed: &[u8; 32],
        platform_version: &dpp::version::PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        let mut encryption_secret_key = self.secret_key_at(sender_encryption_key_path)?;
        let sealed =
            seal_private_document(request, &encryption_secret_key, esk_seed, platform_version);
        encryption_secret_key.non_secure_erase();
        Ok(sealed?)
    }
}

impl SeedCryptoProvider {
    fn secret_key_at(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<secp256k1::SecretKey, PlatformWalletError> {
        let xprv = self
            .wallet
            .derive_extended_private_key(path)
            .map_err(PlatformWalletError::identity_failure("test derive"))?;
        secp256k1::SecretKey::from_secret_bytes(*xprv.private_key.to_bytes())
            .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
    }
}

impl SeedCryptoProvider {
    fn contact_info_child(
        &self,
        root_path: &key_wallet::bip32::DerivationPath,
        derivation_index: u32,
        enc: bool,
    ) -> Result<[u8; 32], PlatformWalletError> {
        use crate::wallet::identity::crypto::contact_info::{
            ENC_TO_USER_ID_CHILD, PRIVATE_DATA_CHILD,
        };
        use key_wallet::bip32::ChildNumber;
        let feature = if enc {
            ENC_TO_USER_ID_CHILD
        } else {
            PRIVATE_DATA_CHILD
        };
        let path = root_path.clone().extend([
            ChildIndex::new(feature)
                .map(ChildNumber::Hardened)
                .map_err(PlatformWalletError::identity_failure(
                    "test contactInfo feature",
                ))?,
            ChildIndex::new(derivation_index)
                .map(ChildNumber::Hardened)
                .map_err(PlatformWalletError::identity_failure(
                    "test contactInfo index",
                ))?,
        ]);
        let xprv = self.wallet.derive_extended_private_key(&path).map_err(
            PlatformWalletError::identity_failure("test contactInfo derive"),
        )?;
        Ok(*xprv.private_key.to_bytes())
    }
}
