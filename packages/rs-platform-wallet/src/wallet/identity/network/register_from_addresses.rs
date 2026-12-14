//! Register a new identity funded by platform addresses.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::identity::{Identity, KeyType};

use dash_sdk::platform::transition::put_identity::PutIdentity;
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
use dpp::state_transition::StateTransition;
use dpp::util::{ecdsa_p384, ml_dsa_44, ml_dsa_65, ml_dsa_65_ecdsa_p384, slh_dsa_sha2_128s};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

use crate::error::PlatformWalletError;
use crate::outbox::record::Gate;
use crate::wallet::identity::network::key_admission::refuse_keys_the_network_refuses_now;
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;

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
    /// the identity's keys at the network's protocol version.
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
) -> Result<impl Fn(usize) -> Credits, PlatformWalletError> {
    let platform_version = PlatformVersion::get(network_version).map_err(|_| {
        PlatformWalletError::NetworkProtocolVersionUnsupported {
            network: network_version,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
        .before_dispatch()
    })?;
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
    // A selection of more inputs than a transition takes is refused by the selector's cap.
    Ok(move |input_count: usize| fees.get(input_count).copied().unwrap_or(Credits::MAX))
}

/// The size of the recoverable ECDSA signature a secp256k1 key's proof of possession is: the
/// one a `P2pkh` witness carries.
const SECP256K1_SIGNATURE_SIZE: usize = AddressWitness::P2PKH_SIGNATURE_SIZE;

/// The size of a BLS12-381 signature, a compressed G2 point.
const BLS12_381_SIGNATURE_SIZE: usize = 96;

/// The size of the proof of possession an identity create carries for a key of `key_type`, as
/// the identity signer makes it: a signature by the key for a key of a unique type
/// (`KeyType::is_unique_key_type`, which `try_from_inputs_with_signer` signs), nothing for any
/// other. The match is exhaustive, so a key type added later does not compile until it is
/// placed.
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
        | KeyType::ML_KEM_768_ECDH_P384 => 0,
    }
}

