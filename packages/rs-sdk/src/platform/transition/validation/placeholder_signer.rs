use dpp::address_funds::AddressWitness;
use dpp::identity::signer::Signer;
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;

/// A nonce for checking a single write before its nonce is reserved.
pub const PLACEHOLDER_NONCE: u64 = 1;
/// A valid private key for local asset lock construction only.
pub const PLACEHOLDER_ASSET_LOCK_KEY: [u8; 32] = [1; 32];

/// Supplies signature-shaped bytes without asking the held signer to sign.
#[derive(Debug)]
pub struct PlaceholderSigner<'a, S: ?Sized>(pub &'a S);

#[async_trait::async_trait]
impl<K, S> Signer<K> for PlaceholderSigner<'_, S>
where
    K: Send + Sync,
    S: Signer<K> + ?Sized,
{
    async fn sign(&self, _: &K, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(vec![0; 65].into())
    }
    async fn sign_create_witness(&self, _: &K, _: &[u8]) -> Result<AddressWitness, ProtocolError> {
        Ok(AddressWitness::P2pkh {
            signature: vec![0; AddressWitness::P2PKH_SIGNATURE_SIZE].into(),
        })
    }
    fn can_sign_with(&self, key: &K) -> bool {
        self.0.can_sign_with(key)
    }
}
