//! Whether the signer of an asset lock's key has signed a submission.

use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaSignature};
use dashcore::Transaction;
use key_wallet::bip32::DerivationPath;
use key_wallet::signer::{Signer, SignerMethod};
use key_wallet::Utxo;

/// The signer of an asset lock's key, recording whether it returned a signature.
///
/// Every transition an asset lock funds carries the signature of the lock's key, made last. While
/// none was returned, no such transition is complete, so none was sent: a host that refused a
/// signature (its key store was locked again while the lock was confirming) has sent nothing.
///
/// Made for one submission and its retries. The signer also signs the lock's own Core transaction;
/// that one must not go through this wrapper.
pub(crate) struct LockSignatures<'a, S> {
    signer: &'a S,
    returned: AtomicBool,
}

impl<'a, S> LockSignatures<'a, S> {
    pub(crate) fn new(signer: &'a S) -> Self {
        Self {
            signer,
            returned: AtomicBool::new(false),
        }
    }

    /// Whether the signer returned a signature, in any attempt.
    pub(crate) fn returned_any(&self) -> bool {
        self.returned.load(Ordering::Relaxed)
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
        self.returned.store(true, Ordering::Relaxed);
        Ok(signature)
    }

    async fn approve_inputs(&self, tx: &Transaction, inputs: &[Utxo]) -> Result<(), Self::Error> {
        self.signer.approve_inputs(tx, inputs).await
    }

    async fn public_key(&self, path: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
        self.signer.public_key(path).await
    }
}
