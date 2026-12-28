//! Whether a submission funded by an asset lock was signed with the lock's key.

use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaSignature};
use dashcore::Transaction;
use key_wallet::bip32::DerivationPath;
use key_wallet::signer::{Signer, SignerMethod};
use key_wallet::Utxo;

/// The signer of an asset lock's key, counting the signatures it returned.
///
/// Every transition an asset lock funds carries the signature of the lock's key, made last. While
/// none was returned, no such transition is complete, so none was sent: a host that refused a
/// signature (its key store was locked again while the lock was confirming) has sent nothing.
///
/// Made for one submission and its retries
/// ([`submit_with_chain_lock_fallback`](super::manager::AssetLockManager::submit_with_chain_lock_fallback)).
/// The signer also signs the lock's own Core transaction, which does not go through this wrapper.
pub(crate) struct LockSignatures<'a, S> {
    signer: &'a S,
    in_use: AtomicUsize,
}

impl<'a, S> LockSignatures<'a, S> {
    pub(crate) fn new(signer: &'a S) -> Self {
        Self {
            signer,
            in_use: AtomicUsize::new(0),
        }
    }

    /// Whether the signer returned a signature that was not thrown away again, in any attempt.
    pub(crate) fn may_have_been_sent(&self) -> bool {
        self.in_use.load(Ordering::Relaxed) > 0
    }

    /// The transition the last signature completed was thrown away without being sent. The
    /// signatures of earlier attempts still count.
    #[cfg(feature = "shielded")]
    pub(crate) fn last_was_thrown_away(&self) {
        let _ = self
            .in_use
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                count.checked_sub(1)
            });
    }
}

#[async_trait]
impl<S: Signer> Signer for LockSignatures<'_, S> {
    type Error = S::Error;

    fn supported_methods(&self) -> &[SignerMethod] {
        self.signer.supported_methods()
    }

    async fn sign_ecdsa(
        &self,
        path: &DerivationPath,
        sighash: [u8; 32],
    ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
        let signature = self.signer.sign_ecdsa(path, sighash).await?;
        self.in_use.fetch_add(1, Ordering::Relaxed);
        Ok(signature)
    }

    async fn approve_inputs(&self, tx: &Transaction, inputs: &[Utxo]) -> Result<(), Self::Error> {
        self.signer.approve_inputs(tx, inputs).await
    }

    async fn public_key(&self, path: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
        self.signer.public_key(path).await
    }
}
