//! Keeps a spend from leaving a wallet that was removed while the spend was signed.

use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use dpp::address_funds::{AddressWitness, PlatformAddress};
use dpp::identity::signer::Signer;
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;
use tokio::sync::OwnedRwLockReadGuard;

use crate::wallet::platform_addresses::wallet::NotRegistered;
use crate::wallet::platform_addresses::PlatformAddressWallet;

enum Gate {
    /// Nothing is signed, or a signature is being made: the wallet can be removed.
    Open,
    /// Signed, and the wallet cannot be removed until this is dropped.
    Held {
        _guard: Option<OwnedRwLockReadGuard<()>>,
    },
    /// Signed after the wallet was removed or registered again: nothing goes out.
    Removed,
}

/// An address signer that hands a signature out only while `wallet` is registered, and keeps the
/// wallet from being removed from then on, until the signer is dropped.
///
/// The SDK sends a transition right after its last signature, so a spend signed through this is
/// sent, and its proof recorded, by the registered wallet only, as long as the signer outlives
/// both. The wallet's payment guard is released before `signer` is asked again: a removal never
/// waits for the host to sign.
pub(super) struct RegisteredSigner<'a, S> {
    signer: &'a S,
    wallet: &'a PlatformAddressWallet,
    gate: Mutex<Gate>,
}

impl<'a, S> RegisteredSigner<'a, S> {
    pub(super) fn new(signer: &'a S, wallet: &'a PlatformAddressWallet) -> Self {
        Self {
            signer,
            wallet,
            gate: Mutex::new(Gate::Open),
        }
    }

    fn gate(&self) -> MutexGuard<'_, Gate> {
        self.gate.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a signature was withheld because the wallet was removed: nothing was sent then.
    pub(super) fn removed(&self) -> bool {
        matches!(*self.gate(), Gate::Removed)
    }

    fn release(&self) {
        *self.gate() = Gate::Open;
    }

    async fn hold(&self) -> Result<(), ProtocolError> {
        match self.wallet.guard_registered().await {
            Ok(guard) => {
                *self.gate() = Gate::Held { _guard: guard };
                Ok(())
            }
            Err(NotRegistered) => {
                *self.gate() = Gate::Removed;
                Err(ProtocolError::Generic(
                    "the wallet was removed while the spend was signed: nothing is sent"
                        .to_string(),
                ))
            }
        }
    }
}

impl<S> fmt::Debug for RegisteredSigner<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RegisteredSigner")
    }
}

#[async_trait]
impl<S: Signer<PlatformAddress>> Signer<PlatformAddress> for RegisteredSigner<'_, S> {
    async fn sign(&self, key: &PlatformAddress, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.release();
        let signature = self.signer.sign(key, data).await?;
        self.hold().await?;
        Ok(signature)
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.release();
        let witness = self.signer.sign_create_witness(key, data).await?;
        self.hold().await?;
        Ok(witness)
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        self.signer.can_sign_with(key)
    }
}
