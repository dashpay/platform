use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::signer::Signer;
use crate::identity::IdentityPublicKey;
use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::ProtocolError;

impl IdentityPublicKeyInCreation {
    pub(super) async fn from_public_key_signed_external_v0<S: Signer<IdentityPublicKey>>(
        public_key: IdentityPublicKey,
        state_transition_bytes: &[u8],
        signer: &S,
    ) -> Result<Self, ProtocolError> {
        Self::refuse_disabled(&public_key)?;
        let mut public_key_with_witness: Self = public_key.clone().into();
        // Only a key of a unique type is registered with a proof of possession: it signs, and
        // it belongs to one identity. A hash key is registered without one on purpose, and an
        // ML-KEM key cannot sign. `from_public_key_signed_with_private_key` follows the same
        // rule.
        if public_key.key_type().is_unique_key_type() {
            public_key_with_witness
                .set_signature(signer.sign(&public_key, state_transition_bytes).await?);
        }
        // dbg!(format!("signed signature {} data {} public key {}",hex::encode(public_key_with_witness.signature.as_slice()),  hex::encode(data), hex::encode(public_key.data.as_slice())));
        Ok(public_key_with_witness)
    }
}
