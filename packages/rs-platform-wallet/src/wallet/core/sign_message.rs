//! Classic Dash signed-message production (`verifymessage` / dashj compatible).
//!
//! Computes `dashcore::sign_message::signed_msg_hash` (`"\x19DarkCoin Signed Message:\n"`),
//! signs via plain ECDSA (`SignerMethod::Digest`), and finds the BIP-137 recovery id
//! by trial over `0..=3` so any signer backend supports signed messages.

use std::str::FromStr;

use dashcore::address::Payload;
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaRecSignature};
use dashcore::sign_message::{self, signed_msg_hash};
use dashcore::{Address as DashAddress, AddressType, PublicKey as DashPublicKey};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::{Signer, SignerMethod};
use key_wallet::ManagedAccountType;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use crate::wallet::core::CoreWallet;

const RECOVERY_IDS: [u8; 4] = [0, 1, 2, 3];

/// Funding accounts whose keys this wallet can sign for: everything except
/// watch-only `DashpayExternalAccount`s (contact-owned).
pub(crate) fn is_signable_funding_account(managed_type: &ManagedAccountType) -> bool {
    !matches!(
        managed_type,
        ManagedAccountType::DashpayExternalAccount { .. }
    )
}

impl<B: TransactionBroadcaster + ?Sized> CoreWallet<B> {
    /// Sign `message` verbatim with the private key behind one of this wallet's
    /// derived P2PKH addresses (on a signable funds account) and return the
    /// base64 65-byte recoverable signature.
    ///
    /// Requires `signer.supports(SignerMethod::Digest)`. Signer errors prefixed
    /// at position 0 with `SIGNER_KEY_UNAVAILABLE_PREFIX` map to
    /// [`PlatformWalletError::MessageSigningKeyUnavailable`].
    pub async fn sign_message<S: Signer>(
        &self,
        address: &str,
        message: &str,
        signer: &S,
    ) -> Result<String, PlatformWalletError> {
        // Resolve the leaf derivation path under a brief read lock before awaiting the signer.
        let (target, path) = {
            let wm = self.wallet_manager.read().await;
            let (_, info) = wm
                .get_wallet_and_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let network = info.core_wallet.network();

            let parsed = DashAddress::from_str(address).map_err(|e| {
                PlatformWalletError::MessageSigningAddressInvalid {
                    address: address.to_string(),
                    reason: format!("not a valid Dash address: {e}"),
                }
            })?;
            let target = parsed.require_network(network).map_err(|e| {
                PlatformWalletError::MessageSigningAddressInvalid {
                    address: address.to_string(),
                    reason: format!("encoded for another network than {network:?}: {e}"),
                }
            })?;
            if target.address_type() != Some(AddressType::P2pkh) {
                return Err(PlatformWalletError::MessageSigningAddressInvalid {
                    address: address.to_string(),
                    reason: format!(
                        "signed messages verify by recovering a public key and comparing its \
                         PubkeyHash, so only P2PKH addresses can sign; this is {:?}",
                        target.address_type()
                    ),
                });
            }

            // Address lookup only — no UTXO selection or cross-account linkage.
            let path = info
                .core_wallet
                .accounts
                .all_funding_accounts()
                .into_iter()
                .filter(|acc| is_signable_funding_account(acc.managed_account_type()))
                .find_map(|acc| acc.address_derivation_path(&target))
                .ok_or_else(|| PlatformWalletError::MessageSigningKeyUnavailable {
                    address: target.to_string(),
                })?;

            (target, path)
        };

        if !signer.supports(SignerMethod::Digest) {
            return Err(PlatformWalletError::MessageSigningFailed {
                address: target.to_string(),
                reason: format!(
                    "signer backend cannot sign message digests: it advertises {:?}, but a \
                     classic signed message requires {:?}",
                    signer.supported_methods(),
                    SignerMethod::Digest,
                ),
            });
        }

        let hash = signed_msg_hash(message);
        let (signature, public_key) = signer
            .sign_ecdsa(&path, hash.to_byte_array())
            .await
            .map_err(|e| {
                let rendered = e.to_string();
                if rendered.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX) {
                    PlatformWalletError::MessageSigningKeyUnavailable {
                        address: target.to_string(),
                    }
                } else {
                    PlatformWalletError::MessageSigningFailed {
                        address: target.to_string(),
                        reason: format!("signer rejected the digest at {path}: {rendered}"),
                    }
                }
            })?;