/// The size, in bytes, of the signed address-funded identity create registering `keys`, with
/// `output`, submitted with `user_fee_increase`, for a selection of inputs: a function of the
/// inputs and the key type of each `P2pqkh` one among them, for automatic selection to hold a
/// selection to the size a state transition may have.
///
/// The size is that of the transition serialized in the form the SDK signs and checks
/// (`IdentityCreateFromAddressesTransitionV0` under `[DeductFromInput(0)]`), with each key's
/// proof of possession at its size ([`proof_of_possession_size`]) and each input's full witness
/// in place of its signature (`AddressWitness::unsigned_placeholder`: the witness that carries
/// the public key, the largest a `P2pqkh` input has). The nonce of every input is taken at its
/// largest, so it is never below the signed create's size. An input with no witness whose size
/// the address shows (a `P2pqkh` one missing from the key types, a `P2sh` or `P2pqsh` one) is an
/// internal error: automatic selection offers none.
pub(crate) fn identity_create_size_for_inputs<'a>(
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    output: Option<(PlatformAddress, Credits)>,
    user_fee_increase: UserFeeIncrease,
) -> impl Fn(
    &BTreeMap<PlatformAddress, Credits>,
    &BTreeMap<PlatformAddress, KeyType>,
) -> Result<usize, PlatformWalletError> {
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
///
/// The selection left the first input the fee by the estimate
/// (`IdentityCreateFromAddressesTransition::estimated_fee_for_keys`), which counts no stored
/// input key; storing an ML-DSA-65 key costs some fifty million credits more, which could leave
/// that input short. The wallet's own `P2pqkh` signer stores none. A refusal ends the signing,
/// so nothing is sent ([`Self::refused_a_stored_key`] tells the caller).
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

    /// Whether a witness was refused for asking to store its input's public key.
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

/// The refusal of an automatically funded identity create whose address signer asked to store
/// an input's public key ([`NoStoredKeyAddressSigner`]), made before anything was sent.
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

// ---------------------------------------------------------------------------
// Register identity from platform addresses
// ---------------------------------------------------------------------------

impl IdentityWallet {
    /// Register a new identity funded by Platform-address balances.
    ///
    /// Address-funded identity creation uses the
    /// `IdentityCreateFromAddressesTransition` on the SDK side
    /// (`put_with_address_funding`). Unlike the asset-lock path, no
    /// Core-chain transaction is built — the inputs are existing
    /// credits already committed to Platform under the caller's
    /// `PlatformPayment` (DIP-17) addresses.
    ///
    /// This method is a thin wrapper over `put_with_address_funding`
    /// plus `IdentityManager::add_identity`. The caller is
    /// responsible for constructing the placeholder `Identity` (its
    /// DIP-9 auth pubkeys) and both signers; the wallet struct
    /// carries no key material.
    ///
    /// Returns the registered identity alongside the proof-attested
    /// post-spend `AddressInfos` for the funding addresses. Prefer the
    /// composite [`PlatformWallet::register_from_addresses`], which feeds
    /// the returned `AddressInfos` through
    /// [`PlatformAddressWallet::reconcile_address_infos`] so the spent
    /// balances and advanced nonces are reflected locally without waiting
    /// for the next BLAST sync round.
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
    ) -> Result<(Identity, dash_sdk::query_types::AddressInfos, u64), PlatformWalletError> {
        if inputs.is_empty() {
            return Err(PlatformWalletError::InvalidIdentityData(
                "At least one input address is required".to_string(),
            ));
        }

        // Platform's admission rules for the keys at the protocol version the network proves
        // now, before the inputs are spent: a registration whose keys it refuses is charged to
        // them. From protocol version 16 it refuses a lasting classical master key.
        refuse_keys_the_network_refuses_now(&self.sdk, identity.public_keys().values()).await?;

        // An operation sent with an unknown outcome may still spend from
        // these addresses, with the nonce this registration would sign.
        let gates: Vec<Gate> = inputs
            .keys()
            .map(|address| Gate::PlatformAddress(*address))
            .collect();
        self.outbox.ensure_gates_free(self.wallet_id, &gates)?;

        // Route through the auto-fetching SDK variant so the caller
        // doesn't need to maintain its own nonce cache — Platform is
        // always the source of truth at submit time.
        let (mut registered_identity, address_infos, proof_height) = identity
            .put_with_address_funding_fetching_nonces(
                &self.sdk,
                inputs,
                output,
                identity_signer,
                input_address_signer,
                settings,
            )
            .await
            .map_err(|e| {
                // Preserve a structured key-unavailable signer failure (from the
                // identity signer) so the FFI boundary can still restore code 31;
                // otherwise fall through to the existing nonce-promotion /
                // stringifying wrapper unchanged.
                crate::error::preserve_signer_key_unavailable_or(e, |e| {
                    crate::error::promote_address_nonce_error(&e).unwrap_or_else(|| {
                        PlatformWalletError::InvalidIdentityData(format!(
                            "Failed to register identity from addresses: {}",
                            e
                        ))
                    })
                })
            })?;

        // The SDK return path for `put_with_address_funding_fetching_nonces`
        // can hand back an `Identity` whose `public_keys` map is empty
        // (the pre-broadcast stub doesn't echo the registered keys
        // back). The caller-built placeholder we just submitted IS the
        // canonical record of what the registration transition put on
        // chain — its `public_keys` was serialized into the state
        // transition that Platform just accepted. Copy it onto the
        // returned identity so the in-memory `ManagedIdentity` (and
        // every downstream auth-key check, e.g. the DPNS
        // HIGH/CRITICAL gate) sees the same set of keys without
        // waiting for the next identity-fetch round to repopulate
        // them. The state transition itself signed those exact keys,
        // so id (`Identifier`) reproducibility is preserved.
        if registered_identity.public_keys().is_empty() {
            registered_identity.set_public_keys(identity.public_keys().clone());
        }
        let identity = registered_identity;

        // Step 3 (best-effort): add the identity to the local manager
        // (with its HD index) so subsequent operations route through it.
        //
        // Platform has ALREADY accepted the registration, so a local
        // persistence failure must NOT propagate as `Err` — that would
        // suppress the `(identity, address_infos)` return the caller
        // needs to reconcile the spent funding-address balances, leaving
        // them stale even though the identity exists on chain. A missed
        // local add is not restored by a routine re-sync; see
        // `IdentityManager::record_new_identity`. This mirrors
        // the sibling `transfer_credits_to_addresses` / top-up flows,
        // which likewise treat post-acceptance local bookkeeping as
        // best-effort. This flow has no seed to check the keys against, so
        // a key of a type not stamped by type alone (`ML_DSA_65` among them)
        // takes no derivation breadcrumb here: it signs from the copy the host
        // stored until a load by index or a discovery scan finds the identity
        // by its post-quantum master key and checks its keys against the
        // seed, which gives them their breadcrumbs.
        {
            let mut wm = self.wallet_manager.write().await;
            match wm.get_wallet_info_mut(&self.wallet_id) {
                Some(info) => info.identity_manager.record_new_identity(
                    identity.clone(),
                    identity_index,
                    self.wallet_id,
                    NewIdentityKeyOrigin::unrecorded(),
                    "register_from_addresses",
                    &self.persister,
                ),
                None => {
                    tracing::warn!(
                        identity_id = %identity.id(),
                        "register_from_addresses: identity registered on Platform but wallet \
                         info was not found locally; skipping local persistence"
                    );
                }
            }
        }

        // The spent platform-address balances are reconciled by the
        // composite `PlatformWallet::register_from_addresses`, which routes
        // the returned `AddressInfos` (pinned at `proof_height`) through
        // the platform-address wallet's shared reconciliation seam.
        Ok((identity, address_infos, proof_height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PaymentDelivery;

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

    /// For inputs the wallet selected, a witness that asks Platform to store its input's public
    /// key is refused, and the refusal is recorded, so the registration reports it as made
    /// before anything was sent; a witness that stores none passes unchanged.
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
            .expect("a witness that stores nothing");
        assert_eq!(witness.public_key_to_store(), None);
        assert!(!guarded.refused_a_stored_key());
        assert!(guarded.can_sign_with(&address));

        let refusal = stored_input_key_refusal();
        assert_eq!(refusal.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!refusal.is_retryable());
    }

    /// A key's proof of possession is as large as the signature the identity signer makes with
    /// it, for every key type a private key signs for alone, and empty for a key type the create
    /// carries no proof for (one not unique).
    #[test]
    fn should_size_each_proof_of_possession_as_the_signer_makes_it() {
        for key_type in KeyType::all_key_types() {
            let size = proof_of_possession_size(key_type);
            assert_eq!(size == 0, !key_type.is_unique_key_type(), "{key_type}");
            if key_type.is_unique_key_type() && key_type.signs_with_private_key() {
                let signature = key_type
                    .sign_with_private_key(&[5; 32], b"signable bytes")
                    .expect("a signature");
                assert_eq!(size, signature.len(), "{key_type}");
            }
        }
    }
}
