//! The derivation paths of the private keys behind DashPay contact codes, on `network`:
//!
//! | Code | Path | The private key |
//! |---|---|---|
//! | for the older contact requests (DIP-15) | `m/9'/coin_type'/16'/expiry'` | is in the code |
//! | for requests through a key exchange | `m/9'/coin_type'/16'/expiry'/0'` | stays in the signer: the code holds a key made from it (`platform_encryption::AutoAcceptKey`) |
//!
//! `expiry` is the Unix time in seconds the code is valid until, and the coin type 5 on mainnet and 1
//! on every other network, as DIP-9 gives it.
//!
//! The older code of a wallet does not lead to the key of its other code for the same second. That one
//! is a hardened child, which takes the chain code of its parent as well as the private key, and no
//! code holds a chain code.
//!
//! This is the one definition of both paths: a wallet builds them here, and a signer that answers for
//! one of them alone recognises it here ([`is_older_contact_code_path`], [`is_contact_code_key_path`]).
//! A path is recognised by building it again, so the two cannot come apart.

use dpp::dashcore::Network;
use dpp::key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
use dpp::key_wallet::dip9::{
    DASH_COIN_TYPE, DASH_TESTNET_COIN_TYPE, FEATURE_PURPOSE, FEATURE_PURPOSE_DASHPAY_AUTO_ACCEPT,
};

use crate::Error;

/// The hardened child of the older code's path that the key of the other code is made at.
const CONTACT_CODE_KEY_CHILD: u32 = 0;

/// The path whose private key the older contact code valid until `expiry` holds.
///
/// # Errors
/// [`Error::InvalidRequest`] for an expiry a hardened level cannot hold (2^31 or more).
pub fn older_contact_code_path(network: Network, expiry: u32) -> Result<DerivationPath, Error> {
    let expiry = ChildIndex::new(expiry).map_err(|e| {
        Error::InvalidRequest(format!("no contact code can expire at {expiry}: {e}"))
    })?;
    let coin_type = ChildIndex::new_const(match network {
        Network::Mainnet => DASH_COIN_TYPE,
        _ => DASH_TESTNET_COIN_TYPE,
    });
    Ok(DerivationPath::from(
        [
            ChildIndex::new_const(FEATURE_PURPOSE),
            coin_type,
            ChildIndex::new_const(FEATURE_PURPOSE_DASHPAY_AUTO_ACCEPT),
            expiry,
        ]
        .map(ChildNumber::Hardened)
        .to_vec(),
    ))
}

/// The path of the private key that the key of a contact code for requests through a key exchange,
/// valid until `expiry`, is made from.
///
/// # Errors
/// As [`older_contact_code_path`].
pub fn contact_code_key_path(network: Network, expiry: u32) -> Result<DerivationPath, Error> {
    let child = ChildNumber::Hardened(ChildIndex::new_const(CONTACT_CODE_KEY_CHILD));
    Ok(older_contact_code_path(network, expiry)?.into_child(child))
}

/// Whether `path` is an [`older_contact_code_path`] on `network`, of any expiry.
pub fn is_older_contact_code_path(network: Network, path: &DerivationPath) -> bool {
    is_built_by(older_contact_code_path, network, path)
}

/// Whether `path` is a [`contact_code_key_path`] on `network`, of any expiry.
pub fn is_contact_code_key_path(network: Network, path: &DerivationPath) -> bool {
    is_built_by(contact_code_key_path, network, path)
}

fn is_built_by(
    build: fn(Network, u32) -> Result<DerivationPath, Error>,
    network: Network,
    path: &DerivationPath,
) -> bool {
    let steps: &[ChildNumber] = path.as_ref();
    let Some(ChildNumber::Hardened(expiry)) = steps.get(3) else {
        return false;
    };
    build(network, expiry.get()).is_ok_and(|built| built == *path)
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    const EXPIRY: u32 = 1_798_243_200;

    #[test]
    fn should_build_and_recognise_both_paths_on_every_network() {
        for (network, older) in [
            (Network::Mainnet, "m/9'/5'/16'/1798243200'"),
            (Network::Testnet, "m/9'/1'/16'/1798243200'"),
            (Network::Devnet, "m/9'/1'/16'/1798243200'"),
            (Network::Regtest, "m/9'/1'/16'/1798243200'"),
        ] {
            let key = DerivationPath::from_str(&format!("{older}/0'")).unwrap();
            let older = DerivationPath::from_str(older).unwrap();
            assert_eq!(older_contact_code_path(network, EXPIRY).unwrap(), older);
            assert_eq!(contact_code_key_path(network, EXPIRY).unwrap(), key);
            assert!(is_older_contact_code_path(network, &older), "{network}");
            assert!(is_contact_code_key_path(network, &key), "{network}");
            assert!(!is_older_contact_code_path(network, &key), "{network}");
            assert!(!is_contact_code_key_path(network, &older), "{network}");
            let elsewhere = match network {
                Network::Mainnet => Network::Testnet,
                _ => Network::Mainnet,
            };
            assert!(!is_older_contact_code_path(elsewhere, &older), "{network}");
            assert!(!is_contact_code_key_path(elsewhere, &key), "{network}");
        }
    }

    #[test]
    fn should_have_no_path_for_an_expiry_no_hardened_step_holds() {
        for expiry in [1 << 31, u32::MAX] {
            assert!(older_contact_code_path(Network::Testnet, expiry).is_err());
            assert!(contact_code_key_path(Network::Testnet, expiry).is_err());
        }
        assert!(contact_code_key_path(Network::Testnet, (1 << 31) - 1).is_ok());
    }

    #[test]
    fn should_recognise_no_other_path() {
        for other in [
            "m",
            "m/9'/1'/16'",
            "m/9'/1'/16'/7'/1'",
            "m/9'/1'/16'/7'/0",
            "m/9'/1'/16'/7'/0'/0'",
            "m/9'/1'/16'/7/0'",
            "m/9'/1'/16'/7",
            "m/9'/1/16'/7'",
            "m/9'/1/16'/7'/0'",
            "m/9/1'/16'/7'",
            "m/9'/1'/16/7'/0'",
            "m/8'/1'/16'/7'",
            "m/9'/1'/15'/7'/0'",
            "m/9'/1'/5'/3'/0'",
        ] {
            let path = DerivationPath::from_str(other).unwrap();
            assert!(
                !is_older_contact_code_path(Network::Testnet, &path),
                "{other}"
            );
            assert!(
                !is_contact_code_key_path(Network::Testnet, &path),
                "{other}"
            );
        }
    }
}
