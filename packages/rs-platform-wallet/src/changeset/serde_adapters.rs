//! `serde::with` adapters for upstream types without `Serialize`/`Deserialize`.

use dash_sdk::platform::address_sync::AddressFunds;
use dpp::balances::credits::Credits;
use dpp::prelude::AddressNonce;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Serializes `BTreeMap<(Identifier, Identifier), [u8; 43]>` as a sequence of
/// `(owner, contact, bytes)` tuples, validating the 43-byte length on decode.
pub mod private_shielded_addresses {
    use std::collections::BTreeMap;

    use dpp::prelude::Identifier;
    use serde::de::Error as _;

    use super::*;

    type Addresses = BTreeMap<(Identifier, Identifier), [u8; 43]>;

    pub fn serialize<S: Serializer>(
        addresses: &Addresses,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(
            addresses
                .iter()
                .map(|((owner, contact), address)| (owner, contact, address.as_slice())),
        )
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Addresses, D::Error> {
        Vec::<(Identifier, Identifier, Vec<u8>)>::deserialize(deserializer)?
            .into_iter()
            .map(|(owner, contact, address)| {
                let address: [u8; 43] = address.as_slice().try_into().map_err(|_| {
                    D::Error::custom(format!(
                        "a private shielded address is 43 bytes, not {}",
                        address.len()
                    ))
                })?;
                Ok(((owner, contact), address))
            })
            .collect()
    }
}

/// Stable `u8`-tag adapter for `AssetLockFundingType`.
pub mod asset_lock_funding_type {
    use super::*;

    pub fn serialize<S: Serializer>(
        value: &AssetLockFundingType,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let tag: u8 = match value {
            AssetLockFundingType::IdentityRegistration => 0,
            AssetLockFundingType::IdentityTopUp => 1,
            AssetLockFundingType::IdentityTopUpNotBound => 2,
            AssetLockFundingType::IdentityInvitation => 3,
            AssetLockFundingType::AssetLockAddressTopUp => 4,
            AssetLockFundingType::AssetLockShieldedAddressTopUp => 5,
        };
        tag.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<AssetLockFundingType, D::Error> {
        Ok(match u8::deserialize(deserializer)? {
            0 => AssetLockFundingType::IdentityRegistration,
            1 => AssetLockFundingType::IdentityTopUp,
            2 => AssetLockFundingType::IdentityTopUpNotBound,
            3 => AssetLockFundingType::IdentityInvitation,
            4 => AssetLockFundingType::AssetLockAddressTopUp,
            5 => AssetLockFundingType::AssetLockShieldedAddressTopUp,
            other => {
                return Err(serde::de::Error::custom(format!(
                    "unknown AssetLockFundingType tag: {other}"
                )));
            }
        })
    }
}

/// Adapter for `AddressFunds` (defaults `as_of_height` to 0 for older blobs).
pub mod address_funds {
    use super::*;

    #[derive(Serialize, Deserialize)]
    struct Wire {
        nonce: AddressNonce,
        balance: Credits,
        #[serde(default)]
        as_of_height: u64,
    }

    pub fn serialize<S: Serializer>(
        value: &AddressFunds,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        Wire {
            nonce: value.nonce,
            balance: value.balance,
            as_of_height: value.as_of_height,
        }
        .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<AddressFunds, D::Error> {
        let w = Wire::deserialize(deserializer)?;
        Ok(AddressFunds {
            nonce: w.nonce,
            balance: w.balance,
            as_of_height: w.as_of_height,
        })
    }
}

/// Adapter for `Option<AssetLockProof>` using `dpp::bincode` opaque bytes
/// (format-agnostic for bincode-serde; rejects trailing bytes).
pub mod optional_asset_lock_proof {
    use dpp::prelude::AssetLockProof;

    use super::*;

