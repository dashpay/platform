use crate::data_contract::document_type::definition::encodes_to;
use crate::serialization::serialization_traits::refuse_left_over_bytes;
use crate::ProtocolError;
use bincode::{DecodeUntrusted, Encode};
use platform_serialization::{BincodeContext, PLATFORM_BINCODE_CONFIG};

/// What a signature over a value commits to, as a type of its own: the value with the fields
/// the signature does not cover left out.
///
/// `#[derive(PlatformSignable)]` generates one such type per signable type, `{Name}Signable`,
/// leaving out the fields marked `#[platform_signable(exclude_from_sig_hash)]`; its encoding is
/// what `Signable::signable_bytes` returns. A type that leaves out other fields, to be carried
/// next to what it leaves out rather than with it, implements this trait the same way and gets
/// the same decoding.
///
/// Every value of such a type has one encoding: [`Self::decode_signable_content_untrusted`]
/// accepts those bytes and no others, so two different byte strings never decode to the same
/// content.
pub trait SignableContent: Encode + DecodeUntrusted<BincodeContext> + Sized {
    /// The bytes this content is signed as: its encoding with the platform bincode
    /// configuration.
    fn signable_content_bytes(&self) -> Result<Vec<u8>, ProtocolError> {
        bincode::encode_to_vec(self, PLATFORM_BINCODE_CONFIG).map_err(|e| {
            ProtocolError::PlatformSerializationError(format!(
                "unable to serialize {}: {}",
                std::any::type_name::<Self>(),
                e
            ))
        })
    }

    /// Decodes content from bytes that arrived from outside this node.
    ///
    /// Runs bincode's untrusted decoder, which reserves nothing from a length prefix before
    /// the elements it announces have been read. Refuses bytes left over after the content,
    /// and refuses the bytes unless encoding what they decoded to gives them back byte for
    /// byte: the platform bincode configuration also reads an integer, a length or a variant
    /// index from a longer form than the one it writes, and such a form is not the content's
    /// encoding.
    ///
    /// Bounds that depend on the protocol version, such as the size of a state transition
    /// and the nesting of values, are the caller's to apply around this call.
    fn decode_signable_content_untrusted(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let (content, consumed) =
            bincode::decode_from_slice_untrusted::<Self, _>(bytes, PLATFORM_BINCODE_CONFIG)
                .map_err(|e| {
                    ProtocolError::PlatformDeserializationError(format!(
                        "unable to deserialize {}: {}",
                        std::any::type_name::<Self>(),
                        e
                    ))
                })?;
        refuse_left_over_bytes::<Self>(bytes.len(), consumed)?;
        if !encodes_to(&content, bytes) {
            return Err(ProtocolError::PlatformDeserializationError(format!(
                "unable to deserialize {}: its bytes are not the one encoding of what they \
                 decode to",
                std::any::type_name::<Self>()
            )));
        }
        Ok(content)
    }
}
