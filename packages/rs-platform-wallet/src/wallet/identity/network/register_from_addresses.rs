//! Register a new identity funded by platform addresses.

use crate::WalletResult;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::identity::{Identity, KeyType};

use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::transition::put_identity::PutIdentityWithWaitResult;
use dash_sdk::platform::transition::put_settings::PutSettings;

use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::fee::Credits;
use dpp::platform_value::BinaryData;
use dpp::prelude::{AddressNonce, UserFeeIncrease};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::{StateTransition, StateTransitionType};
use dpp::util::{ecdsa_p384, ml_dsa_44, ml_dsa_65, ml_dsa_65_ecdsa_p384, slh_dsa_sha2_128s};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

use crate::error::PlatformWalletError;
use crate::outbox::record::Gate;
use crate::wallet::asset_lock::orchestration::refuse_uncreditable_addresses;
use crate::wallet::identity::network::key_admission::refuse_keys_the_network_refuses_now;
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
use crate::wallet::platform_addresses::{archive_fee_of_size, ArchiveReserve};
use crate::write_evidence::{split_typed_wait, WriteEvidence, WriteStep, Written};

use super::*;

/// The inputs an address-funded identity registration spends
/// ([`PlatformWallet::register_from_addresses`](crate::wallet::PlatformWallet::register_from_addresses)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityFundingInputs {
    /// These addresses, each giving the credits named. The first of them, the lowest address,
    /// pays the fee from what it keeps, so the caller leaves it enough.
    Explicit(BTreeMap<PlatformAddress, Credits>),
    /// The wallet picks the inputs among the platform addresses of `account_index`: they give
    /// the new identity `amount` credits (and the output, when there is one, its credits), and
    /// the first of them keeps enough to pay the fee Drive takes from it, by the estimate for
    /// the identity's keys at the network's protocol version, and the archive fee of the
    /// registration's bytes where that version charges one.
    Auto {
        /// The platform-payment account whose addresses fund the identity.
        account_index: u32,
        /// The credits the new identity is created holding.
        amount: Credits,
    },
}

/// The fee, by the estimate (`IdentityCreateFromAddressesTransition::estimated_fee_for_keys`),
/// of an address-funded identity create registering `keys` at the network's protocol version
/// `network_version`, with an output when `has_output`, submitted with `user_fee_increase`, for
/// each number of inputs a selection may have: what the first input must keep. Refused, as made
/// before anything was dispatched, when it cannot be worked out.
pub(crate) fn identity_funding_fee_for_inputs<'a>(
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    has_output: bool,
    user_fee_increase: UserFeeIncrease,
    network_version: u32,
) -> WalletResult<impl Fn(usize) -> Credits> {
    let platform_version = known_network_version(network_version)?;
    let keys: Vec<&IdentityPublicKey> = keys.into_iter().collect();
    let max_inputs = usize::from(platform_version.dpp.state_transitions.max_address_inputs);
    let fees = (0..=max_inputs)
        .map(|input_count| {
            IdentityCreateFromAddressesTransition::estimated_fee_for_keys(
                keys.iter().copied(),
                input_count,
                has_output,
                user_fee_increase,
                platform_version,
            )
        })
        .collect::<Result<Vec<Credits>, _>>()
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "could not estimate the fee of the identity's registration: {e}"
            ))
            .before_dispatch()
        })?;
    Ok(move |input_count: usize| fees.get(input_count).copied().unwrap_or(Credits::MAX))
}

/// The archive fee the estimate of [`identity_funding_fee_for_inputs`] already counts for each
/// number of inputs, at the network's protocol version `network_version`: that of the
/// transaction bytes `IdentityCreateFromAddressesTransition::estimated_transaction_bytes_for_keys`
/// gives for `keys`, which take each input as a P2PKH one.
pub(crate) fn identity_funding_counted_archive_for_inputs<'a>(
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    network_version: u32,
) -> WalletResult<impl Fn(usize) -> Credits> {
    let platform_version = known_network_version(network_version)?;
    let keys: Vec<&IdentityPublicKey> = keys.into_iter().collect();
    let max_inputs = usize::from(platform_version.dpp.state_transitions.max_address_inputs);
    let counted = (0..=max_inputs)
        .map(|input_count| {
            IdentityCreateFromAddressesTransition::estimated_transaction_bytes_for_keys(
                keys.iter().copied(),
                input_count,
            )
            .map(|bytes| archive_fee_of_size(bytes, platform_version))
        })
        .collect::<Result<Vec<Credits>, _>>()
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "could not estimate the fee of the identity's registration: {e}"
            ))
            .before_dispatch()
        })?;
    Ok(move |input_count: usize| counted.get(input_count).copied().unwrap_or(0))
}

