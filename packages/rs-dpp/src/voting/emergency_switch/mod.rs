//! Emergency switches (protocol version 16): off switches for single Platform features, each
//! defined in code and flipped by the evonodes.
//!
//! The share of the evonodes that have flipped a switch decides what happens to the feature it
//! gates: a quarter pauses it for an hour, a half for six hours, two thirds for ten days, and
//! three quarters turn it off. Each pause fires once per switch, ever, and off is latched: only
//! a later protocol version can turn the feature back on. The shares and durations are in
//! `SystemLimits`; [`EmergencySwitchStatus::advance`] applies them.

pub mod flip;
pub mod status;

use crate::identity::KeyType;
#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
use crate::serialization::JsonConvertible;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_version::version::PlatformVersion;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::fmt;

pub use flip::{EmergencySwitchFlip, EvonodeEmergencySwitchFlip};
pub use status::{EmergencySwitchEffect, EmergencySwitchStatus};

/// A feature the evonodes can pause and turn off.
///
/// A switch is stored and voted on by its position in this enum, so variants are appended and
/// never reordered or removed. Which of them exist at a protocol version is
/// [`EmergencySwitch::existing`].
// @append_only
#[derive(
    Debug, Clone, Copy, Encode, Decode, PartialEq, Eq, PartialOrd, Ord, Hash, DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[repr(u16)]
