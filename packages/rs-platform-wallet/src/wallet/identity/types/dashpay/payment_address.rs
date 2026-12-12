//! The public payment addresses a DashPay profile publishes, between the
//! address strings people read and paste and the bytes the profile stores.

use std::str::FromStr;

use dashcore::address::Payload;
use dashcore::{Address, Network, PubkeyHash, ScriptHash};
#[cfg(feature = "shielded")]
use dpp::address_funds::OrchardAddress;
use dpp::address_funds::PlatformAddress;

use super::profile::{
    is_post_quantum_platform_address, valid_transparent_payment_address, validated_shielded_address,
};
use crate::error::PlatformWalletError;

const STORAGE_P2PKH: u8 = 0x00;
const STORAGE_P2SH: u8 = 0x01;

const CORE_PAYMENT_ADDRESS: &str = "corePaymentAddress";
pub(crate) const PLATFORM_PAYMENT_ADDRESS: &str = "platformPaymentAddress";
pub(crate) const POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS: &str = "postQuantumPlatformPaymentAddress";
const SHIELDED_ADDRESS: &str = "shieldedAddress";

/// Which of the three profile payment addresses a value belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfilePaymentAddressKind {
    /// `corePaymentAddress`, shown as a Base58Check Core address
    Core,
    /// The Platform address, shown as bech32m: a post-quantum one is held by
    /// `postQuantumPlatformPaymentAddress`, a P2PKH or P2SH one by
    /// `platformPaymentAddress`
    Platform,
    /// `shieldedAddress`, shown as a bech32m Orchard address
    Shielded,
}

impl ProfilePaymentAddressKind {
    /// The profile document properties that can hold an address of this kind.
    /// The Platform address has two, one for each size of address; the others
    /// have one.
    pub fn property_names(self) -> &'static [&'static str] {
        match self {
            Self::Core => &[CORE_PAYMENT_ADDRESS],
            Self::Platform => &[
                POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS,
                PLATFORM_PAYMENT_ADDRESS,
            ],
            Self::Shielded => &[SHIELDED_ADDRESS],
        }
    }

    /// The profile document property that holds the stored `address` of this
    /// kind.
    pub fn property_name_of(self, address: &[u8]) -> &'static str {
        match self {
            Self::Core => CORE_PAYMENT_ADDRESS,
            Self::Platform if is_post_quantum_platform_address(address) => {
                POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS
            }
            Self::Platform => PLATFORM_PAYMENT_ADDRESS,
            Self::Shielded => SHIELDED_ADDRESS,
        }
    }
}

/// Which payment addresses a profile write may set on the connected network.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProfilePaymentAddressSupport {
    /// `corePaymentAddress` can be set
    pub core: bool,
    /// A Platform address can be set.
    pub platform: bool,
    /// `shieldedAddress` can be set
    pub shielded: bool,
}

impl ProfilePaymentAddressSupport {
    /// Whether `kind` can be set.
    pub fn supports(&self, kind: ProfilePaymentAddressKind) -> bool {
        match kind {
            ProfilePaymentAddressKind::Core => self.core,
            ProfilePaymentAddressKind::Platform => self.platform,
            ProfilePaymentAddressKind::Shielded => self.shielded,
        }
    }
}

/// Turn the address `text` into the bytes a profile stores for `kind`.
///
/// `text` must be an address of `network`: Base58Check for a Core address,
/// bech32m for a Platform or shielded address. Surrounding whitespace is
/// ignored. A Core address must be P2PKH or P2SH, a Platform address may be
/// of any type (which of them the network takes is decided when the profile
/// is saved), and a shielded address must decode to a valid Orchard address;
/// a shielded address needs a build with shielded support.
pub fn profile_payment_address_from_string(
    kind: ProfilePaymentAddressKind,
    text: &str,
    network: Network,
) -> Result<Vec<u8>, PlatformWalletError> {
    let text = text.trim();
    let invalid = |reason: String| {
        PlatformWalletError::InvalidIdentityData(format!(
            "'{text}' is not a {} address for {network:?}: {reason}",
            kind_label(kind)
        ))
    };
    match kind {
        ProfilePaymentAddressKind::Core => {
            let address = Address::from_str(text)
                .map_err(|e| invalid(e.to_string()))?
                .require_network(network)
                .map_err(|e| invalid(e.to_string()))?;
            match address.payload() {
                Payload::PubkeyHash(hash) => Ok(storage_bytes(STORAGE_P2PKH, hash.as_ref())),
                Payload::ScriptHash(hash) => Ok(storage_bytes(STORAGE_P2SH, hash.as_ref())),
                _ => Err(invalid(
                    "only P2PKH and P2SH addresses can be published".into(),
                )),
            }
        }
        ProfilePaymentAddressKind::Platform => {
            ensure_bech32m_network(text, network).map_err(&invalid)?;
            PlatformAddress::from_bech32m_string(text)
                .map(|address| address.to_bytes())
                .map_err(|e| invalid(e.to_string()))
        }
        ProfilePaymentAddressKind::Shielded => shielded_from_string(text, network, &invalid),
    }
}