/// The size of an address-funded identity create spending the inputs it is given, with the key
/// type of each `P2pqkh` one ([`identity_create_size_for_inputs`]).
type IdentityCreateSize<'a> = dyn Fn(
        &BTreeMap<PlatformAddress, Credits>,
        &BTreeMap<PlatformAddress, KeyType>,
    ) -> WalletResult<usize>
    + 'a;

/// What the first input of an address-funded identity create keeps for a selection of
/// `candidates`: `fee_for_inputs` for its number of inputs, and the archive fee at
/// `network_version` of its bytes as `create_size` measures them, beyond the part of it
/// `counted_archive` says the estimate already counts. Only inputs with witnesses larger than a
/// P2PKH one (`P2pqkh`) leave anything beyond it.
pub(crate) fn identity_funding_fee_for_selection<F, A>(
    fee_for_inputs: F,
    counted_archive: A,
    create_size: &IdentityCreateSize<'_>,
    candidates: &[(PlatformAddress, Credits)],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    network_version: u32,
) -> WalletResult<impl Fn(&Vec<(PlatformAddress, Credits)>) -> Credits + use<F, A>>
where
    F: Fn(usize) -> Credits,
    A: Fn(usize) -> Credits,
{
    let archive = ArchiveReserve::new(
        candidates,
        |inputs| create_size(inputs, p2pqkh_key_types),
        known_network_version(network_version)?,
    )?;
    Ok(move |inputs: &Vec<(PlatformAddress, Credits)>| {
        let uncounted = archive
            .for_inputs(inputs)
            .saturating_sub(counted_archive(inputs.len()));
        fee_for_inputs(inputs.len()).saturating_add(uncounted)
    })
}

pub(super) fn known_network_version(
    network_version: u32,
) -> WalletResult<&'static PlatformVersion> {
    PlatformVersion::get(network_version).map_err(|_| {
        PlatformWalletError::NetworkProtocolVersionUnsupported {
            network: network_version,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
        .before_dispatch()
    })
}

const SECP256K1_SIGNATURE_SIZE: usize = AddressWitness::P2PKH_SIGNATURE_SIZE;

const BLS12_381_SIGNATURE_SIZE: usize = 96;

fn proof_of_possession_size(key_type: KeyType) -> usize {
    match key_type {
        KeyType::ECDSA_SECP256K1 => SECP256K1_SIGNATURE_SIZE,
        KeyType::BLS12_381 => BLS12_381_SIGNATURE_SIZE,
        KeyType::ML_DSA_65 => ml_dsa_65::SIGNATURE_SIZE,
        KeyType::ML_DSA_44 => ml_dsa_44::SIGNATURE_SIZE,
        KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::SIGNATURE_SIZE,
        KeyType::ECDSA_P384 => ecdsa_p384::SIGNATURE_SIZE,
        KeyType::ML_DSA_65_ECDSA_P384 => ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE,
        KeyType::ECDSA_HASH160
        | KeyType::BIP13_SCRIPT_HASH
        | KeyType::EDDSA_25519_HASH160
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::ML_DSA_65_HASH256
        | KeyType::ML_DSA_65_ECDSA_P384_HASH256
        | KeyType::ML_KEM_768_ECDH_P384 => 0,
    }
}