        let dash_public_key = DashPublicKey {
            inner: public_key,
            compressed: true,
        };
        if *target.payload() != Payload::p2pkh(&dash_public_key) {
            return Err(PlatformWalletError::MessageSigningFailed {
                address: target.to_string(),
                reason: format!(
                    "the key at {path} does not own this address — its public key hashes to a \
                     different P2PKH payload"
                ),
            });
        }

        let recoverable = RECOVERY_IDS
            .into_iter()
            .filter_map(|id| EcdsaRecSignature::from_parts(signature, id, true).ok())
            .find(|candidate| {
                EcdsaPublicKey::recover(hash.as_byte_array(), candidate)
                    .is_ok_and(|recovered| recovered == public_key)
            })
            .ok_or_else(|| PlatformWalletError::MessageSigningFailed {
                address: target.to_string(),
                reason: "no recovery id in 0..=3 recovers the signing public key".to_string(),
            })?;

        Ok(sign_message::to_base64(recoverable))
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;
    use std::sync::Arc;

    use async_trait::async_trait;
    use dashcore::crypto::ecdsa::{EcdsaPublicKey as PublicKey, EcdsaSignature};
    use dashcore::sign_message::{self, signed_msg_hash};
    use dashcore::{Address as DashAddress, Network};
    use key_wallet::signer::{Signer, SignerMethod, TransactionCategory};
    use key_wallet::DerivationPath;

    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::test_support::doubles::ScriptedBroadcaster;
    use crate::test_support::{
        mnemonic_wallet_manager, WalletSigner, MESSAGE_SIGNING_TEST_MNEMONIC,
    };
    use crate::wallet::core::test_helpers::core_wallet;
    use crate::wallet::core::{CoreWallet, WalletGeneration};
    use crate::PlatformWalletError;

    const MESSAGE: &str = "hello";

    async fn mnemonic_core() -> (CoreWallet<ScriptedBroadcaster>, WalletSigner, DashAddress) {
        let (wm, wallet_id, signer, address) =
            mnemonic_wallet_manager(MESSAGE_SIGNING_TEST_MNEMONIC).await;
        let core = core_wallet(
            wm,
            wallet_id,
            Arc::new(ScriptedBroadcaster::rejecting("unused")),
            Arc::new(WalletGeneration::new()),
        );
        (core, signer, address)
    }

    fn verifies_for(signature_base64: &str, address: &DashAddress, message: &str) -> bool {
        sign_message::is_signed_by_address(
            &sign_message::from_base64(signature_base64).expect("valid 65-byte base64 signature"),
            address,
            signed_msg_hash(message),
        )
        .expect("P2PKH verification")
    }

    struct StubSigner {
        methods: &'static [SignerMethod],
        error: Option<String>,
    }

    #[async_trait]
    impl Signer for StubSigner {
        type Error = String;

        fn supported_methods(&self) -> &[SignerMethod] {
            self.methods
        }

        async fn sign_ecdsa(
            &self,
            _path: &DerivationPath,
            _sighash: [u8; 32],
        ) -> Result<(EcdsaSignature, PublicKey), Self::Error> {
            match &self.error {
                Some(err) => Err(err.clone()),
                None => panic!("sign_ecdsa must not be reached when Digest is unadvertised"),
            }
        }

        async fn public_key(&self, _path: &DerivationPath) -> Result<PublicKey, Self::Error> {
            panic!("public_key is not part of the signed-message path");
        }
    }

    #[test]
    fn dashj_vector_verifies() {
        let address = DashAddress::from_str("Xt5QmmzX2LaMgt81dcXGHhdf8pAhaVJKUW")
            .expect("valid mainnet P2PKH address")
            .require_network(Network::Mainnet)
            .expect("mainnet address");
        assert!(verifies_for(
            "HPygR8+G/HJ0kSp0azMeW6bvzd1tGg0Nx1mCJ/ls5Yh2Z1WgA10Nc/yPbVYU4HbF8Z98vvXFC8iqGTGsdDgqfe4=",
            &address,
            MESSAGE,
        ));
    }