pub enum EmergencySwitch {
    /// Transfers of credits to Dash Core: withdrawals from an identity, from platform
    /// addresses and from the shielded pool are refused, and the withdrawals already queued
    /// are not pooled, signed or re-signed. A transaction Core already holds is not recalled.
    StopTransfersToCore = 0,
    /// Spends from the platform addresses that are authorized by ECDSA signatures that are
    /// not identity keys, `P2pkh` and `P2sh`: every state transition that names such an
    /// address as an input is refused. Receiving to an address stays allowed. A spend from a
    /// `P2pqkh` or a `P2pqsh` address is not gated by this switch but by the switch of each
    /// key type that signs it, so the ECDSA addresses can be stopped while their credits move
    /// on.
    PlatformAddressSpends = 1,
    /// Identity keys of type `ECDSA_SECP256K1`: a state transition signed with one, or adding
    /// one, is refused.
    KeyTypeEcdsaSecp256k1 = 2,
    /// Identity keys of type `BLS12_381`: a state transition signed with one, or adding one, is
    /// refused. Quorum signatures, chain locks and instant locks are consensus and are not
    /// gated.
    KeyTypeBls12381 = 3,
    /// Identity keys of type `ECDSA_HASH160`: a state transition signed with one, or adding
    /// one, is refused. A vote that flips an emergency switch is exempt: masternode voting keys
    /// are of this type.
    KeyTypeEcdsaHash160 = 4,
    /// Identity keys of type `BIP13_SCRIPT_HASH`, which sign no state transition: adding one is
    /// refused.
    KeyTypeBip13ScriptHash = 5,
    /// Identity keys of type `EDDSA_25519_HASH160`, which sign no state transition: adding one
    /// is refused.
    KeyTypeEddsa25519Hash160 = 6,
    /// Every shielded pool, the credit pool and the pool of each token: a state transition
    /// that carries a shielded bundle is refused, whether it moves value into a pool, inside
    /// one or out of one. That is every shielded state transition, and a batch with a token
    /// action on a token's pool or a document paid for from one. Reading a pool stays
    /// allowed, and nothing already in a pool is changed.
    ShieldedPools = 7,
    /// Funding from Dash Core: a state transition that carries an asset lock proof is refused,
    /// so no asset lock creates an identity, tops one up, funds platform addresses or is
    /// shielded. A refused asset lock is not used: it funds a transition once the switch
    /// allows one again. Credits already on Platform are not touched, and what Core pays
    /// Platform in a block is consensus and is not gated.
    AssetLockFunding = 8,
    /// Keys of type `ML_DSA_65`: a state transition signed with an identity key of the type,
    /// adding one, or spending from a `P2pqkh` or a `P2pqsh` platform address with a key of
    /// the type that signs, is refused.
    KeyTypeMlDsa65 = 9,
    /// Identity keys of type `ML_KEM_768`, which sign no state transition: adding one is
    /// refused. Keys already registered stay readable; encrypting to one is done by clients
    /// and is not gated.
    KeyTypeMlKem768 = 10,
    /// Identity keys of type `ML_KEM_1024`, which sign no state transition: adding one is
    /// refused. Keys already registered stay readable; encrypting to one is done by clients
    /// and is not gated.
    KeyTypeMlKem1024 = 11,
    /// Keys of type `SLH_DSA_SHA2_128S`: a state transition signed with an identity key of the
    /// type, adding one, or spending from a `P2pqkh` or a `P2pqsh` platform address with a
    /// key of the type that signs, is refused.
    KeyTypeSlhDsaSha2128s = 12,
    /// Identity keys of type `ML_DSA_65_HASH256`: a state transition signed with one, or adding
    /// one, is refused.
    KeyTypeMlDsa65Hash256 = 13,
    /// Identity keys of type `ECDSA_P384`: a state transition signed with one, or adding one,
    /// is refused.
    KeyTypeEcdsaP384 = 14,
    /// Keys of type `ML_DSA_65_ECDSA_P384`: a state transition signed with an identity key of
    /// the type, adding one, or spending from a `P2pqkh` or a `P2pqsh` platform address with a
    /// key of the type that signs, is refused. It is a switch of its own: the switches of
    /// `ML_DSA_65` and `ECDSA_P384` do not reach it.
    KeyTypeMlDsa65EcdsaP384 = 15,
    /// Identity keys of type `ML_DSA_44`: a state transition signed with one, or adding one, is
    /// refused. It is a switch of its own: the switch of `ML_DSA_65`, the larger parameter set
    /// of the same scheme, does not reach it.
    KeyTypeMlDsa44 = 16,
    /// Identity keys of type `ML_KEM_768_ECDH_P384`, which sign no state transition: adding one
    /// is refused. Keys already registered stay readable; encrypting to one is done by clients
    /// and is not gated. It is a switch of its own: the switches of `ML_KEM_768` and
    /// `ECDSA_P384` do not reach it.
    KeyTypeMlKem768EcdhP384 = 17,
    /// Identity keys of type `ML_DSA_65_ECDSA_P384_HASH256`: a state transition signed with one,
    /// or adding one, is refused. It is a switch of its own: the switches of
    /// `ML_DSA_65_ECDSA_P384`, the key it is the hash of, and of `ML_DSA_65_HASH256` do not
    /// reach it.
    KeyTypeMlDsa65EcdsaP384Hash256 = 18,
    /// The code of contracts (protocol version 17): no call, upload or deployment of code is
    /// accepted, scheduled calls wait, and a document write that a contract's code decides on is
    /// refused. Contracts can still be managed, given to and voted on, and what they hold is
    /// not touched.
    SmartContracts = 19,
}

/// The switches of protocol version 16, in id order.
const EMERGENCY_SWITCHES_V0: [EmergencySwitch; 19] = [
    EmergencySwitch::StopTransfersToCore,
    EmergencySwitch::PlatformAddressSpends,
    EmergencySwitch::KeyTypeEcdsaSecp256k1,
    EmergencySwitch::KeyTypeBls12381,
    EmergencySwitch::KeyTypeEcdsaHash160,
    EmergencySwitch::KeyTypeBip13ScriptHash,
    EmergencySwitch::KeyTypeEddsa25519Hash160,
    EmergencySwitch::ShieldedPools,
    EmergencySwitch::AssetLockFunding,
    EmergencySwitch::KeyTypeMlDsa65,
    EmergencySwitch::KeyTypeMlKem768,
    EmergencySwitch::KeyTypeMlKem1024,
    EmergencySwitch::KeyTypeSlhDsaSha2128s,
    EmergencySwitch::KeyTypeMlDsa65Hash256,
    EmergencySwitch::KeyTypeEcdsaP384,
    EmergencySwitch::KeyTypeMlDsa65EcdsaP384,
    EmergencySwitch::KeyTypeMlDsa44,
    EmergencySwitch::KeyTypeMlKem768EcdhP384,
    EmergencySwitch::KeyTypeMlDsa65EcdsaP384Hash256,
];

