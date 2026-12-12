use super::IdentityWallet;
use crate::broadcaster::TransactionBroadcaster;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::BinaryData;

enum SigningGate {
    /// The host has not signed yet: no gate is held.
    Unsigned,
    /// Signed, and the wallet generation's lifecycle gate is held from then
    /// on, until the send ends: kept for its drop.
    Gated {
        _gate: tokio::sync::OwnedRwLockReadGuard<()>,
    },
    /// Signed after the wallet was removed or replaced: nothing goes out.
    Removed,
}

/// The host's signer for a contact request send (and a key limits update, and the
/// DPNS name writes),
/// taking the wallet generation's lifecycle gate once a signature returns and
/// before it can leave: the SDK broadcasts right after signing, so the
/// broadcast and the send's bookkeeping run under the gate, while the host's
/// signing prompt does not. A signature made after the wallet was removed, or
/// re-created under its id, is refused, so nothing is published.
pub(super) struct GatedSigner<'a, S: ?Sized, B: TransactionBroadcaster + ?Sized> {
    signer: &'a S,
    wallet: &'a IdentityWallet<B>,
    gate: std::sync::Mutex<SigningGate>,
}

impl<'a, S: ?Sized, B: TransactionBroadcaster + ?Sized> GatedSigner<'a, S, B> {
    pub(super) fn new(signer: &'a S, wallet: &'a IdentityWallet<B>) -> Self {
        Self {
            signer,
            wallet,
            gate: std::sync::Mutex::new(SigningGate::Unsigned),
        }
    }

    fn gate(&self) -> std::sync::MutexGuard<'_, SigningGate> {
        self.gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn removed(&self) -> bool {
        matches!(*self.gate(), SigningGate::Removed)
    }

    async fn hold_gate_after_signing(&self) -> Result<(), dpp::ProtocolError> {
        if matches!(*self.gate(), SigningGate::Gated { .. }) {
            return Ok(());
        }
        let guard = self.wallet.core.generation().payment_guard_owned().await;
        if self.wallet.core.is_current_generation().await {
            *self.gate() = SigningGate::Gated { _gate: guard };
            Ok(())
        } else {
            *self.gate() = SigningGate::Removed;
            Err(dpp::ProtocolError::Generic(
                "the wallet was removed while the host signed: nothing is sent".to_string(),
            ))
        }
    }
}

impl<S: ?Sized, B: TransactionBroadcaster + ?Sized> std::fmt::Debug for GatedSigner<'_, S, B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GatedSigner")
    }
}

#[async_trait::async_trait]
impl<S, B> Signer<IdentityPublicKey> for GatedSigner<'_, S, B>
where
    S: Signer<IdentityPublicKey> + ?Sized + Send + Sync,
    B: TransactionBroadcaster + ?Sized + Send + Sync,
{
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, dpp::ProtocolError> {
        let signature = self.signer.sign(key, data).await?;
        self.hold_gate_after_signing().await?;
        Ok(signature)
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
        let witness = self.signer.sign_create_witness(key, data).await?;
        self.hold_gate_after_signing().await?;
        Ok(witness)
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.signer.can_sign_with(key)
    }
}
