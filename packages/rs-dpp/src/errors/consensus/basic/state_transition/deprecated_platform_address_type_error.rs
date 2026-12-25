use crate::address_funds::PlatformAddress;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// A state transition credits a platform address of a type that may no longer receive credits:
/// from protocol version 16 a `P2pkh` or a `P2sh` address. An address of either type stays
/// spendable as an input, so its credits can move to a `P2pqkh` or a `P2pqsh` address.
#[derive(
    Error,
    Debug,
    Clone,
    PartialEq,
    Eq,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[error(
    "{} address {} may not receive credits from protocol version 16: send to a P2PQKH or P2PQSH address",
    .address.type_name(),
    hex::encode(.address.hash())
)]
#[platform_serialize(unversioned)]
pub struct DeprecatedPlatformAddressTypeError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    address: PlatformAddress,
}

impl DeprecatedPlatformAddressTypeError {
    pub fn new(address: PlatformAddress) -> Self {
        Self { address }
    }

    /// The credited address, whose type may not receive credits.
    pub fn address(&self) -> &PlatformAddress {
        &self.address
    }
}

impl From<DeprecatedPlatformAddressTypeError> for ConsensusError {
    fn from(err: DeprecatedPlatformAddressTypeError) -> Self {
        Self::BasicError(BasicError::DeprecatedPlatformAddressTypeError(err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serialization::{
        PlatformDeserializableUntrusted, PlatformSerializableWithPlatformVersion,
    };
    use platform_version::version::PlatformVersion;

    #[test]
    fn should_name_the_address_type_and_the_post_quantum_types_in_its_message() {
        let p2pkh = DeprecatedPlatformAddressTypeError::new(PlatformAddress::P2pkh([0xab; 20]));
        assert_eq!(
            p2pkh.to_string(),
            format!(
                "P2PKH address {} may not receive credits from protocol version 16: send to a \
                 P2PQKH or P2PQSH address",
                "ab".repeat(20)
            )
        );

        let p2sh = DeprecatedPlatformAddressTypeError::new(PlatformAddress::P2sh([0xcd; 20]));
        assert!(p2sh.to_string().starts_with(&format!(
            "P2SH address {} may not receive credits",
            "cd".repeat(20)
        )));
    }

    #[test]
    fn should_round_trip_through_the_consensus_error_encoding() {
        let error: ConsensusError =
            DeprecatedPlatformAddressTypeError::new(PlatformAddress::P2sh([7; 20])).into();
        let bytes = error
            .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
            .expect("expected to serialize");
        let decoded = ConsensusError::deserialize_from_bytes_untrusted(&bytes)
            .expect("expected to deserialize");
        assert_eq!(decoded, error);
    }
}