/// The switches of protocol version 17, in id order.
const EMERGENCY_SWITCHES_V1: [EmergencySwitch; 20] = {
    let mut switches = [EmergencySwitch::SmartContracts; 20];
    let mut index = 0;
    while index < EMERGENCY_SWITCHES_V0.len() {
        switches[index] = EMERGENCY_SWITCHES_V0[index];
        index += 1;
    }
    switches
};

impl EmergencySwitch {
    /// The switch's id: its position in the enum.
    pub fn id(&self) -> u16 {
        *self as u16
    }

    /// The key a switch's status is stored under, and the prefix of the keys of its flips: the
    /// id, big endian.
    pub fn storage_key(&self) -> [u8; 2] {
        self.id().to_be_bytes()
    }

    /// The switch a storage key names, among the switches this software knows.
    pub fn from_storage_key(key: &[u8]) -> Option<Self> {
        let id = u16::from_be_bytes(key.try_into().ok()?);
        EMERGENCY_SWITCHES_V1
            .iter()
            .copied()
            .find(|switch| switch.id() == id)
    }

    /// The switches that exist at `platform_version`, in id order. None exists before protocol
    /// version 16. A switch that does not exist cannot be flipped and gates nothing.
    pub fn existing(
        platform_version: &PlatformVersion,
    ) -> Result<&'static [EmergencySwitch], ProtocolError> {
        match platform_version.dpp.voting_versions.emergency_switches {
            None => Ok(&[]),
            Some(0) => Ok(&EMERGENCY_SWITCHES_V0),
            Some(1) => Ok(&EMERGENCY_SWITCHES_V1),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "EmergencySwitch::existing".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// Whether this switch exists at `platform_version`.
    pub fn exists(&self, platform_version: &PlatformVersion) -> Result<bool, ProtocolError> {
        Ok(Self::existing(platform_version)?.contains(self))
    }

    /// The switch that gates identity keys of `key_type`. The match is exhaustive on purpose: a
    /// key type added later does not compile until its switch is decided.
    pub fn for_key_type(key_type: KeyType) -> Self {
        match key_type {
            KeyType::ECDSA_SECP256K1 => EmergencySwitch::KeyTypeEcdsaSecp256k1,
            KeyType::BLS12_381 => EmergencySwitch::KeyTypeBls12381,
            KeyType::ECDSA_HASH160 => EmergencySwitch::KeyTypeEcdsaHash160,
            KeyType::BIP13_SCRIPT_HASH => EmergencySwitch::KeyTypeBip13ScriptHash,
            KeyType::EDDSA_25519_HASH160 => EmergencySwitch::KeyTypeEddsa25519Hash160,
            KeyType::ML_DSA_65 => EmergencySwitch::KeyTypeMlDsa65,
            KeyType::ML_KEM_768 => EmergencySwitch::KeyTypeMlKem768,
            KeyType::ML_KEM_1024 => EmergencySwitch::KeyTypeMlKem1024,
            KeyType::SLH_DSA_SHA2_128S => EmergencySwitch::KeyTypeSlhDsaSha2128s,
            KeyType::ML_DSA_65_HASH256 => EmergencySwitch::KeyTypeMlDsa65Hash256,
            KeyType::ECDSA_P384 => EmergencySwitch::KeyTypeEcdsaP384,
            KeyType::ML_DSA_65_ECDSA_P384 => EmergencySwitch::KeyTypeMlDsa65EcdsaP384,
            KeyType::ML_DSA_44 => EmergencySwitch::KeyTypeMlDsa44,
            KeyType::ML_KEM_768_ECDH_P384 => EmergencySwitch::KeyTypeMlKem768EcdhP384,
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                EmergencySwitch::KeyTypeMlDsa65EcdsaP384Hash256
            }
        }
    }
}