    pub fn serialize<S: Serializer>(
        value: &Option<AssetLockProof>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let bytes = value
            .as_ref()
            .map(|proof| {
                dpp::bincode::encode_to_vec(proof, dpp::bincode::config::standard())
                    .map_err(serde::ser::Error::custom)
            })
            .transpose()?;
        bytes.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<AssetLockProof>, D::Error> {
        Option::<Vec<u8>>::deserialize(deserializer)?
            .map(|b| {
                let (proof, consumed) =
                    dpp::bincode::decode_from_slice(&b, dpp::bincode::config::standard())
                        .map_err(serde::de::Error::custom)?;
                if consumed != b.len() {
                    return Err(serde::de::Error::custom(format!(
                        "asset lock proof blob has {} trailing byte(s)",
                        b.len() - consumed
                    )));
                }
                Ok(proof)
            })
            .transpose()
    }
}

/// Adapter for `Option<ShieldedRecipientRaw>` (`[u8; 43]` as `Option<Vec<u8>>`).
pub mod optional_shielded_recipient {
    use super::*;
    use crate::changeset::{ShieldedRecipientRaw, SHIELDED_RECIPIENT_SIZE};

    pub fn serialize<S: Serializer>(
        value: &Option<ShieldedRecipientRaw>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.map(|raw| raw.to_vec()).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<ShieldedRecipientRaw>, D::Error> {
        Option::<Vec<u8>>::deserialize(deserializer)?
            .map(|bytes| {
                bytes.as_slice().try_into().map_err(|_| {
                    serde::de::Error::custom(format!(
                        "shielded recipient must be {SHIELDED_RECIPIENT_SIZE} bytes, got {}",
                        bytes.len()
                    ))
                })
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use dpp::prelude::AssetLockProof;

    use crate::changeset::{ShieldedRecipientRaw, SHIELDED_RECIPIENT_SIZE};

    #[derive(serde::Serialize, serde::Deserialize)]
    struct ProofCarrier {
        #[serde(with = "super::optional_asset_lock_proof")]
        proof: Option<AssetLockProof>,
    }

    #[derive(serde::Serialize, serde::Deserialize)]
    struct RecipientCarrier {
        #[serde(with = "super::optional_shielded_recipient")]
        recipient: Option<ShieldedRecipientRaw>,
    }

    #[test]
    fn optional_asset_lock_proof_roundtrips_and_rejects_trailing_bytes() {
        let cfg = dpp::bincode::config::standard();
        let proof = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 411_495,
            out_point: dashcore::OutPoint::null(),
        });
        let enc = dpp::bincode::serde::encode_to_vec(
            &ProofCarrier {
                proof: Some(proof.clone()),
            },
            cfg,
        )
        .unwrap();
        let (dec, _): (ProofCarrier, _) =
            dpp::bincode::serde::decode_from_slice(&enc, cfg).unwrap();
        assert_eq!(dec.proof.as_ref(), Some(&proof));

        let mut padded = dpp::bincode::encode_to_vec(proof, cfg).unwrap();
        padded.push(0xAA);
        let tampered = dpp::bincode::serde::encode_to_vec(&(Some(padded),), cfg).unwrap();
        assert!(dpp::bincode::serde::decode_from_slice::<ProofCarrier, _>(&tampered, cfg).is_err());
    }

    #[test]
    fn optional_shielded_recipient_roundtrips_and_rejects_wrong_length() {
        let cfg = dpp::bincode::config::standard();
        for recipient in [Some([0x5au8; SHIELDED_RECIPIENT_SIZE]), None] {
            let enc =
                dpp::bincode::serde::encode_to_vec(RecipientCarrier { recipient }, cfg).unwrap();
            let (dec, _): (RecipientCarrier, _) =
                dpp::bincode::serde::decode_from_slice(&enc, cfg).unwrap();
            assert_eq!(dec.recipient, recipient);
        }
        let bad = dpp::bincode::serde::encode_to_vec(
            &(Some(vec![1u8; SHIELDED_RECIPIENT_SIZE - 1]),),
            cfg,
        )
        .unwrap();
        assert!(dpp::bincode::serde::decode_from_slice::<RecipientCarrier, _>(&bad, cfg).is_err());
    }
}
