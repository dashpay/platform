//! The inputs of a shield from Platform addresses
//! ([`crate::PlatformWallet::begin_shield_from_account`]): what they are claimed at, their nonces,
//! and the bundle signed over them. Choosing them, sending the shield and settling its outcome
//! belong to the wallet.

use std::collections::BTreeMap;
use std::sync::Arc;

use dash_sdk::platform::transition::fetch_inputs_with_nonce;
use dpp::address_funds::{AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::prelude::AddressNonce;
use dpp::shielded::builder::{build_shield_transition, OrchardProver};
use dpp::shielded::compute_minimum_shielded_fee;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use tracing::info;

use super::{
    ensure_plan_version_matches_network, ensure_version_unchanged, map_shield_input_fetch_error,
    reserve_shield_fee_on_input_0, shield_archive_reserve, signed_shield_fee, ShieldOutput,
    SHIELD_NUM_ACTIONS,
};
use crate::error::PlatformWalletError;
use crate::WalletResult;

/// The inputs a shield from Platform addresses takes, each with the nonce it is signed with.
pub(in crate::wallet) type NoncedShieldInputs = BTreeMap<PlatformAddress, (AddressNonce, Credits)>;

/// The inputs of a shield from Platform addresses, with the fee the first of them is asked to
/// cover, priced at one protocol version.
pub(in crate::wallet) struct PricedShieldInputs {
    /// What each address is claimed at, the first one with [`Self::fee`] on top.
    claimed: BTreeMap<PlatformAddress, Credits>,
    fee: Credits,
    version: &'static PlatformVersion,
}

impl PricedShieldInputs {
    /// Price a shield of `inputs` at `version`, the one they and their fee reserve were chosen at.
    /// Refused when the network applies another version by now: a shield is not priced by a
    /// schedule its limit was not held to.
    pub(in crate::wallet) fn new(
        sdk: &Arc<dash_sdk::Sdk>,
        inputs: BTreeMap<PlatformAddress, Credits>,
        version: &'static PlatformVersion,
    ) -> WalletResult<Self> {
        ensure_plan_version_matches_network(sdk, version)?;
        let base = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, version)
            .map_err(PlatformWalletError::shielded_build)?;
        // For script or PQ addresses only the signer knows the witness form. Their exact archive
        // cost is checked after signing.
        let archive = if inputs
            .keys()
            .all(|address| matches!(address, PlatformAddress::P2pkh(_)))
        {
            shield_archive_reserve(inputs.keys().copied(), version)?
        } else {
            0
        };
        let fee = base
            .checked_add(archive)
            .ok_or(PlatformWalletError::InputSumOverflow)?;
        Ok(Self {
            claimed: reserve_shield_fee_on_input_0(inputs, fee)?,
            fee,
            version,
        })
    }

    /// The addresses the shield takes from.
    pub(in crate::wallet) fn addresses(&self) -> impl Iterator<Item = &PlatformAddress> {
        self.claimed.keys()
    }

    /// The inputs, each over the next nonce of its address. Refused when Platform proves less on
    /// one than it is claimed at.
    pub(in crate::wallet) async fn with_next_nonces(
        &self,
        sdk: &Arc<dash_sdk::Sdk>,
    ) -> WalletResult<NoncedShieldInputs> {
        let fetched = fetch_inputs_with_nonce(sdk, &self.claimed)
            .await
            .map_err(|error| map_shield_input_fetch_error(&error))?;
        // The answer can teach the SDK a newer version.
        ensure_version_unchanged(sdk, self.version, None)?;
        fetched
            .into_iter()
            .map(|(address, (nonce, credits))| {
                let nonce = nonce.checked_add(1).ok_or_else(|| {
                    PlatformWalletError::ShieldedBuildError(format!(
                        "input address nonce exhausted on platform: {address:?}"
                    ))
                })?;
                Ok((address, (nonce, credits)))
            })
            .collect()
    }

    /// Refuse the shield `signed` over these inputs when the first of them does not cover its
    /// fee, which is known once it is signed, or when the network moved from the version it was
    /// built at.
    pub(in crate::wallet) async fn ensure_cover(
        &self,
        sdk: &Arc<dash_sdk::Sdk>,
        signed: &StateTransition,
    ) -> WalletResult<()> {
        let fee = signed_shield_fee(signed, self.version)?;
        if fee > self.fee {
            // Drive consumes the principal first and charges input zero's remaining balance.
            // Verify that residue without signing twice.
            let required = reserve_shield_fee_on_input_0(self.claimed.clone(), fee - self.fee)?;
            fetch_inputs_with_nonce(sdk, &required)
                .await
                .map_err(|error| map_shield_input_fetch_error(&error))?;
        }
        ensure_version_unchanged(sdk, self.version, None)
    }
}

impl ShieldOutput {
    /// Prove the bundle of a shield from `inputs` and have `signer` sign its transition for each
    /// of them.
    pub(in crate::wallet) async fn build_from_addresses<
        Sig: Signer<PlatformAddress>,
        P: OrchardProver,
    >(
        &self,
        inputs: NoncedShieldInputs,
        signer: &Sig,
        prover: &P,
        version: &PlatformVersion,
    ) -> WalletResult<StateTransition> {
        info!(
            account = self.id.account_index,
            credits = self.amount,
            external = self.recipient.counterparty.is_some(),
            "Shield: building proof"
        );
        build_shield_transition(
            &self.recipient.address,
            self.amount,
            inputs,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            signer,
            0, // user_fee_increase
            prover,
            self.memo,
            Some(self.keys.outgoing_viewing_key.clone()),
            version,
        )
        .await
        .map_err(PlatformWalletError::shielded_build)
    }
}

#[cfg(test)]
mod tests;