impl fmt::Display for EmergencySwitch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            EmergencySwitch::StopTransfersToCore => "StopTransfersToCore",
            EmergencySwitch::PlatformAddressSpends => "PlatformAddressSpends",
            EmergencySwitch::KeyTypeEcdsaSecp256k1 => "KeyTypeEcdsaSecp256k1",
            EmergencySwitch::KeyTypeBls12381 => "KeyTypeBls12381",
            EmergencySwitch::KeyTypeEcdsaHash160 => "KeyTypeEcdsaHash160",
            EmergencySwitch::KeyTypeBip13ScriptHash => "KeyTypeBip13ScriptHash",
            EmergencySwitch::KeyTypeEddsa25519Hash160 => "KeyTypeEddsa25519Hash160",
            EmergencySwitch::ShieldedPools => "ShieldedPools",
            EmergencySwitch::AssetLockFunding => "AssetLockFunding",
            EmergencySwitch::KeyTypeMlDsa65 => "KeyTypeMlDsa65",
            EmergencySwitch::KeyTypeMlKem768 => "KeyTypeMlKem768",
            EmergencySwitch::KeyTypeMlKem1024 => "KeyTypeMlKem1024",
            EmergencySwitch::KeyTypeSlhDsaSha2128s => "KeyTypeSlhDsaSha2128s",
            EmergencySwitch::KeyTypeMlDsa65Hash256 => "KeyTypeMlDsa65Hash256",
            EmergencySwitch::KeyTypeEcdsaP384 => "KeyTypeEcdsaP384",
            EmergencySwitch::KeyTypeMlDsa65EcdsaP384 => "KeyTypeMlDsa65EcdsaP384",
            EmergencySwitch::KeyTypeMlDsa44 => "KeyTypeMlDsa44",
            EmergencySwitch::KeyTypeMlKem768EcdhP384 => "KeyTypeMlKem768EcdhP384",
            EmergencySwitch::KeyTypeMlDsa65EcdsaP384Hash256 => "KeyTypeMlDsa65EcdsaP384Hash256",
            EmergencySwitch::SmartContracts => "SmartContracts",
        };
        write!(f, "{}", name)
    }
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for EmergencySwitch {}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_version::version::feature_initial_protocol_versions::EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION;

    #[test]
    fn should_have_no_switch_before_the_initial_protocol_version() {
        let before = PlatformVersion::get(EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION - 1)
            .expect("the version before the initial one exists");
        assert!(EmergencySwitch::existing(before)
            .expect("a known version")
            .is_empty());
        assert!(!EmergencySwitch::StopTransfersToCore
            .exists(before)
            .expect("a known version"));
    }

    #[test]
    fn should_list_every_switch_in_id_order_at_the_latest_version() {
        let existing =
            EmergencySwitch::existing(PlatformVersion::latest()).expect("a known version");
        assert!(!existing.is_empty());
        for (position, switch) in existing.iter().enumerate() {
            assert_eq!(switch.id() as usize, position);
            assert_eq!(
                EmergencySwitch::from_storage_key(&switch.storage_key()),
                Some(*switch)
            );
        }
    }

    #[test]
    fn should_not_read_a_storage_key_of_another_length_or_an_unknown_id() {
        assert_eq!(EmergencySwitch::from_storage_key(&[0]), None);
        assert_eq!(EmergencySwitch::from_storage_key(&[0, 0, 0]), None);
        assert_eq!(EmergencySwitch::from_storage_key(&[0xff, 0xff]), None);
    }

    #[test]
    fn should_gate_each_key_type_with_its_own_switch() {
        let switches: std::collections::BTreeSet<_> = KeyType::all_key_types()
            .into_iter()
            .map(EmergencySwitch::for_key_type)
            .collect();
        assert_eq!(switches.len(), KeyType::all_key_types().len());
        let existing =
            EmergencySwitch::existing(PlatformVersion::latest()).expect("a known version");
        assert!(switches.iter().all(|switch| existing.contains(switch)));
    }

    #[test]
    fn should_keep_the_bincode_discriminant_equal_to_the_id() {
        let config = bincode::config::standard();
        for switch in EMERGENCY_SWITCHES_V1 {
            let bytes = bincode::encode_to_vec(switch, config).expect("encodes");
            assert_eq!(bytes, vec![switch.id() as u8]);
        }
    }
}