    #[tokio::test]
    async fn should_sign_empty_and_golden_messages_deterministically() {
        let (core, signer, address) = mnemonic_core().await;
        assert_eq!(address.to_string(), "yRd4FhXfVGHXpsuZXPNkMrfD9GVj46pnjt");

        let empty_sig = core
            .sign_message(&address.to_string(), "", &signer)
            .await
            .expect("empty message is signable");
        assert!(verifies_for(&empty_sig, &address, ""));

        let sig = core
            .sign_message(&address.to_string(), MESSAGE, &signer)
            .await
            .expect("derived receive address is signable");
        assert!(verifies_for(&sig, &address, MESSAGE));
        assert_eq!(
            sig,
            "HzW1qnS7pYhopcbz1ZbiQY+axMMDQ2cMXBjey37IQS15OOluF6l/rfEre7Bl8AzUOwYdANkLYRelpKJmIH4kfZM="
        );
    }

    #[tokio::test]
    async fn should_reject_unowned_and_wrong_network_addresses() {
        let (core, signer, _) = mnemonic_core().await;
        let (_, _, _, foreign) = mnemonic_wallet_manager(
            "legal winner thank year wave sausage worth useful legal winner thank yellow",
        )
        .await;

        assert!(matches!(
            core.sign_message(&foreign.to_string(), MESSAGE, &signer).await,
            Err(PlatformWalletError::MessageSigningKeyUnavailable { address })
                if address == foreign.to_string()
        ));

        match core
            .sign_message("Xt5QmmzX2LaMgt81dcXGHhdf8pAhaVJKUW", MESSAGE, &signer)
            .await
        {
            Err(PlatformWalletError::MessageSigningAddressInvalid { reason, .. }) => {
                assert!(reason.contains("another network"), "{reason:?}");
            }
            other => panic!("expected MessageSigningAddressInvalid, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn should_classify_signer_capabilities_and_key_unavailable_prefix() {
        let (core, _, address) = mnemonic_core().await;
        let addr_str = address.to_string();

        // Unadvertised Digest method is refused before calling sign_ecdsa.
        const TX_ONLY: &[SignerMethod] =
            &[SignerMethod::Transaction(TransactionCategory::Classical)];
        const DIGEST: &[SignerMethod] = &[SignerMethod::Digest];

        let tx_only = StubSigner {
            methods: TX_ONLY,
            error: None,
        };
        match core.sign_message(&addr_str, MESSAGE, &tx_only).await {
            Err(PlatformWalletError::MessageSigningFailed { address: r, reason }) => {
                assert_eq!(r, addr_str);
                assert!(reason.contains("cannot sign message digests"), "{reason:?}");
            }
            other => panic!("expected MessageSigningFailed, got {other:?}"),
        }

        // Prefix at position 0 promotes to MessageSigningKeyUnavailable.
        let missing = StubSigner {
            methods: DIGEST,
            error: Some(format!("{SIGNER_KEY_UNAVAILABLE_PREFIX}no private key")),
        };
        assert!(matches!(
            core.sign_message(&addr_str, MESSAGE, &missing).await,
            Err(PlatformWalletError::MessageSigningKeyUnavailable { address: r }) if r == addr_str
        ));

        // Mid-string mention stays MessageSigningFailed.
        let mid_string = StubSigner {
            methods: DIGEST,
            error: Some(format!("remote: {SIGNER_KEY_UNAVAILABLE_PREFIX}oops")),
        };
        match core.sign_message(&addr_str, MESSAGE, &mid_string).await {
            Err(PlatformWalletError::MessageSigningFailed { reason, .. }) => {
                assert!(reason.contains(SIGNER_KEY_UNAVAILABLE_PREFIX), "{reason:?}");
            }
            other => panic!("expected MessageSigningFailed, got {other:?}"),
        }
    }
}