pub(crate) fn identity_create_size_for_inputs<'a>(
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    output: Option<(PlatformAddress, Credits)>,
    user_fee_increase: UserFeeIncrease,
) -> impl Fn(
    &BTreeMap<PlatformAddress, Credits>,
    &BTreeMap<PlatformAddress, KeyType>,
) -> WalletResult<usize> {
    let public_keys: Vec<IdentityPublicKeyInCreation> = keys
        .into_iter()
        .map(|key| {
            let mut in_creation = IdentityPublicKeyInCreation::from(key);
            in_creation.set_signature(BinaryData::new(vec![
                0;
                proof_of_possession_size(
                    key.key_type()
                )
            ]));
            in_creation
        })
        .collect();
    move |inputs, p2pqkh_key_types| {
        let input_witnesses = inputs
            .keys()
            .map(|address| {
                AddressWitness::unsigned_placeholder(
                    address,
                    p2pqkh_key_types.get(address).copied(),
                )
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| {
                PlatformWalletError::AddressOperation(
                    "Internal selection error: a selected input has no witness of a known size"
                        .to_string(),
                )
            })?;
        let create = StateTransition::from(IdentityCreateFromAddressesTransition::from(
            IdentityCreateFromAddressesTransitionV0 {
                public_keys: public_keys.clone(),
                inputs: inputs
                    .iter()
                    .map(|(address, credits)| (*address, (AddressNonce::MAX, *credits)))
                    .collect(),
                output,
                fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                user_fee_increase,
                input_witnesses,
            },
        ));
        create
            .serialize_to_bytes()
            .map(|bytes| bytes.len())
            .map_err(|e| {
                PlatformWalletError::AddressOperation(format!(
                    "could not work out the size of the identity's registration: {e}"
                ))
            })
    }
}

/// The address signer of an identity create whose inputs the wallet selected
/// ([`IdentityFundingInputs::Auto`]): the caller's, refusing a witness that asks Platform to
/// store the input's public key (a `P2pqkh` witness with `store_public_key` set).
#[derive(Debug)]
pub(crate) struct NoStoredKeyAddressSigner<'a, S> {
    signer: &'a S,
    refused: AtomicBool,
}

impl<'a, S> NoStoredKeyAddressSigner<'a, S> {
    pub(crate) fn new(signer: &'a S) -> Self {
        Self {
            signer,
            refused: AtomicBool::new(false),
        }
    }

    pub(crate) fn refused_a_stored_key(&self) -> bool {
        self.refused.load(Ordering::Relaxed)
    }
}

#[async_trait]
impl<S: Signer<PlatformAddress>> Signer<PlatformAddress> for NoStoredKeyAddressSigner<'_, S> {
    async fn sign(&self, key: &PlatformAddress, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.signer.sign(key, data).await
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let witness = self.signer.sign_create_witness(key, data).await?;
        if witness.public_key_to_store().is_some() {
            self.refused.store(true, Ordering::Relaxed);
            return Err(ProtocolError::Generic(format!(
                "the address signer asked Platform to store the public key of input {key}, \
                 which automatic input selection does not reserve the fee for"
            )));
        }
        Ok(witness)
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        self.signer.can_sign_with(key)
    }
}

pub(crate) fn stored_input_key_refusal() -> PlatformWalletError {
    PlatformWalletError::AddressOperation(
        "The address signer asked Platform to store an input's public key, which costs more \
         than the fee automatic input selection leaves on the paying input; nothing was sent. \
         Sign without storing keys, or name the inputs and their amounts, leaving the first \
         input the cost of storing the key."
            .to_string(),
    )
    .before_dispatch()
}

/// Refuses the output of an address-funded identity registration when its address is of a type
/// that is no longer credited, with the consensus error a node gives the registration and marked
/// as made before anything was dispatched. It is judged at `sdk_version` and at
/// `network_version`, the version the network was just proved to run: an SDK pinned below the
/// network's version would otherwise sign and send what the network refuses, and one at that
/// version would refuse it itself only after both signers signed, as possibly sent. The inputs
/// are not checked: an address of any type stays spendable.
pub(crate) async fn refuse_uncreditable_output(
    output: Option<&(PlatformAddress, Credits)>,
    sdk_version: &PlatformVersion,
    network_version: u32,
) -> WalletResult<()> {
    let credited: Vec<&PlatformAddress> = output.iter().map(|(address, _)| address).collect();
    refuse_uncreditable_addresses(
        &credited,
        StateTransitionType::IdentityCreateFromAddresses,
        sdk_version,
        true,
        || std::future::ready(Ok(network_version)),
    )
    .await
    .map_err(PlatformWalletError::before_dispatch)
}