/// Render the stored `bytes` of a `kind` address as the address string of
/// `network`, or `None` when the bytes are not a valid address of that kind
/// (or, for a shielded address, this build has no shielded support).
pub fn profile_payment_address_to_string(
    kind: ProfilePaymentAddressKind,
    bytes: &[u8],
    network: Network,
) -> Option<String> {
    match kind {
        ProfilePaymentAddressKind::Core => {
            if !valid_transparent_payment_address(bytes) {
                return None;
            }
            let hash: [u8; 20] = bytes[1..].try_into().ok()?;
            let payload = if bytes[0] == STORAGE_P2PKH {
                Payload::PubkeyHash(PubkeyHash::from_byte_array(hash))
            } else {
                Payload::ScriptHash(ScriptHash::from_byte_array(hash))
            };
            Some(Address::new(network, payload).to_string())
        }
        ProfilePaymentAddressKind::Platform => PlatformAddress::from_bytes_exact(bytes)
            .ok()
            .map(|address| address.to_bech32m_string(network)),
        ProfilePaymentAddressKind::Shielded => shielded_to_string(bytes, network),
    }
}

fn kind_label(kind: ProfilePaymentAddressKind) -> &'static str {
    match kind {
        ProfilePaymentAddressKind::Core => "Core",
        ProfilePaymentAddressKind::Platform => "Platform",
        ProfilePaymentAddressKind::Shielded => "shielded",
    }
}

fn storage_bytes(type_byte: u8, hash: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(1 + hash.len());
    bytes.push(type_byte);
    bytes.extend_from_slice(hash);
    bytes
}

fn ensure_bech32m_network(text: &str, network: Network) -> Result<(), String> {
    let mainnet = PlatformAddress::is_mainnet_bech32m(text).map_err(|e| e.to_string())?;
    if mainnet == (network == Network::Mainnet) {
        Ok(())
    } else {
        Err(format!(
            "the address prefix is not '{}'",
            PlatformAddress::hrp_for_network(network)
        ))
    }
}

#[cfg(feature = "shielded")]
fn shielded_from_string(
    text: &str,
    network: Network,
    invalid: &dyn Fn(String) -> PlatformWalletError,
) -> Result<Vec<u8>, PlatformWalletError> {
    ensure_bech32m_network(text, network).map_err(invalid)?;
    let address = OrchardAddress::from_bech32m_string(text).map_err(|e| invalid(e.to_string()))?;
    Ok(address.to_raw_bytes().to_vec())
}

#[cfg(not(feature = "shielded"))]
fn shielded_from_string(
    _text: &str,
    _network: Network,
    _invalid: &dyn Fn(String) -> PlatformWalletError,
) -> Result<Vec<u8>, PlatformWalletError> {
    Err(PlatformWalletError::InvalidIdentityData(
        "Shielded addresses require shielded support".to_string(),
    ))
}

#[cfg(feature = "shielded")]
fn shielded_to_string(bytes: &[u8], network: Network) -> Option<String> {
    let raw = validated_shielded_address(bytes)?;
    OrchardAddress::from_raw_bytes(&raw)
        .ok()
        .map(|address| address.to_bech32m_string(network))
}

#[cfg(not(feature = "shielded"))]
fn shielded_to_string(bytes: &[u8], _network: Network) -> Option<String> {
    validated_shielded_address(bytes)?;
    None
}

#[cfg(test)]
mod tests;
