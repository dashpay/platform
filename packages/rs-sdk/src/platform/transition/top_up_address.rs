use super::address_inputs::collect_address_infos_from_proof;
use super::broadcast::{BroadcastStateTransition, TypedWaitResult};
use super::put_settings::PutSettings;
use super::validation::{PlaceholderSigner, PLACEHOLDER_ASSET_LOCK_KEY};
use crate::{Error, Sdk};
use dpp::address_funds::{AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::PrivateKey;
use dpp::errors::consensus::basic::state_transition::{
    InvalidRemainderOutputCountError, TransitionNoOutputsError,
};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::prelude::{AddressNonce, AssetLockProof, UserFeeIncrease};
use dpp::state_transition::address_funding_from_asset_lock_transition::methods::AddressFundingFromAssetLockTransitionMethodsV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive_proof_verifier::types::AddressInfos;
use std::collections::{BTreeMap, BTreeSet};

/// Trait for topping up Platform addresses using various funding sources.
#[async_trait::async_trait]
pub trait TopUpAddress<S: Signer<PlatformAddress>> {
    /// Tops up addresses using a raw private key for the asset-lock proof.
    ///
    /// Returns proof-backed [`AddressInfos`] for the funded addresses,
    /// paired with the proof's committed block height — the balance
    /// height pin ([`AddressFunds::as_of_height`]) callers that persist
    /// the absolutes must record.
    ///
    /// [`AddressFunds::as_of_height`]:
    /// crate::platform::address_sync::AddressFunds::as_of_height
    ///
    /// Prefer [`Self::top_up_with_signers`] when the asset-lock private
    /// key lives outside Rust (Swift / hardware wallet / HSM): the
    /// `_with_signers` variant routes asset-lock signing through an
    /// external [`dpp::key_wallet::signer::Signer`] so no raw private
    /// key crosses the FFI boundary.
    async fn top_up(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_private_key: PrivateKey,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error>;

    /// Top up addresses with an external asset-lock signer.
    ///
    /// `signer` (the trait's `S: Signer<PlatformAddress>`) signs each
    /// per-input `AddressWitness`; `asset_lock_signer` produces the
    /// outer state-transition ECDSA signature for the key at
    /// `asset_lock_proof_path` — atomically deriving, signing, and
    /// zeroising inside the signer's trust boundary. This is the
    /// signing path used by hosts that hold their private keys outside
    /// Rust (the iOS Swift SDK, hardware wallets, remote signers).
    ///
    /// `settings.user_fee_increase` is threaded straight through to
    /// the transition builder. It both affects fee accounting AND
    /// changes the ST's signable bytes, which the upstream CL-height
    /// retry path in `platform-wallet` relies on to bypass
    /// Tenderdash's invalid-tx hash cache
    /// (`keep-invalid-txs-in-cache = true` in dashmate's
    /// mainnet/testnet templates). `None` / unset = unaltered fees.
    #[cfg(feature = "core_key_wallet")]
    #[allow(clippy::too_many_arguments)]
    async fn top_up_with_signers<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync;
}

pub type AddressWithBalance = (PlatformAddress, Option<Credits>);
pub type AddressesWithBalances = BTreeMap<PlatformAddress, Option<Credits>>;

/// The fee strategy to pass [`TopUpAddress::top_up`] on
/// [`AddressesWithBalances`] for a top-up paid by its asset lock alone: the
/// remainder output (the `None` amount) absorbs the fee.
///
/// Such a top-up has no address inputs, so `DeductFromInput` has nothing to
/// resolve against, and an explicit amount is exactly what the caller asked
/// to deliver; the remainder is the one output that can pay. `ReduceOutput(i)`
/// is positional over the outputs map, in `PlatformAddress` order, so `i` is
/// the remainder's position in `outputs`, which a caller holding a list in
/// its own order cannot name.
///
/// Outputs with no remainder are refused with the consensus error structure
/// validation gives them (`InvalidRemainderOutputCountError`); a second
/// remainder is left to that validation, which refuses it.
pub fn remainder_output_fee_strategy(
    outputs: &AddressesWithBalances,
) -> Result<AddressFundsFeeStrategy, Error> {
    let index = outputs
        .values()
        .position(|amount| amount.is_none())
        .ok_or_else(|| {
            Error::from(ConsensusError::from(
                BasicError::InvalidRemainderOutputCountError(
                    InvalidRemainderOutputCountError::new(0),
                ),
            ))
        })?;
    // `ReduceOutput` carries a u16: refuse rather than wrap onto another
    // output. Unreachable within the protocol's output limit.
    let index = u16::try_from(index).map_err(|_| {
        Error::Generic(format!(
            "the remainder output's index {index} does not fit a fee strategy step"
        ))
    })?;
    Ok(vec![AddressFundsFeeStrategyStep::ReduceOutput(index)])
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> TopUpAddress<S> for AddressWithBalance
where
    BTreeMap<PlatformAddress, Option<Credits>>: TopUpAddress<S>,
{
    async fn top_up(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_private_key: PrivateKey,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error> {
        BTreeMap::from([(self.0, self.1)])
            .top_up(
                sdk,
                asset_lock_proof,
                asset_lock_private_key,
                fee_strategy,
                signer,
                settings,
            )
            .await
    }

    #[cfg(feature = "core_key_wallet")]
    #[allow(clippy::too_many_arguments)]
    async fn top_up_with_signers<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync,
    {
        BTreeMap::from([(self.0, self.1)])
            .top_up_with_signers(
                sdk,
                asset_lock_proof,
                asset_lock_proof_path,
                fee_strategy,
                signer,
                asset_lock_signer,
                settings,
            )
            .await
    }
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> TopUpAddress<S> for AddressesWithBalances {
    async fn top_up(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_private_key: PrivateKey,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error> {
        self.top_up_with_wait_result(
            sdk,
            asset_lock_proof,
            asset_lock_private_key,
            fee_strategy,
            signer,
            settings,
        )
        .await
        .map(|waited| (waited.value, waited.metadata.height))
    }

    #[cfg(feature = "core_key_wallet")]
    #[allow(clippy::too_many_arguments)]
    async fn top_up_with_signers<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync,
    {
        self.top_up_with_signers_with_wait_result(
            sdk,
            asset_lock_proof,
            asset_lock_proof_path,
            fee_strategy,
            signer,
            asset_lock_signer,
            settings,
        )
        .await
        .map(|waited| (waited.value, waited.metadata.height))
    }
}

/// The [`TopUpAddress`] writes that return the proved address infos with what their wait
/// established. The height the plain forms return is `metadata.height`.
#[async_trait::async_trait]
pub trait TopUpAddressWithWaitResult<S: Signer<PlatformAddress>>: TopUpAddress<S> {
    /// [`TopUpAddress::top_up`] that returns the address infos with the guarantee, the
    /// metadata, the receipt and the state before the transition's block.
    async fn top_up_with_wait_result(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_private_key: PrivateKey,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error>;

    /// [`TopUpAddress::top_up_with_signers`] that returns the address infos with what the wait
    /// established.
    #[cfg(feature = "core_key_wallet")]
    #[allow(clippy::too_many_arguments)]
    async fn top_up_with_signers_with_wait_result<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync;
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> TopUpAddressWithWaitResult<S> for AddressWithBalance
where
    BTreeMap<PlatformAddress, Option<Credits>>: TopUpAddressWithWaitResult<S>,
{
    async fn top_up_with_wait_result(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_private_key: PrivateKey,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error> {
        BTreeMap::from([(self.0, self.1)])
            .top_up_with_wait_result(
                sdk,
                asset_lock_proof,
                asset_lock_private_key,
                fee_strategy,
                signer,
                settings,
            )
            .await
    }

    #[cfg(feature = "core_key_wallet")]
    #[allow(clippy::too_many_arguments)]
    async fn top_up_with_signers_with_wait_result<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync,
    {
        BTreeMap::from([(self.0, self.1)])
            .top_up_with_signers_with_wait_result(
                sdk,
                asset_lock_proof,
                asset_lock_proof_path,
                fee_strategy,
                signer,
                asset_lock_signer,
                settings,
            )
            .await
    }
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> TopUpAddressWithWaitResult<S> for AddressesWithBalances {
    async fn top_up_with_wait_result(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_private_key: PrivateKey,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error> {
        if self.is_empty() {
            return Err(Error::from(TransitionNoOutputsError::new()));
        }

        let user_fee_increase = settings
            .as_ref()
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default();

        check_address_funding(
            sdk,
            &asset_lock_proof,
            self,
            &fee_strategy,
            signer,
            user_fee_increase,
            settings,
        )
        .await?;
        let state_transition = create_address_funding_from_asset_lock_transition(
            asset_lock_proof,
            &asset_lock_private_key.inner.to_bytes()[..],
            BTreeMap::new(),
            self.clone(),
            fee_strategy,
            signer,
            user_fee_increase,
            sdk.version(),
        )
        .await?;

        broadcast_and_collect_address_infos(self, state_transition, sdk, settings).await
    }

    #[cfg(feature = "core_key_wallet")]
    #[allow(clippy::too_many_arguments)]
    async fn top_up_with_signers_with_wait_result<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync,
    {
        if self.is_empty() {
            return Err(Error::from(TransitionNoOutputsError::new()));
        }

        // Pull `user_fee_increase` from settings *before* the
        // broadcast call. The CL-height retry path
        // (`asset_lock_submission::submit_with_cl_height_retry`)
        // bumps this value between attempts to change the ST's
        // signable bytes — if we silently dropped it here, retries
        // would hash identically and get cached out by Tenderdash.
        let user_fee_increase = settings
            .as_ref()
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default();

        check_address_funding(
            sdk,
            &asset_lock_proof,
            self,
            &fee_strategy,
            signer,
            user_fee_increase,
            settings,
        )
        .await?;
        let state_transition =
            AddressFundingFromAssetLockTransition::try_from_asset_lock_with_signers::<S, AS>(
                asset_lock_proof,
                asset_lock_proof_path,
                BTreeMap::new(),
                self.clone(),
                fee_strategy,
                signer,
                asset_lock_signer,
                user_fee_increase,
                sdk.version(),
            )
            .await?;

        broadcast_and_collect_address_infos(self, state_transition, sdk, settings).await
    }
}

async fn check_address_funding(
    sdk: &Sdk,
    proof: &AssetLockProof,
    outputs: &AddressesWithBalances,
    fee_strategy: &AddressFundsFeeStrategy,
    signer: &impl Signer<PlatformAddress>,
    user_fee_increase: UserFeeIncrease,
    settings: Option<PutSettings>,
) -> Result<(), Error> {
    let placeholder = &PlaceholderSigner(signer);
    sdk.ensure_valid_before_signing(
        settings,
        |version| async move {
            Ok(create_address_funding_from_asset_lock_transition(
                proof.clone(),
                &PLACEHOLDER_ASSET_LOCK_KEY,
                BTreeMap::new(),
                outputs.clone(),
                fee_strategy.clone(),
                placeholder,
                user_fee_increase,
                version,
            )
            .await?)
        },
        sdk.version(),
    )
    .await
}

/// Broadcast the address-funding ST and convert the proof into the
/// `AddressInfos` map, with what the wait established beside it.
/// Shared between the legacy private-key path and the new signer-pair
/// path: both flows want the same proof-shape guarantee and the same
/// expected-addresses cross-check.
///
/// `metadata.height` is the balances' height pin (see
/// `crate::platform::address_sync::AddressFunds::as_of_height`): callers
/// that persist these absolutes must record it so later balance-change
/// deltas at or below it are not re-applied on top.
async fn broadcast_and_collect_address_infos(
    expected: &AddressesWithBalances,
    state_transition: StateTransition,
    sdk: &Sdk,
    settings: Option<PutSettings>,
) -> Result<TypedWaitResult<AddressInfos>, Error> {
    sdk.ensure_valid_state_transition(&state_transition, settings)
        .await?;
    let waited = state_transition
        .broadcast_and_wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(
            sdk, settings,
        )
        .await?;
    waited.try_map(|st_result| match st_result {
        StateTransitionProofResult::VerifiedAddressInfos(address_infos) => {
            let expected_addresses = expected
                .keys()
                .copied()
                .collect::<BTreeSet<PlatformAddress>>();
            collect_address_infos_from_proof(address_infos, &expected_addresses)
        }
        other => Err(Error::InvalidProvedResponse(format!(
            "address info proof was expected for {:?}, but received {:?}",
            state_transition, other
        ))),
    })
}

#[allow(clippy::too_many_arguments)]
async fn create_address_funding_from_asset_lock_transition<S: Signer<PlatformAddress>>(
    asset_lock_proof: AssetLockProof,
    asset_lock_private_key: &[u8],
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    outputs: BTreeMap<PlatformAddress, Option<Credits>>,
    fee_strategy: AddressFundsFeeStrategy,
    signer: &S,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    AddressFundingFromAssetLockTransition::try_from_asset_lock_with_signer_and_private_key(
        asset_lock_proof,
        asset_lock_private_key,
        inputs,
        outputs,
        fee_strategy,
        signer,
        user_fee_increase,
        platform_version,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
    use dpp::state_transition::StateTransitionStructureValidation;
    use dpp::version::PlatformVersion;

    /// The remainder is named by its position in `PlatformAddress` order,
    /// not by where a caller listed it: here it sorts between the two
    /// explicit outputs, whatever the insertion order.
    #[test]
    fn should_name_the_remainder_by_its_position_in_the_outputs_map() {
        let mut outputs = AddressesWithBalances::new();
        outputs.insert(PlatformAddress::P2pqsh([0x03; 32]), Some(500_000));
        outputs.insert(PlatformAddress::P2pqkh([0x02; 32]), None);
        outputs.insert(PlatformAddress::P2pkh([0x01; 20]), Some(700_000));

        assert_eq!(
            remainder_output_fee_strategy(&outputs).expect("one remainder"),
            vec![AddressFundsFeeStrategyStep::ReduceOutput(1)]
        );
    }

    /// A top-up paid by its asset lock alone has no address inputs, so a
    /// `DeductFromInput` step is out of bounds whatever its index, and
    /// structure validation refuses the transition; the remainder's
    /// `ReduceOutput` step passes it. Post-quantum outputs, which the latest
    /// protocol version credits.
    #[test]
    fn should_give_a_strategy_that_an_inputless_funding_passes_validation_with() {
        let platform_version = PlatformVersion::latest();
        let mut outputs = AddressesWithBalances::new();
        outputs.insert(PlatformAddress::P2pqkh([0x22; 32]), None);
        outputs.insert(PlatformAddress::P2pqsh([0x11; 32]), Some(500_000));
        let transition = |fee_strategy| AddressFundingFromAssetLockTransitionV0 {
            outputs: outputs.clone(),
            fee_strategy,
            ..Default::default()
        };

        let derived = remainder_output_fee_strategy(&outputs).expect("one remainder");
        let result = transition(derived).validate_structure(platform_version);
        assert!(result.is_valid(), "{:?}", result.errors);

        let deduct_from_input = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
        let result = transition(deduct_from_input).validate_structure(platform_version);
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::FeeStrategyIndexOutOfBoundsError(_)
                )]
            ),
            "{:?}",
            result.errors
        );
    }

    /// Outputs with no remainder have no output to charge: refused with the
    /// consensus error structure validation gives them, never a strategy
    /// aimed at an explicit payee.
    #[test]
    fn should_refuse_outputs_without_a_remainder() {
        let mut outputs = AddressesWithBalances::new();
        outputs.insert(PlatformAddress::P2pqkh([0x22; 32]), Some(500_000));

        let error = remainder_output_fee_strategy(&outputs).expect_err("no remainder");
        assert!(
            matches!(
                &error,
                Error::Protocol(dpp::ProtocolError::ConsensusError(consensus))
                    if matches!(
                        consensus.as_ref(),
                        ConsensusError::BasicError(
                            BasicError::InvalidRemainderOutputCountError(e)
                        ) if e.actual_count() == 0
                    )
            ),
            "{error:?}"
        );
    }
}