impl IdentityWallet {
    /// Register a new identity funded by Platform-address balances.
    ///
    /// Address-funded identity creation uses the `IdentityCreateFromAddressesTransition` on the SDK
    /// side (`put_with_address_funding`). Unlike the asset-lock path, no Core-chain transaction is
    /// built — the inputs are existing credits already committed to Platform under the caller's
    /// `PlatformPayment` (DIP-17) addresses.
    ///
    /// This method is a thin wrapper over `put_with_address_funding` plus
    /// `IdentityManager::add_identity`. The caller is responsible for constructing the placeholder
    /// `Identity` (its DIP-9 auth pubkeys) and both signers; the wallet struct carries no key
    /// material.
    ///
    /// Returns the registered identity alongside the proof-attested post-spend `AddressInfos` for
    /// the funding addresses. Prefer the composite [`PlatformWallet::register_from_addresses`],
    /// which feeds the returned `AddressInfos` through
    /// [`PlatformAddressWallet::reconcile_address_infos`] so the spent balances and advanced nonces
    /// are reflected locally without waiting for the next BLAST sync round.
    ///
    /// [`PlatformWallet::register_from_addresses`]:
    /// crate::wallet::PlatformWallet::register_from_addresses
    /// [`PlatformAddressWallet::reconcile_address_infos`]:
    /// crate::wallet::PlatformAddressWallet::reconcile_address_infos
    ///
    /// # Arguments
    ///
    /// * `identity` — fully-constructed placeholder identity (with
    ///   every auth pubkey already populated at its DIP-9 path, and
    ///   `id = Identifier::default()` — the SDK recomputes it from
    ///   the input-address map).
    /// * `inputs` — contributing addresses, each with the
    ///   `Credits` amount to spend. The on-chain nonces are fetched
    ///   automatically by the SDK right before submit (see
    ///   [`PutIdentity::put_with_address_funding_fetching_nonces`]),
    ///   so the caller doesn't need to maintain a nonce cache.
    /// * `output` — optional refund-style output pinning change to an
    ///   explicit platform address. `None` means no refund (any
    ///   residual goes into the new identity's balance).
    /// * `identity_index` — BIP-9 identity index (hardened) in the
    ///   key tree. Recorded on the `ManagedIdentity` stored in the
    ///   local `IdentityManager`; the caller's signer is expected to
    ///   have already bound it when deriving auth keys.
    /// * `identity_signer` — produces ECDSA signatures for keys that
    ///   appear on `identity.public_keys()`. Construction is the
    ///   caller's concern — seed-backed, hardware, remote signer,
    ///   whatever — the wallet struct carries no key material.
    /// * `input_address_signer` — produces ECDSA signatures for the
    ///   input [`PlatformAddress`]es. Same rationale as above.
    ///
    /// A failure with nothing sent ends the hold a provisioning keeps on `identity_index`
    /// ([`Self::provision_new_identity_keys`]), so the slot can be provisioned again.
    ///
    /// Returns the identity, the proved address infos and the proof's height, with what the
    /// wait for the identity create established ([`WriteStep::IdentityCreateFromAddresses`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn register_from_addresses<
        IS: Signer<IdentityPublicKey>,
        AS: Signer<PlatformAddress> + Send + Sync,
    >(
        &self,
        identity: &Identity,
        inputs: BTreeMap<PlatformAddress, Credits>,
        output: Option<(PlatformAddress, Credits)>,
        identity_index: u32,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<(Identity, dash_sdk::query_types::AddressInfos, u64)>> {
        let registered = self
            .register_from_addresses_at_slot(
                identity,
                inputs,
                output,
                identity_index,
                identity_signer,
                input_address_signer,
                settings,
            )
            .await;
        self.settle_identity_slot(identity_index, &registered);
        registered
    }

    #[allow(clippy::too_many_arguments)]
    async fn register_from_addresses_at_slot<
        IS: Signer<IdentityPublicKey>,
        AS: Signer<PlatformAddress> + Send + Sync,
    >(
        &self,
        identity: &Identity,
        inputs: BTreeMap<PlatformAddress, Credits>,
        output: Option<(PlatformAddress, Credits)>,
        identity_index: u32,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<(Identity, dash_sdk::query_types::AddressInfos, u64)>> {
        if inputs.is_empty() {
            // Refused before anything is fetched or sent, so a provisioning's hold on the slot
            // ends too.
            return Err(PlatformWalletError::InvalidIdentityData(
                "At least one input address is required".to_string(),
            )
            .before_dispatch());
        }

        let network_version =
            refuse_keys_the_network_refuses_now(&self.core.sdk, identity.public_keys().values())
                .await?;
        refuse_uncreditable_output(output.as_ref(), self.core.sdk.version(), network_version)
            .await?;

        // An operation sent with an unknown outcome may still spend from these addresses, with
        // the nonce this registration would sign.
        let gates: Vec<Gate> = inputs
            .keys()
            .map(|address| Gate::PlatformAddress(*address))
            .collect();
        self.core
            .outbox
            .ensure_gates_free(self.core.wallet_id, &gates)?;

        let waited = identity
            .put_with_address_funding_fetching_nonces_with_wait_result(
                &self.core.sdk,
                inputs,
                output,
                identity_signer,
                input_address_signer,
                settings,
            )
            .await
            .map_err(|e| {
                crate::error::preserve_signer_key_unavailable_or(e, |e| {
                    crate::error::promote_address_nonce_error(&e).unwrap_or_else(|| {
                        PlatformWalletError::InvalidIdentityData(format!(
                            "Failed to register identity from addresses: {}",
                            e
                        ))
                    })
                })
            })?;
        Ok(self
            .record_registration_from_addresses(identity, identity_index, waited)
            .await)
    }

    /// Takes the identity a registration from addresses registered into the wallet, at slot
    /// `identity_index`, and hands it back with the proved addresses, the proof's height and
    /// what the wait that returned `waited` established. `requested` is the identity as it was
    /// asked for, whose keys the registered one takes when the proof names none.
    pub(crate) async fn record_registration_from_addresses(
        &self,
        requested: &Identity,
        identity_index: u32,
        waited: TypedWaitResult<(Identity, dash_sdk::query_types::AddressInfos)>,
    ) -> Written<(Identity, dash_sdk::query_types::AddressInfos, u64)> {
        let ((mut registered_identity, address_infos), wait) = split_typed_wait(waited);
        let proof_height = wait.metadata.height;

        if registered_identity.public_keys().is_empty() {
            registered_identity.set_public_keys(requested.public_keys().clone());
        }
        let identity = registered_identity;

        // Platform already accepted the identity. Log local registration failures but return the
        // identity and address proofs so the caller can reconcile spent balances.
        {
            match self.core.ledger().write().await {
                Ok(mut info) => info.identity_manager.record_new_identity(
                    identity.clone(),
                    identity_index,
                    self.core.wallet_id,
                    NewIdentityKeyOrigin::unrecorded(),
                    "register_from_addresses",
                    &self.persister,
                ),
                Err(_) => {
                    tracing::warn!(
                        identity_id = %identity.id(),
                        "register_from_addresses: identity registered on Platform but wallet \
                         info was not found locally; skipping local persistence"
                    );
                }
            }
        }

        Written {
            value: (identity, address_infos, proof_height),
            evidence: WriteEvidence::waited(WriteStep::IdentityCreateFromAddresses, wait),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::prelude::*;
    use crate::test_support::signing::{identity, wallet_with_signing_keys};
    use crate::write_evidence::test_waits::{full_wait, EXECUTED_AT};
    use crate::PaymentDelivery;
    use dash_sdk::query_types::AddressInfos;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use std::assert_matches;

    /// An address signer that makes every witness a `P2pqkh` one, storing its public key or
    /// not.
    #[derive(Debug)]
    struct P2pqkhWitnessSigner {
        store_public_key: bool,
    }

    #[async_trait]
    impl Signer<PlatformAddress> for P2pqkhWitnessSigner {
        async fn sign(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            Ok(BinaryData::new(vec![1; 65]))
        }

        async fn sign_create_witness(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Ok(AddressWitness::P2pqkh {
                key_type: KeyType::ML_DSA_65,
                public_key: vec![2; ml_dsa_65::PUBLIC_KEY_SIZE].into(),
                signature: vec![3; ml_dsa_65::SIGNATURE_SIZE].into(),
                store_public_key: self.store_public_key,
            })
        }

        fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
            true
        }
    }

    /// What the wait for the identity create established reaches the caller whole, beside the
    /// identity, the proved addresses and the proof's height, and the identity is in the
    /// wallet.
    #[tokio::test]
    async fn should_return_the_evidence_of_a_registration_from_addresses_wait() {
        let wallet = wallet_with_signing_keys().await;
        let requested = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
            KeyType::ECDSA_SECP256K1,
        );
        // The proof names no key, so the registered identity takes the requested ones.
        let proved = fixtures::identity(Identifier::from([0xA1; 32]), BTreeMap::new());
        let address = PlatformAddress::P2pqkh([7; 32]);
        let infos = AddressInfos::from_iter([(address, None)]);

        let registered = wallet
            .identity()
            .record_registration_from_addresses(&requested, 5, full_wait((proved, infos.clone())))
            .await;

        let (registered_identity, proved_infos, proof_height) = registered.value;
        assert_eq!(registered_identity.id(), Identifier::from([0xA1; 32]));
        assert_eq!(registered_identity.public_keys(), requested.public_keys());
        assert_eq!(proved_infos, infos);
        assert_eq!(proof_height, EXECUTED_AT);
        assert_eq!(
            registered.evidence,
            WriteEvidence::waited(WriteStep::IdentityCreateFromAddresses, full_wait(()))
        );
        assert!(wallet
            .managed_identity_ids()
            .await
            .contains(&registered_identity.id()));
    }

    #[tokio::test]
    async fn should_refuse_a_witness_that_stores_its_inputs_public_key() {
        let address = PlatformAddress::P2pqkh([7; 32]);

        let storing = P2pqkhWitnessSigner {
            store_public_key: true,
        };
        let guarded = NoStoredKeyAddressSigner::new(&storing);
        assert!(!guarded.refused_a_stored_key());
        assert!(guarded
            .sign_create_witness(&address, b"signable")
            .await
            .is_err());
        assert!(guarded.refused_a_stored_key());

        let not_storing = P2pqkhWitnessSigner {
            store_public_key: false,
        };
        let guarded = NoStoredKeyAddressSigner::new(&not_storing);
        let witness = guarded
            .sign_create_witness(&address, b"signable")
            .await
            .unwrap();
        assert_eq!(witness.public_key_to_store(), None);
        assert!(!guarded.refused_a_stored_key());
        assert!(guarded.can_sign_with(&address));

        let refusal = stored_input_key_refusal();
        assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!refusal.is_retryable());
    }

    #[tokio::test]
    async fn should_refuse_an_output_of_a_type_no_longer_credited_as_not_sent() {
        let latest = PlatformVersion::latest();
        let before =
            PlatformVersion::get(PlatformAddress::P2pqkh([0; 32]).initial_protocol_version() - 1)
                .unwrap();
        for address in [
            PlatformAddress::P2pkh([1; 20]),
            PlatformAddress::P2sh([2; 20]),
        ] {
            // Whichever of the two is ahead, the SDK or the network it is pinned below.
            for sdk_version in [latest, before] {
                let refusal = refuse_uncreditable_output(
                    Some(&(address, 1_000_000)),
                    sdk_version,
                    latest.protocol_version,
                )
                .await
                .unwrap_err();

                assert_matches!(
                    refusal.consensus_error(),
                    Some(ConsensusError::BasicError(
                        BasicError::DeprecatedPlatformAddressTypeError(refused)
                    )) if refused.address() == &address,
                    "{address}: {refusal:?}"
                );
                assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
                assert!(!refusal.is_retryable());
            }

            refuse_uncreditable_output(
                Some(&(address, 1_000_000)),
                before,
                before.protocol_version,
            )
            .await
            .unwrap_or_else(|refusal| panic!("{address} is credited there: {refusal:?}"));
        }
    }

    #[tokio::test]
    async fn should_let_a_registration_with_a_credited_output_or_none_through() {
        let latest = PlatformVersion::latest();
        for output in [
            None,
            Some((PlatformAddress::P2pqkh([3; 32]), 1_000_000)),
            Some((PlatformAddress::P2pqsh([4; 32]), 1_000_000)),
        ] {
            refuse_uncreditable_output(output.as_ref(), latest, latest.protocol_version)
                .await
                .unwrap_or_else(|refusal| panic!("{output:?}: {refusal:?}"));
        }
    }

    #[tokio::test]
    async fn should_refuse_a_post_quantum_output_the_network_does_not_have_yet_as_not_sent() {
        let output = (PlatformAddress::P2pqkh([3; 32]), 1_000_000);
        let from = output.0.initial_protocol_version();

        let refusal =
            refuse_uncreditable_output(Some(&output), PlatformVersion::latest(), from - 1)
                .await
                .unwrap_err();

        assert_matches!(
            refusal.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::StateTransitionNotActiveError(_)
            )),
            "{refusal:?}"
        );
        assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
    }

    #[test]
    fn should_size_each_proof_of_possession_as_the_signer_makes_it() {
        for key_type in KeyType::all_key_types() {
            let size = proof_of_possession_size(key_type);
            assert_eq!(size == 0, !key_type.is_unique_key_type(), "{key_type}");
            if key_type.is_unique_key_type() && key_type.signs_with_private_key() {
                let signature = key_type
                    .sign_with_private_key(&vec![5; key_type.private_key_size()], b"signable bytes")
                    .unwrap();
                assert_eq!(size, signature.len(), "{key_type}");
            }
        }
    }
}
