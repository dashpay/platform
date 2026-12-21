//! State transition factories for strategy tests.
//!
//! This module provides functions to create various platform state transitions
//! used during strategy test execution. State transitions are the fundamental
//! units of change on the Dash Platform, representing actions like identity
//! creation, credit transfers, withdrawals, and key management.
//!
//! # Overview
//!
//! The functions in this module generate properly signed state transitions that
//! can be submitted to the platform. They handle:
//!
//! - **Asset lock proofs**: Creating instant asset lock transactions that fund
//!   new identities or top up existing ones
//! - **Identity creation**: Generating new identities with cryptographic keys
//! - **Identity updates**: Adding or disabling public keys
//! - **Credit operations**: Top-ups, withdrawals, and transfers between identities
//! - **Address operations**: Transfers to platform addresses
//!
//! # Fixtures vs. Production Code
//!
//! These functions create "fixture" data suitable for testing. They use hardcoded
//! values (like transaction IDs and signatures) that would not be valid on a real
//! network. This is intentional—strategy tests run against a controlled test
//! environment where these fixtures are accepted.
//!
//! # Signing
//!
//! All state transitions must be cryptographically signed. The functions in this
//! module use a [`SimpleSigner`] to manage keys and create signatures. The signer
//! must have access to the appropriate private keys for the identity performing
//! each action.

use dpp::address_funds::PlatformAddress;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey as SecretKey;
use dpp::dashcore::{
    bls_sig_utils::BLSSignature, hash_types::CycleHash, InstantLock, OutPoint, ScriptBuf,
    Transaction, TxIn, TxOut, Txid,
};
use dpp::dashcore::{Network, PrivateKey};
use dpp::identifier::Identifier;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::identity::KeyType::ECDSA_SECP256K1;
use dpp::identity::Purpose::{AUTHENTICATION, TRANSFER};
use dpp::identity::SecurityLevel::{CRITICAL, MASTER};
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::prelude::AssetLockProof;
use dpp::state_transition::identity_create_transition::methods::IdentityCreateTransitionMethodsV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::ProtocolError;

use dpp::native_bls::NativeBlsModule;
use dpp::state_transition::identity_topup_transition::methods::IdentityTopUpTransitionMethodsV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::{GetDataContractSecurityLevelRequirementFn, StateTransition};
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use rand::prelude::{IteratorRandom, StdRng};
use simple_signer::signer::SimpleSigner;

use crate::addresses_with_balance::AddressesWithBalance;
use crate::operations::AmountRange;
use crate::platform_addresses::add_random_creditable_address_key;
use crate::KeyMaps;
use dpp::dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
use dpp::dashcore::transaction::special_transaction::TransactionPayload;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::methods::IdentityCreditTransferToAddressesTransitionMethodsV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_credit_withdrawal_transition::MIN_CORE_FEE_PER_BYTE;
use rand::{Rng, SeedableRng};
use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;

/// Constructs an `AssetLockProof` representing an instant asset lock proof.
///
/// Asset locking is a mechanism that temporarily restricts the movement of assets within a blockchain system, often used in protocols that require certain collateral conditions to be met. The "instant asset lock" variant provides a quick way to lock assets without waiting for confirmations.
///
/// This function simulates the creation of an instant asset lock proof by combining a constructed transaction with its corresponding instant lock. The resultant `AssetLockProof` signifies the locking of the asset.
///
/// # Parameters
/// - `one_time_private_key`: A unique private key (`PrivateKey`) utilized for generating the underlying locking transaction.
///
/// # Returns
/// - `AssetLockProof`: An asset lock proof derived from the instant asset lock mechanism. Specifically, it contains:
///   1. An `InstantAssetLockProof`, composed of:
///      - An `InstantLock`, which represents the instant locking conditions.
///      - A `Transaction`, representing the transaction where the assets are locked.
///      - The index (`0` in this case) indicating which output in the transaction corresponds to the locked asset.
///
/// # Examples
/// ```ignore
/// let one_time_private_key = PrivateKey::from_str("some_valid_private_key").unwrap();
/// let asset_lock_proof = instant_asset_lock_proof_fixture(one_time_private_key);
/// ```
///
/// # Panics
/// This function may panic if there's an error in generating the underlying transaction or instant lock, typically due to the provided `one_time_private_key` or the hardcoded data within the helper functions.
pub fn instant_asset_lock_proof_fixture(one_time_private_key: PrivateKey) -> AssetLockProof {
    let transaction = instant_asset_lock_proof_transaction_fixture(one_time_private_key);

    let instant_lock = instant_asset_lock_is_lock_fixture(transaction.txid());

    let is_lock_proof = InstantAssetLockProof::new(instant_lock, transaction, 0);

    AssetLockProof::Instant(is_lock_proof)
}

/// Constructs an `AssetLockProof` with a dynamically determined amount.
///
/// Similar to [`instant_asset_lock_proof_fixture`], but the locked amount is
/// randomly selected from the provided range. This is useful for testing
/// scenarios with variable funding amounts.
///
/// # Parameters
/// - `one_time_private_key`: A unique private key for generating the locking transaction.
/// - `amount_range`: The inclusive range from which to randomly select the lock amount.
/// - `rng`: A mutable reference to a random number generator.
///
/// # Returns
/// An `AssetLockProof` with a randomly selected amount within the specified range.
pub fn instant_asset_lock_proof_fixture_with_dynamic_range(
    one_time_private_key: PrivateKey,
    amount_range: &AmountRange,
    rng: &mut StdRng,
) -> AssetLockProof {
    let transaction = instant_asset_lock_proof_transaction_fixture_with_dynamic_amount(
        one_time_private_key,
        amount_range,
        rng,
    );

    let instant_lock = instant_asset_lock_is_lock_fixture(transaction.txid());

    let is_lock_proof = InstantAssetLockProof::new(instant_lock, transaction, 0);

    AssetLockProof::Instant(is_lock_proof)
}

/// Constructs a fixture of a `Transaction` representing an instant asset lock proof.
///
/// The `Transaction` structure is a basic unit of data in a blockchain, recording the transfer of assets between parties.
///
/// This function simulates the creation of a transaction where assets are locked using an "instant asset lock" mechanism, typically used in systems that support locking assets immediately upon transaction broadcast without waiting for confirmations.
///
/// # Parameters
/// - `one_time_private_key`: A unique private key (`PrivateKey`) to be used for generating the locking transaction. This key typically corresponds to a one-time address where assets will be locked.
///
/// # Returns
/// - `Transaction`: A constructed transaction with a specific structure:
///   - An input that spends from a predetermined `Txid` and address.
///   - Three outputs:
///     1. A burn output, which is an `OP_RETURN` output containing the hash of the one-time public key, effectively "locking" the assets.
///     2. A change output, which returns unspent assets to the original sender's address.
///     3. An unrelated burn output with arbitrary data.
///
/// # Examples
/// ```ignore
/// let one_time_private_key = PrivateKey::from_str("some_valid_private_key").unwrap();
/// let transaction = instant_asset_lock_proof_transaction_fixture(one_time_private_key);
/// ```
///
/// # Panics
/// This function may panic if there's an error in converting the hardcoded strings to their respective types (`PrivateKey`, `Txid`).
pub fn instant_asset_lock_proof_transaction_fixture(
    one_time_private_key: PrivateKey,
) -> Transaction {
    let private_key_hex = "cSBnVM4xvxarwGQuAfQFwqDg9k5tErHUHzgWsEfD4zdwUasvqRVY";
    let private_key = PrivateKey::from_str(private_key_hex).unwrap();
    let public_key = private_key.public_key();
    let public_key_hash = public_key.pubkey_hash();
    //let from_address = Address::p2pkh(&public_key, Network::Testnet);
    let one_time_public_key = one_time_private_key.public_key();

    // We are going to fund 1 Dash and
    // assume that input has 100005000
    // 5000 will be returned back

    let input_txid =
        Txid::from_str("a477af6b2667c29670467e4e0728b685ee07b240235771862318e29ddbe58458").unwrap();

    let input_outpoint = OutPoint::new(input_txid, 0);

    let input = TxIn {
        previous_output: input_outpoint,
        script_sig: ScriptBuf::new_p2pkh(&public_key_hash),
        sequence: 0,
        witness: Default::default(),
    };

    let one_time_key_hash = one_time_public_key.pubkey_hash();

    let funding_output = TxOut {
        value: 100000000, // 1 Dash
        script_pubkey: ScriptBuf::new_p2pkh(&one_time_key_hash),
    };

    let burn_output = TxOut {
        value: 100000000, // 1 Dash
        script_pubkey: ScriptBuf::new_op_return(&[]),
    };

    let change_output = TxOut {
        value: 5000,
        script_pubkey: ScriptBuf::new_p2pkh(&public_key_hash),
    };

    let payload = TransactionPayload::AssetLockPayloadType(AssetLockPayload {
        version: 0,
        credit_outputs: vec![funding_output],
    });

    Transaction {
        version: 3,
        lock_time: 0,
        input: vec![input],
        output: vec![burn_output, change_output],
        special_transaction_payload: Some(payload),
    }
}

/// Constructs a `Transaction` for an instant asset lock with a dynamic amount.
///
/// Similar to [`instant_asset_lock_proof_transaction_fixture`], but the funding
/// amount is randomly selected from the provided range rather than using a
/// fixed 1 Dash value.
///
/// # Parameters
/// - `one_time_private_key`: A unique private key for the locking transaction.
/// - `amount_range`: The inclusive range from which to randomly select the amount.
/// - `rng`: A mutable reference to a random number generator.
///
/// # Returns
/// A `Transaction` with the funding output set to a random amount within the range.
///
/// # Note
/// If `amount_range.start() == amount_range.end()`, the exact value is used
/// without consuming randomness from the RNG.
pub fn instant_asset_lock_proof_transaction_fixture_with_dynamic_amount(
    one_time_private_key: PrivateKey,
    amount_range: &AmountRange,
    rng: &mut StdRng,
) -> Transaction {
    let private_key_hex = "cSBnVM4xvxarwGQuAfQFwqDg9k5tErHUHzgWsEfD4zdwUasvqRVY";
    let private_key = PrivateKey::from_str(private_key_hex).unwrap();
    let public_key = private_key.public_key();
    let public_key_hash = public_key.pubkey_hash();
    //let from_address = Address::p2pkh(&public_key, Network::Testnet);
    let one_time_public_key = one_time_private_key.public_key();

    // We are going to fund 1 Dash and
    // assume that input has 100005000
    // 5000 will be returned back

    let input_txid =
        Txid::from_str("a477af6b2667c29670467e4e0728b685ee07b240235771862318e29ddbe58458").unwrap();

    let input_outpoint = OutPoint::new(input_txid, 0);

    let input = TxIn {
        previous_output: input_outpoint,
        script_sig: ScriptBuf::new_p2pkh(&public_key_hash),
        sequence: 0,
        witness: Default::default(),
    };

    let one_time_key_hash = one_time_public_key.pubkey_hash();

    let value_amount = if amount_range.start() == amount_range.end() {
        *amount_range.start() //avoid using rng if possible
    } else {
        rng.gen_range(amount_range.clone())
    };

    let funding_output = TxOut {
        value: value_amount,
        script_pubkey: ScriptBuf::new_p2pkh(&one_time_key_hash),
    };

    let burn_output = TxOut {
        value: value_amount,
        script_pubkey: ScriptBuf::new_op_return(&[]),
    };

    let change_output = TxOut {
        value: 5000,
        script_pubkey: ScriptBuf::new_p2pkh(&public_key_hash),
    };

    let payload = TransactionPayload::AssetLockPayloadType(AssetLockPayload {
        version: 0,
        credit_outputs: vec![funding_output],
    });

    Transaction {
        version: 3,
        lock_time: 0,
        input: vec![input],
        output: vec![burn_output, change_output],
        special_transaction_payload: Some(payload),
    }
}

/// Constructs a fixture of `InstantLock` representing an instant asset lock.
///
/// The `InstantLock` structure is often used in blockchain systems to represent a condition where funds (or assets) are locked instantly, making them non-spendable until a specified condition is met or the lock duration expires.
///
/// This function is particularly useful in testing scenarios where you need to generate predictable instant asset locks.
///
/// # Parameters
/// - `tx_id`: The transaction ID (`Txid`) for which this instant lock is being created.
///
/// # Returns
/// - `InstantLock`: A constructed `InstantLock` with predefined values for version, inputs, cyclehash, and signature, but with the `tx_id` as provided in the function argument.
///
/// # Examples
/// ```ignore
/// let tx_id = Txid::from_str("some_valid_tx_id").unwrap();
/// let instant_lock = instant_asset_lock_is_lock_fixture(tx_id);
/// ```
///
/// # Panics
/// This function may panic if there's an error in converting the hardcoded strings to their respective types (`Txid`, `CycleHash`, and `BLSSignature`).
pub fn instant_asset_lock_is_lock_fixture(tx_id: Txid) -> InstantLock {
    InstantLock {
        version: 1,
        inputs: vec![
            OutPoint { txid: Txid::from_str("6e200d059fb567ba19e92f5c2dcd3dde522fd4e0a50af223752db16158dabb1d").unwrap(), vout: 0 }
        ],
        txid: tx_id,
        cyclehash: CycleHash::from_str("7c30826123d0f29fe4c4a8895d7ba4eb469b1fafa6ad7b23896a1a591766a536").unwrap(),
        signature: BLSSignature::from_str("8967c46529a967b3822e1ba8a173066296d02593f0f59b3a78a30a7eef9c8a120847729e62e4a32954339286b79fe7590221331cd28d576887a263f45b595d499272f656c3f5176987c976239cac16f972d796ad82931d532102a4f95eec7d80").unwrap(),
    }
}

/// Constructs a state transition for topping up the balance of a given identity.
///
/// The function achieves this by doing the following:
/// 1. It generates a random public and private key pair using the ECDSA_SECP256K1 algorithm.
/// 2. It uses the generated private key to create an asset lock proof. This proves the commitment of some asset (e.g., Dash) which will be used to top up the identity.
/// 3. Using the identity and the asset lock proof, it constructs the identity top-up state transition.
///
/// # Parameters
/// - `rng`: A mutable reference to a random number generator, used for generating the new public and private key pair.
/// - `identity`: A reference to the identity that needs its balance to be topped up.
/// - `platform_version`: A reference to the platform version for compatibility purposes.
///
/// # Returns
/// - `StateTransition`: A constructed and signed state transition that represents the identity top-up action.
///
/// # Examples
/// ```ignore
/// let top_up_transition = create_identity_top_up_transition(
///     &mut rng,
///     &identity,
///     &platform_version,
/// );
/// ```
///
/// # Panics
/// This function may panic under the following conditions:
/// - If there's an error during the random key generation.
/// - If there's an error in converting the generated public key to its private counterpart.
/// - If there's an error during the creation of the identity top-up transition.
pub fn create_identity_top_up_transition(
    identity: &Identity,
    asset_lock_proofs: &mut Vec<(AssetLockProof, PrivateKey)>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    if let Some(proof_and_pk) = asset_lock_proofs.pop() {
        let (asset_lock_proof, private_key) = proof_and_pk;
        let pk_bytes = private_key.to_bytes();

        IdentityTopUpTransition::try_from_identity_with_private_key(
            identity,
            asset_lock_proof,
            pk_bytes.as_ref(),
            0,
            platform_version,
            None,
        )
        .map_err(|e| ProtocolError::Generic(format!("Error creating top up transition: {:?}", e)))
    } else {
        Err(ProtocolError::Generic(
            "No asset lock proofs available for create_identity_top_up_transition".to_string(),
        ))
    }
}

/// The key types a test identity may sign a state transition with: the types Platform accepts as
/// the signing key of an identity-signed transition, the post-quantum ones included. Strategies
/// pick a signing key by purpose and security level, and from protocol version 16 the keys of a
/// new identity are post-quantum. `EDDSA_25519_HASH160` and `BIP13_SCRIPT_HASH` are left out:
/// Platform refuses either as a transition's signing key, so picking one would only build a
/// refused transition, though `SimpleSigner` can sign with an `EDDSA_25519_HASH160` key.
pub fn signing_key_types() -> HashSet<KeyType> {
    HashSet::from([
        KeyType::ECDSA_SECP256K1,
        KeyType::BLS12_381,
        KeyType::ECDSA_HASH160,
        KeyType::ML_DSA_65,
        KeyType::SLH_DSA_SHA2_128S,
        KeyType::ML_DSA_65_HASH256,
        KeyType::ECDSA_P384,
        KeyType::ML_DSA_65_ECDSA_P384,
        KeyType::ML_DSA_44,
    ])
}

/// Whether a transition may add `key` at `platform_version`, as far as its key type goes: DPP's
/// own decision ([`IdentityPublicKeyInCreation::key_type_may_be_added`]).
fn key_type_may_be_added(key: &IdentityPublicKey, platform_version: &PlatformVersion) -> bool {
    IdentityPublicKeyInCreation::key_type_may_be_added(
        key.key_type(),
        key.purpose(),
        key.security_level(),
        key.expires_at().is_some(),
        platform_version,
    )
    .expect("expected a known structure check generation")
}

/// Replaces each of `keys` that a transition may no longer add at `platform_version` with one it
/// may, of the same id, purpose, security level and bounds. A key that signs becomes an
/// ML_DSA_65_HASH256 key, the hash of an ML-DSA-65 key: 32 bytes with no proof of possession, so
/// an identity create stays about the size it was with ECDSA keys and as many fit in a block as
/// before; a transition signed with one carries the 1,952 byte public key in front of its
/// signature. An ENCRYPTION or DECRYPTION key, which a signing key cannot serve, becomes an
/// ECDSA_SECP256K1 key where the version admits one for that purpose. Before protocol version 16
/// the keys are given back as they are.
pub fn make_keys_addable(
    keys: Vec<(IdentityPublicKey, [u8; 32])>,
    rng: &mut StdRng,
    platform_version: &PlatformVersion,
) -> Vec<(IdentityPublicKey, [u8; 32])> {
    if !IdentityPublicKey::new_classical_keys_are_refused(platform_version) {
        return keys;
    }
    keys.into_iter()
        .map(|(key, private_key)| {
            if key_type_may_be_added(&key, platform_version) {
                return (key, private_key);
            }
            let key_type = if matches!(key.purpose(), Purpose::ENCRYPTION | Purpose::DECRYPTION) {
                KeyType::ECDSA_SECP256K1
            } else {
                KeyType::ML_DSA_65_HASH256
            };
            IdentityPublicKey::random_key_with_known_attributes(
                key.id(),
                rng,
                key.purpose(),
                key.security_level(),
                key_type,
                key.contract_bounds().cloned(),
                platform_version,
            )
            .expect("expected a post-quantum key")
        })
        .collect()
}

/// [`make_keys_addable`] for the keys of `identity`: each replaced key takes its place in the
/// identity, and `signer` gets its private key in place of the replaced key's. The identity's
/// keys are filed again under their ids, which callers may have changed after the keys were
/// filed.
pub fn make_identity_keys_addable(
    identity: &mut Identity,
    signer: &mut SimpleSigner,
    rng: &mut StdRng,
    platform_version: &PlatformVersion,
) {
    if !IdentityPublicKey::new_classical_keys_are_refused(platform_version) {
        return;
    }
    let (kept, to_replace): (Vec<IdentityPublicKey>, Vec<IdentityPublicKey>) = identity
        .public_keys()
        .values()
        .cloned()
        .partition(|key| key_type_may_be_added(key, platform_version));
    let mut public_keys: BTreeMap<KeyID, IdentityPublicKey> =
        kept.into_iter().map(|key| (key.id(), key)).collect();
    // A replaced key leaves the identity, so its private key leaves the signer too: the signer
    // holds the keys of the identities it signs for, and no others.
    for key in &to_replace {
        signer.private_keys.remove(key);
        signer.private_keys_in_creation.remove(key);
        signer.private_keys_of_other_sizes.remove(key);
    }
    let to_replace = to_replace.into_iter().map(|key| (key, [0u8; 32])).collect();
    for (key, private_key) in make_keys_addable(to_replace, rng, platform_version) {
        signer.add_identity_public_key(key.clone(), private_key);
        public_keys.insert(key.id(), key);
    }
    identity.set_public_keys(public_keys);
}

/// Creates a state transition for updating an identity by adding a specified number of new public authentication keys.
///
/// This function performs the following key steps:
/// 1. Increments the revision of the identity to represent a new version.
/// 2. Generates a specified number (`count`) of random public authentication keys.
/// 3. Extends the signer with these generated keys.
/// 4. Constructs the identity update state transition incorporating these new keys.
///
/// # Parameters
/// - `identity`: A mutable reference to the identity being updated.
/// - `count`: The number of new authentication public keys to be added to the identity.
/// - `signer`: A mutable reference to the signer, used for creating cryptographic signatures and managing key data.
/// - `rng`: A mutable reference to a random number generator, used for generating the new public authentication keys.
/// - `platform_version`: A reference to the platform version for compatibility purposes.
///
/// # Returns
/// - `(StateTransition, (Identifier, Vec<IdentityPublicKey>))`: A tuple consisting of:
///   * The constructed and signed state transition representing the identity update.
///   * An identifier of the identity being updated.
///   * A vector of the newly added public authentication keys.
///
/// # Examples
/// ```ignore
/// let (update_transition, (id, added_keys)) = create_identity_update_transition_add_keys(
///     &mut identity,
///     2,
///     &mut signer,
///     &mut rng,
///     &platform_version,
/// );
/// ```
///
/// # Panics
/// This function may panic under the following conditions:
/// - If the identity does not have a master key.
/// - If there's an error during the random key generation.
/// - If there's an error during the creation of the identity update transition.
pub async fn create_identity_update_transition_add_keys(
    identity: &mut Identity,
    count: u16,
    keys_already_added_this_block_count: u32,
    identity_nonce_counter: &mut BTreeMap<Identifier, u64>,
    signer: &mut SimpleSigner,
    rng: &mut StdRng,
    platform_version: &PlatformVersion,
) -> (StateTransition, (Identifier, Vec<IdentityPublicKey>)) {
    let start_id = (identity
        .public_keys()
        .values()
        .map(|pk| pk.id())
        .max()
        .expect("Expected a max public key id")
        + keys_already_added_this_block_count
        + 1) as KeyID;

    let keys = IdentityPublicKey::random_authentication_keys_with_private_keys_with_rng(
        start_id,
        count as u32,
        rng,
        platform_version,
    )
    .expect("expected to get random keys");
    let keys = make_keys_addable(keys, rng, platform_version);

    let add_public_keys: Vec<IdentityPublicKey> = keys.iter().map(|(key, _)| key.clone()).collect();
    signer.private_keys_in_creation.extend(keys);
    let master_key_id = *identity
        .public_keys()
        .iter()
        .find(|(_, key)| key.security_level() == MASTER)
        .expect("expected to have a master key")
        .0;

    let identity_nonce = identity_nonce_counter.entry(identity.id()).or_default();
    *identity_nonce += 1;

    // Bump revision before creating state transition - the transition uses identity.revision() directly
    identity.bump_revision();

    let state_transition = IdentityUpdateTransition::try_from_identity_with_signer(
        identity,
        &master_key_id,
        add_public_keys.clone(),
        vec![],
        *identity_nonce,
        0,
        signer,
        platform_version,
        None,
    )
    .await
    .expect("expected to create an AddKeys transition");

    (state_transition, (identity.id(), add_public_keys))
}

/// Creates a state transition for updating an identity by disabling a certain number of its public keys.
///
/// This function performs the following key steps:
/// 1. Increments the revision of the identity to represent a new version.
/// 2. Filters the identity's public keys to identify those which are not disabled, except for the
///    master key or critical authentication keys using ECDSA_SECP256K1.
/// 3. Randomly selects a set of keys based on the provided count to disable.
/// 4. Marks these keys as disabled using the given block time.
/// 5. Constructs the identity update state transition with the changes.
///
/// # Parameters
/// - `identity`: A mutable reference to the identity being updated.
/// - `count`: The number of keys that should be disabled.
/// - `block_time`: The block timestamp to set as the disabled timestamp for keys.
/// - `signer`: A mutable reference to the signer utilized to create the cryptographic signature for
///   the state transition.
/// - `rng`: A mutable reference to a random number generator, used for selecting which keys to disable.
/// - `platform_version`: A reference to the platform version for compatibility purposes.
///
/// # Returns
/// - `Option<StateTransition>`: The constructed and signed state transition representing the identity update.
///   Returns `None` if there are no keys that can be disabled.
///
/// # Examples
/// ```ignore
/// let update_transition = create_identity_update_transition_disable_keys(
///     &mut identity,
///     2,
///     current_block_time,
///     &mut signer,
///     &mut rng,
///     &platform_version,
/// );
/// ```
///
/// # Panics
/// This function may panic under the following conditions:
/// - If the identity does not have a master key.
/// - If there's an error during the creation of the identity update transition.
pub async fn create_identity_update_transition_disable_keys(
    identity: &mut Identity,
    count: u16,
    identity_nonce_counter: &mut BTreeMap<Identifier, u64>,
    block_time: u64,
    signer: &mut SimpleSigner,
    rng: &mut StdRng,
    platform_version: &PlatformVersion,
) -> Option<StateTransition> {
    // we want to find keys that are not disabled
    let key_ids_we_could_disable = identity
        .public_keys()
        .iter()
        .filter(|(_, key)| {
            key.disabled_at().is_none()
                && (key.security_level() != MASTER
                    && !(key.security_level() == CRITICAL
                        && key.purpose() == AUTHENTICATION
                        && key.key_type() == ECDSA_SECP256K1))
                && key.purpose() != TRANSFER
        })
        .map(|(key_id, _)| *key_id)
        .collect::<Vec<_>>();

    if key_ids_we_could_disable.is_empty() {
        return None;
    }
    let indices: Vec<_> = (0..key_ids_we_could_disable.len()).choose_multiple(rng, count as usize);

    let key_ids_to_disable: Vec<_> = indices
        .into_iter()
        .map(|index| key_ids_we_could_disable[index])
        .collect();

    identity
        .public_keys_mut()
        .iter_mut()
        .for_each(|(key_id, key)| {
            if key_ids_to_disable.contains(key_id) {
                key.set_disabled_at(block_time);
            }
        });

    let master_key = identity
        .public_keys()
        .values()
        .find(|key| key.security_level() == MASTER)
        .expect("expected to have a master key")
        .clone();

    let identity_nonce = identity_nonce_counter.entry(identity.id()).or_default();
    *identity_nonce += 1;

    // Bump revision before creating state transition - the transition uses identity.revision() directly
    identity.bump_revision();

    // Built by hand rather than through `IdentityUpdateTransition::try_from_identity_with_signer`:
    // that builder applies DIP-11's client-side policy and refuses to disable the last key of a
    // security level, which consensus accepts for every level but MASTER and these tests must
    // keep exercising. The fields and signature match what the builder produces otherwise.
    let serialization_version = platform_version
        .dpp
        .state_transition_serialization_versions
        .identity_update_state_transition
        .default_current_version;
    assert_eq!(
        serialization_version, 0,
        "strategy tests build identity updates in serialization version 0 only"
    );
    let mut state_transition: StateTransition = IdentityUpdateTransitionV0 {
        signature: Default::default(),
        signature_public_key_id: 0,
        identity_id: identity.id(),
        revision: identity.revision(),
        nonce: *identity_nonce,
        add_public_keys: vec![],
        disable_public_keys: key_ids_to_disable,
        user_fee_increase: 0,
    }
    .into();
    state_transition
        .sign_external(
            &master_key,
            signer,
            None::<GetDataContractSecurityLevelRequirementFn>,
        )
        .await
        .expect("expected to sign a DisableKeys transition");

    Some(state_transition)
}

/// Creates a state transition for an identity's credit withdrawal, with a potential
/// output address based on the identity's capabilities.
///
/// This function generates a state transition representing the withdrawal of credits from
/// an identity. It first checks if the identity has a suitable withdrawal address. If so,
/// there is a 50% chance that the withdrawal will be sent to the identity's transfer key.
/// Otherwise, it will create a withdrawal transition with a random output address.
///
/// # Parameters
/// - `identity`: A mutable reference to the identity making the withdrawal.
/// - `identity_nonce_counter`: A mutable reference to a BTreeMap that tracks the nonce for
///   each identity, ensuring unique transaction identifiers.
/// - `signer`: A mutable reference to the signer used to create the cryptographic signature for
///   the state transition.
/// - `rng`: A mutable reference to a random number generator, used for generating the random
///   Pay-To-Script-Hash (P2SH) when creating a withdrawal with an output address.
///
/// # Returns
/// - `StateTransition`: The constructed state transition representing the identity's credit
///   withdrawal.
///
/// # Examples
/// ```ignore
/// let withdrawal_transition = create_identity_withdrawal_transition(
///     &mut identity,
///     &mut identity_nonce_counter,
///     &mut signer,
///     &mut rng,
/// );
/// ```
///
/// # Panics
/// This function may panic under the following conditions:
/// - If the identity does not have a suitable withdrawal address or key for signing.
pub async fn create_identity_withdrawal_transition(
    identity: &mut Identity,
    amount_range: AmountRange,
    identity_nonce_counter: &mut BTreeMap<Identifier, u64>,
    signer: &mut SimpleSigner,
    rng: &mut StdRng,
) -> StateTransition {
    let has_withdrawal_address = identity
        .get_first_public_key_matching(
            Purpose::TRANSFER,
            HashSet::from([SecurityLevel::CRITICAL]),
            HashSet::from([KeyType::ECDSA_HASH160, KeyType::BIP13_SCRIPT_HASH]),
            false,
        )
        .is_some();
    if has_withdrawal_address && rng.gen_bool(0.5) {
        // We can send it to the withdrawal address
        create_identity_withdrawal_transition_sent_to_identity_transfer_key(
            identity,
            amount_range,
            identity_nonce_counter,
            signer,
            rng,
        )
        .await
    } else {
        create_identity_withdrawal_transition_with_output_address(
            identity,
            amount_range,
            identity_nonce_counter,
            signer,
            rng,
        )
        .await
    }
}

/// Creates a state transition for an identity's credit withdrawal directed to its
/// transfer key.
///
/// This function generates a state transition representing the withdrawal of credits from
/// an identity. The withdrawal amount is set to 0.001 Dash. It increments the identity's
/// nonce and constructs the withdrawal transition. The transition is then signed using the
/// identity's authentication key for validity and authenticity.
///
/// # Parameters
/// - `identity`: A mutable reference to the identity making the withdrawal.
/// - `identity_nonce_counter`: A mutable reference to a BTreeMap that tracks the nonce for
///   each identity, ensuring unique transaction identifiers.
/// - `signer`: A mutable reference to the signer used to create the cryptographic signature for
///   the state transition.
///
/// # Returns
/// - `StateTransition`: The constructed and signed state transition representing the identity's
///   credit withdrawal directed to its transfer key.
///
/// # Examples
/// ```ignore
/// let withdrawal_transition = create_identity_withdrawal_transition_sent_to_identity_transfer_key(
///     &mut identity,
///     &mut identity_nonce_counter,
///     &mut signer,
/// );
/// ```
///
/// # Panics
/// This function may panic under the following conditions:
/// - If the identity does not have a suitable authentication key for signing.
/// - If there's an error during the signing process.
pub async fn create_identity_withdrawal_transition_sent_to_identity_transfer_key(
    identity: &mut Identity,
    amount_range: AmountRange,
    identity_nonce_counter: &mut BTreeMap<Identifier, u64>,
    signer: &mut SimpleSigner,
    rng: &mut StdRng,
) -> StateTransition {
    let nonce = identity_nonce_counter.entry(identity.id()).or_default();
    *nonce += 1;
    let mut withdrawal: StateTransition = IdentityCreditWithdrawalTransitionV1 {
        identity_id: identity.id(),
        amount: rng.gen_range(amount_range),
        core_fee_per_byte: MIN_CORE_FEE_PER_BYTE,
        pooling: Pooling::Never,
        output_script: None,
        nonce: *nonce,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: Default::default(),
    }
    .into();

    let identity_public_key = identity
        .get_first_public_key_matching(
            Purpose::AUTHENTICATION,
            HashSet::from([SecurityLevel::MASTER]),
            signing_key_types(),
            false,
        )
        .expect("expected to get a signing key");

    withdrawal
        .sign_external(
            identity_public_key,
            signer,
            None::<GetDataContractSecurityLevelRequirementFn>,
        )
        .await
        .expect("expected to sign withdrawal");

    withdrawal
}

/// Creates a state transition for an identity's credit withdrawal directed to a specified
/// output address.
///
/// This function generates a state transition representing the withdrawal of credits from
/// an identity. The withdrawal amount is set to 0.001 Dash. It increments the identity's
/// nonce and constructs the withdrawal transition, which includes a random P2SH output address.
/// The transition is then signed using the identity's transfer key for validity and authenticity.
///
/// # Parameters
/// - `identity`: A mutable reference to the identity making the withdrawal.
/// - `identity_nonce_counter`: A mutable reference to a BTreeMap that tracks the nonce for
///   each identity, ensuring unique transaction identifiers.
/// - `signer`: A mutable reference to the signer used to create the cryptographic signature for
///   the state transition.
/// - `rng`: A mutable reference to a random number generator, used for generating the random
///   Pay-To-Script-Hash (P2SH).
///
/// # Returns
/// - `StateTransition`: The constructed and signed state transition representing the identity's
///   credit withdrawal directed to the specified output address.
///
/// # Examples
/// ```ignore
/// let withdrawal_transition = create_identity_withdrawal_transition_with_output_address(
///     &mut identity,
///     &mut identity_nonce_counter,
///     &mut signer,
///     &mut rng,
/// );
/// ```
///
/// # Panics
/// This function may panic under the following conditions:
/// - If the identity does not have a suitable transfer key for signing.
/// - If there's an error during the signing process.
pub async fn create_identity_withdrawal_transition_with_output_address(
    identity: &mut Identity,
    amount_range: AmountRange,
    identity_nonce_counter: &mut BTreeMap<Identifier, u64>,
    signer: &mut SimpleSigner,
    rng: &mut StdRng,
) -> StateTransition {
    let nonce = identity_nonce_counter.entry(identity.id()).or_default();
    *nonce += 1;
    let mut withdrawal: StateTransition = IdentityCreditWithdrawalTransitionV1 {
        identity_id: identity.id(),
        amount: rng.gen_range(amount_range),
        core_fee_per_byte: MIN_CORE_FEE_PER_BYTE,
        pooling: Pooling::Never,
        output_script: if rng.gen_bool(0.5) {
            Some(CoreScript::random_p2pkh(rng))
        } else {
            Some(CoreScript::random_p2sh(rng))
        },
        nonce: *nonce,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: Default::default(),
    }
    .into();

    let identity_public_key = identity
        .get_first_public_key_matching(
            Purpose::TRANSFER,
            HashSet::from([SecurityLevel::CRITICAL]),
            signing_key_types(),
            false,
        )
        .expect("expected to get a signing key");

    withdrawal
        .sign_external(
            identity_public_key,
            signer,
            None::<GetDataContractSecurityLevelRequirementFn>,
        )
        .await
        .expect("expected to sign withdrawal");

    withdrawal
}

/// Creates a state transition for transferring credits between two identities.
///
/// This function generates a state transition that represents the transfer of a specified
/// amount of credits from one identity (`identity`) to another (`recipient`).
/// After constructing the transition, it's then signed using the sender's (identity's)
/// authentication key to ensure its validity and authenticity.
///
/// # Parameters
/// - `identity`: A reference to the identity that is the sender of the credit transfer.
/// - `recipient`: A reference to the identity that is the recipient of the credit transfer.
/// - `signer`: A mutable reference to a signer, used for creating the cryptographic signature
///   for the state transition.
/// - `amount`: The number of credits to be transferred from the sender to the recipient.
///
/// # Returns
/// - `StateTransition`: The constructed and signed state transition representing the credit transfer
///   between the two specified identities.
///
/// # Examples
/// ```ignore
/// let transfer_transition = create_identity_credit_transfer_transition(
///     &sender_identity,
///     &recipient_identity,
///     &mut signer,
///     1000,
/// );
/// ```
///
/// # Panics
/// This function may panic under the following conditions:
/// - If the sender's identity does not have a suitable authentication key available for signing.
/// - If there's an error during the signing process.
pub async fn create_identity_credit_transfer_transition(
    identity: &Identity,
    recipient: &Identity,
    identity_nonce_counter: &mut BTreeMap<Identifier, u64>,
    signer: &mut SimpleSigner,
    amount: u64,
) -> StateTransition {
    let nonce = identity_nonce_counter.entry(identity.id()).or_default();
    *nonce += 1;
    let mut transition: StateTransition = IdentityCreditTransferTransitionV0 {
        identity_id: identity.id(),
        recipient_id: recipient.id(),
        amount,
        nonce: *nonce,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: Default::default(),
    }
    .into();

    let identity_public_key = identity
        .get_first_public_key_matching(
            Purpose::TRANSFER,
            HashSet::from([SecurityLevel::CRITICAL]),
            signing_key_types(),
            false,
        )
        .expect("expected to get a signing key");

    transition
        .sign_external(
            identity_public_key,
            signer,
            None::<GetDataContractSecurityLevelRequirementFn>,
        )
        .await
        .expect("expected to sign transfer");

    transition
}

/// Creates a state transition to transfer credits from an identity to multiple addresses.
///
/// This function transfers credits from the sender's identity to newly created addresses.
/// The total amount is distributed evenly among the specified number of output addresses.
///
/// # Parameters
/// - `identity`: The identity sending the credits.
/// - `identity_nonce_counter`: A mutable reference to track nonces for each identity.
/// - `signer`: A mutable reference to a signer for signing the transition and creating new addresses.
/// - `total_amount`: The total amount of credits to transfer.
/// - `output_count`: The number of recipient addresses to create.
/// - `rng`: A mutable reference to a random number generator.
///
/// # Returns
/// A tuple containing:
/// 1. `StateTransition`: The signed state transition.
/// 2. `BTreeMap<PlatformAddress, u64>`: The recipient addresses and their amounts.
///
/// # Panics
/// This function may panic if:
/// - The sender's identity does not have a suitable transfer key available for signing.
/// - There's an error during the signing process.
#[allow(clippy::too_many_arguments)]
pub async fn create_identity_credit_transfer_to_addresses_transition(
    identity: &Identity,
    identity_nonce_counter: &mut BTreeMap<Identifier, u64>,
    current_addresses_with_balance: &mut AddressesWithBalance,
    signer: &mut SimpleSigner,
    total_amount: u64,
    output_count: usize,
    rng: &mut StdRng,
    platform_version: &PlatformVersion,
) -> (StateTransition, BTreeMap<PlatformAddress, u64>) {
    let nonce = identity_nonce_counter.entry(identity.id()).or_default();
    *nonce += 1;

    // Create output addresses and distribute funds evenly
    let output_count = output_count.max(1);
    let amount_per_output = total_amount / output_count as u64;
    let mut recipient_addresses = BTreeMap::new();

    for _ in 0..output_count {
        let new_address = add_random_creditable_address_key(signer, rng, platform_version);
        current_addresses_with_balance.register_new_address(new_address, amount_per_output);
        recipient_addresses.insert(new_address, amount_per_output);
    }

    let transition = IdentityCreditTransferToAddressesTransition::try_from_identity(
        identity,
        recipient_addresses.clone(),
        0, // user_fee_increase
        signer,
        None, // signing_withdrawal_key_to_use
        *nonce,
        platform_version,
        None, // version
    )
    .await
    .expect("expected to create transfer to addresses transition");

    (transition, recipient_addresses)
}

/// Creates a state transition to transfer credits from an identity to specific addresses.
///
/// This function transfers credits from the sender's identity to pre-specified addresses.
///
/// # Parameters
/// - `identity`: The identity sending the credits.
/// - `identity_nonce_counter`: A mutable reference to track nonces for each identity.
/// - `signer`: A mutable reference to a signer for signing the transition.
/// - `recipient_addresses`: The recipient addresses and their amounts.
/// - `platform_version`: The platform version.
///
/// # Returns
/// The signed state transition.
///
/// # Panics
/// This function may panic if:
/// - The sender's identity does not have a suitable transfer key available for signing.
/// - There's an error during the signing process.
pub async fn create_identity_credit_transfer_to_addresses_transition_with_outputs(
    identity: &Identity,
    identity_nonce_counter: &mut BTreeMap<Identifier, u64>,
    signer: &mut SimpleSigner,
    recipient_addresses: BTreeMap<PlatformAddress, u64>,
    platform_version: &PlatformVersion,
) -> StateTransition {
    let nonce = identity_nonce_counter.entry(identity.id()).or_default();
    *nonce += 1;

    IdentityCreditTransferToAddressesTransition::try_from_identity(
        identity,
        recipient_addresses,
        0, // user_fee_increase
        signer,
        None, // signing_withdrawal_key_to_use
        *nonce,
        platform_version,
        None, // version
    )
    .await
    .expect("expected to create transfer to addresses transition")
}

/// Generates a specified number of new identities and their corresponding state transitions.
///
/// This function first creates a specified number of random identities along with their
/// associated cryptographic keys. After generating these identities and their keys, it adds
/// the keys to the signer and then creates the state transitions representing the creation
/// of these identities on the blockchain.
///
/// # Parameters
/// - `count`: The number of identities to generate and for which state transitions will be created.
/// - `key_count`: The number of cryptographic keys to generate for each identity.
/// - `signer`: A mutable reference to a signer, used for creating cryptographic signatures for
///   the state transitions.
/// - `rng`: A mutable reference to a random number generator, used to generate random values during
///   the cryptographic key creation process and while generating the random identities.
/// - `platform_version`: A reference to the version of the platform being used. Ensuring the correct
///   platform version is used is crucial for compatibility and consistency in state transition creation.
///
/// # Returns
/// A vector of tuples, where each tuple contains:
/// 1. `Identity`: The generated random identity object.
/// 2. `StateTransition`: The generated state transition representing the creation of the identity.
///
/// # Examples
/// ```ignore
/// let transitions = create_identities_state_transitions(
///     10,
///     KeyID::default(),
///     &mut signer,
///     &mut rng,
///     &platform_version,
/// );
/// ```
///
/// # Panics
/// This function may panic under the following conditions:
/// - When unable to generate random cryptographic keys or identities.
/// - Conversion and encoding errors related to the cryptographic data.
#[allow(clippy::too_many_arguments)]
pub async fn create_identities_state_transitions(
    count: u16,
    key_count: KeyID,
    extra_keys: &KeyMaps,
    _balance: u64,
    signer: &mut SimpleSigner,
    rng: &mut StdRng,
    asset_lock_proofs: &mut Vec<(AssetLockProof, PrivateKey)>,
    platform_version: &PlatformVersion,
) -> Result<Vec<(Identity, StateTransition)>, ProtocolError> {
    let (mut identities, mut keys) =
        Identity::random_identities_with_private_keys_with_rng::<Vec<_>>(
            count,
            key_count,
            rng,
            platform_version,
        )
        .expect("Expected to create identities and keys");

    let starting_id_num = signer
        .private_keys
        .keys()
        .max()
        .map_or(0, |max_key| max_key.id() + 1);

    // Each key's private key, by its public key data, so that a key keeps its private key
    // through the renumbering below whatever order the keys were made in.
    let mut private_keys: BTreeMap<Vec<u8>, [u8; 32]> = keys
        .drain(..)
        .map(|(key, private_key)| (key.data().to_vec(), private_key))
        .collect();
    for identity in identities.iter_mut() {
        for (purpose, security_to_key_type_map) in extra_keys.iter() {
            for (security_level, key_types) in security_to_key_type_map {
                for key_type in key_types {
                    let (key, private_key) = IdentityPublicKey::random_key_with_known_attributes(
                        (identity.public_keys().len() + 1) as KeyID,
                        rng,
                        *purpose,
                        *security_level,
                        *key_type,
                        None,
                        platform_version,
                    )?;
                    private_keys.insert(key.data().to_vec(), private_key);
                    identity.add_public_key(key);
                }
            }
        }
    }

    // Number every key of the batch once, from `starting_id_num`, identity after identity in
    // key id order, and give the signer the same numbered keys the identities hold.
    let mut next_id = starting_id_num;
    for identity in identities.iter_mut() {
        let numbered: BTreeMap<KeyID, IdentityPublicKey> = identity
            .public_keys()
            .values()
            .cloned()
            .map(|mut key| {
                key.set_id(next_id);
                next_id += 1;
                (key.id(), key)
            })
            .collect();
        for key in numbered.values() {
            let private_key = private_keys
                .get(key.data().as_slice())
                .copied()
                .ok_or_else(|| {
                    ProtocolError::Generic(format!(
                        "no private key was made for the identity key {}",
                        key.id()
                    ))
                })?;
            signer.add_identity_public_key(key.clone(), private_key);
        }
        identity.set_public_keys(numbered);
    }

    // Generate state transitions for each identity (sequentially)
    let mut results: Vec<(Identity, StateTransition)> = Vec::with_capacity(identities.len());
    for mut identity in identities.into_iter() {
        make_identity_keys_addable(&mut identity, signer, rng, platform_version);

        if let Some(proof_and_pk) = asset_lock_proofs.pop() {
            let (asset_lock_proof, private_key) = proof_and_pk;
            let pk = private_key.to_bytes();
            match IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                &pk,
                signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            {
                Ok(identity_create_transition) => {
                    identity.set_id(
                        identity_create_transition
                            .owner_id()
                            .expect("identity create transitions have an identity id"),
                    );
                    results.push((identity, identity_create_transition));
                }
                Err(e) => return Err(e),
            }
        } else {
            return Err(ProtocolError::Generic(
                "No asset lock proofs available for create_identities_state_transitions"
                    .to_string(),
            ));
        }
    }
    Ok(results)
}

/// Generates state transitions for the creation of new identities.
///
/// This function is responsible for converting identities into their respective state transitions,
/// which represent their creation on the blockchain. The process involves generating cryptographic
/// keys, creating an asset lock proof, and then constructing the identity creation state transition
/// using the provided data.
///
/// # Parameters
/// - `identities`: A vector containing the identities for which state transitions are to be created.
/// - `signer`: A mutable reference to a signer, used for creating cryptographic signatures for
///   the state transitions.
/// - `rng`: A mutable reference to a random number generator, used to generate random values during
///   the cryptographic key creation process.
/// - `platform_version`: A reference to the version of the platform being used. Ensuring the correct
///   platform version is used is crucial for compatibility and consistency in state transition creation.
///
/// # Returns
/// A vector of tuples, where each tuple contains:
/// 1. `Identity`: The original identity object.
/// 2. `StateTransition`: The generated state transition representing the creation of the identity.
///
/// # Examples
/// ```ignore
/// let transitions = create_state_transitions_for_identities(
///     identities,
///     &mut signer,
///     &mut rng,
///     &platform_version,
/// );
/// ```
///
/// # Panics
/// This function may panic under several conditions:
/// - When unable to generate random cryptographic keys.
/// - When failing to transform an identity into its corresponding state transition.
/// - Conversion and encoding errors related to the cryptographic data.
pub async fn create_state_transitions_for_identities<'a, I>(
    identities: I,
    amount_range: &AmountRange,
    signer: &mut SimpleSigner,
    rng: &mut StdRng,
    platform_version: &PlatformVersion,
) -> Vec<(Identity, StateTransition)>
where
    I: IntoIterator<Item = &'a mut Identity>,
{
    let mut results = Vec::new();
    for identity in identities.into_iter() {
        make_identity_keys_addable(identity, signer, rng, platform_version);
        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(rng, platform_version)
            .unwrap();
        let secret_key = SecretKey::from_bytes(&pk).unwrap();
        let asset_lock_proof = instant_asset_lock_proof_fixture_with_dynamic_range(
            PrivateKey::from_byte_array(&secret_key.to_bytes(), Network::Mainnet)
                .expect("valid test secret key"),
            amount_range,
            rng,
        );
        let identity_create_transition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity.clone(),
                asset_lock_proof,
                &pk,
                signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected to transform identity into identity create transition");
        identity.set_id(
            identity_create_transition
                .owner_id()
                .expect("identity create transitions have an identity id"),
        );

        results.push((identity.clone(), identity_create_transition));
    }
    results
}

/// Creates state transitions for identities with pre-generated asset lock proofs.
///
/// Unlike [`create_state_transitions_for_identities`] which generates new asset
/// lock proofs, this function uses pre-provided proofs. This is useful when
/// asset locks have been created separately (e.g., from actual core chain
/// transactions in integration tests).
///
/// # Parameters
/// - `identities_with_proofs`: A vector of tuples containing:
///   * `Identity`: The identity to create
///   * `[u8; 32]`: The private key bytes for signing the asset lock
///   * `AssetLockProof`: The pre-generated asset lock proof
/// - `signer`: A mutable reference to the signer for creating signatures.
/// - `platform_version`: The platform version for compatibility.
///
/// # Returns
/// A vector of tuples containing the identity and its creation state transition.
///
/// # Panics
/// Panics if unable to create the identity creation transition.
pub async fn create_state_transitions_for_identities_and_proofs(
    identities_with_proofs: Vec<(Identity, [u8; 32], AssetLockProof)>,
    signer: &mut SimpleSigner,
    platform_version: &PlatformVersion,
) -> Vec<(Identity, StateTransition)> {
    let mut results = Vec::with_capacity(identities_with_proofs.len());
    for (mut identity, private_key, asset_lock_proof) in identities_with_proofs.into_iter() {
        // The keys replaced from protocol version 16 are drawn from the asset lock's key, so
        // the same identity gets the same keys every run.
        let mut rng = StdRng::from_seed(private_key);
        make_identity_keys_addable(&mut identity, signer, &mut rng, platform_version);
        let identity_create_transition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity.clone(),
                asset_lock_proof,
                &private_key,
                signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected to transform identity into identity create transition");
        identity.set_id(
            identity_create_transition
                .owner_id()
                .expect("identity create transitions have an identity id"),
        );

        results.push((identity, identity_create_transition));
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::signer::Signer;
    use dpp::identity::IdentityV0;
    use dpp::serialization::PlatformMessageSignable;
    use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
    use rand::SeedableRng;
    use std::collections::BTreeSet;

    /// The hand-built DisableKeys transition is byte-for-byte what dpp's builder signs whenever
    /// the builder's DIP-11 client policy lets the update through, so bypassing that policy
    /// changes nothing else about the seeded runs.
    #[tokio::test]
    async fn should_build_the_dpp_builder_transition_whenever_the_builder_accepts_the_disable() {
        let platform_version = PlatformVersion::latest();
        let mut compared = 0;
        for seed in 0..32 {
            let mut rng = StdRng::seed_from_u64(seed);
            let (identity, private_keys): (Identity, BTreeMap<IdentityPublicKey, [u8; 32]>) =
                Identity::random_identity_with_main_keys_with_private_key(
                    5,
                    &mut rng,
                    platform_version,
                )
                .expect("expected a random identity");
            let mut signer = SimpleSigner::default();
            signer.add_identity_public_keys(private_keys);

            let mut updated = identity.clone();
            let Some(hand_built) = create_identity_update_transition_disable_keys(
                &mut updated,
                1,
                &mut BTreeMap::new(),
                1_000,
                &mut signer,
                &mut rng,
                platform_version,
            )
            .await
            else {
                continue;
            };
            let StateTransition::IdentityUpdate(update) = &hand_built else {
                panic!("expected an identity update, got {hand_built:?}");
            };

            let master_key_id = *identity
                .public_keys()
                .iter()
                .find(|(_, key)| key.security_level() == MASTER)
                .expect("expected a master key")
                .0;
            let mut bumped = identity.clone();
            bumped.bump_revision();
            match IdentityUpdateTransition::try_from_identity_with_signer(
                &bumped,
                &master_key_id,
                vec![],
                update.public_key_ids_to_disable().to_vec(),
                1,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            {
                Ok(built) => {
                    assert_eq!(built, hand_built, "seed {seed}");
                    compared += 1;
                }
                Err(ProtocolError::LastAuthenticationKey(_)) => {}
                Err(e) => panic!("seed {seed}: {e}"),
            }
        }
        assert!(
            compared > 0,
            "no seed produced an update the builder accepts"
        );
    }

    fn classical_key(
        id: KeyID,
        purpose: Purpose,
        security_level: SecurityLevel,
    ) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose,
            security_level,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            read_only: false,
            data: vec![id as u8 + 1; 20].into(),
            disabled_at: None,
        }
        .into()
    }

    /// A batch of identities with more than one extra key each: every key is numbered once, so
    /// the signer holds exactly the keys the created identities hold, the post-quantum keys
    /// that replaced their classical ones from protocol version 16 included, and no replaced
    /// key. A key the conversion keeps (the ML_DSA_65 one) is paired with its own private key:
    /// the signer's signature with it verifies against the identity's public key.
    #[tokio::test]
    async fn should_give_the_signer_exactly_the_keys_of_a_batch_with_several_extra_keys() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(42);
        let mut signer = SimpleSigner::default();
        let extra_keys: KeyMaps = BTreeMap::from([
            (
                Purpose::AUTHENTICATION,
                BTreeMap::from([(
                    SecurityLevel::HIGH,
                    vec![KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_65],
                )]),
            ),
            (
                Purpose::TRANSFER,
                BTreeMap::from([(SecurityLevel::CRITICAL, vec![KeyType::ECDSA_SECP256K1])]),
            ),
        ]);
        let identity_count = 2;
        let mut asset_lock_proofs = (0..identity_count)
            .map(|_| {
                let (_, private_key) = ECDSA_SECP256K1
                    .random_public_and_private_key_data(&mut rng, platform_version)
                    .expect("expected a key");
                let private_key = PrivateKey::from_byte_array(&private_key, Network::Mainnet)
                    .expect("expected a private key");
                (
                    instant_asset_lock_proof_fixture(private_key.clone()),
                    private_key,
                )
            })
            .collect();

        let created = create_identities_state_transitions(
            identity_count,
            2,
            &extra_keys,
            0,
            &mut signer,
            &mut rng,
            &mut asset_lock_proofs,
            platform_version,
        )
        .await
        .expect("expected the identities to be created");

        assert_eq!(created.len(), identity_count as usize);
        let identity_keys: BTreeSet<IdentityPublicKey> = created
            .iter()
            .flat_map(|(identity, _)| identity.public_keys().values().cloned())
            .collect();
        // Two main keys and three extra keys per identity.
        assert_eq!(identity_keys.len(), identity_count as usize * 5);
        let signer_keys: BTreeSet<IdentityPublicKey> = signer
            .private_keys
            .keys()
            .chain(signer.private_keys_in_creation.keys())
            .cloned()
            .collect();
        assert_eq!(signer_keys, identity_keys);

        let message: &[u8] = b"a message";
        let retained_keys: Vec<&IdentityPublicKey> = identity_keys
            .iter()
            .filter(|key| key.key_type() == KeyType::ML_DSA_65)
            .collect();
        assert_eq!(retained_keys.len(), identity_count as usize);
        for key in retained_keys {
            let signature = signer
                .sign(key, message)
                .await
                .expect("expected the signer to sign with the key");
            assert!(
                message
                    .verify_signature(key.key_type(), key.data().as_slice(), signature.as_slice())
                    .is_valid(),
                "the signer's signature with key {} does not verify",
                key.id()
            );
        }
    }

    /// An ML_DSA_44 key is post-quantum, so a transition may add it from protocol version 16
    /// and the conversion keeps it as it is, with its private key. It is also a key a test
    /// identity may sign a transition with.
    #[test]
    fn should_keep_an_ml_dsa_44_key_as_it_is() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(44);
        let (key, private_key) = IdentityPublicKey::random_key_with_known_attributes(
            3,
            &mut rng,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ML_DSA_44,
            None,
            platform_version,
        )
        .expect("expected an ML_DSA_44 key");
        assert!(key_type_may_be_added(&key, platform_version));
        assert_eq!(
            make_keys_addable(vec![(key.clone(), private_key)], &mut rng, platform_version),
            vec![(key, private_key)]
        );
        assert!(signing_key_types().contains(&KeyType::ML_DSA_44));
    }

    /// A caller may change the ids of an identity's keys after filing them (the strategy
    /// renumbers each new identity's keys), so a key can sit under another id than its own.
    /// The replaced keys are filed under their own ids, and none is left under its old slot.
    #[test]
    fn should_file_replaced_keys_under_their_own_ids_and_leave_no_stale_slot() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(16);
        let mut identity: Identity = IdentityV0 {
            id: Identifier::default(),
            public_keys: BTreeMap::from([
                (
                    0,
                    classical_key(2, Purpose::AUTHENTICATION, SecurityLevel::MASTER),
                ),
                (
                    1,
                    classical_key(3, Purpose::AUTHENTICATION, SecurityLevel::HIGH),
                ),
            ]),
            balance: 0,
            revision: 0,
        }
        .into();
        let mut signer = SimpleSigner::default();

        make_identity_keys_addable(&mut identity, &mut signer, &mut rng, platform_version);

        let ids: Vec<(KeyID, KeyID)> = identity
            .public_keys()
            .iter()
            .map(|(slot, key)| (*slot, key.id()))
            .collect();
        assert_eq!(ids, vec![(2, 2), (3, 3)]);
        for key in identity.public_keys().values() {
            assert!(key_type_may_be_added(key, platform_version), "{key:?}");
            assert!(signer.can_sign_with(key), "{key:?}");
        }
    }

    /// A key a signing key cannot stand in for, an ENCRYPTION or DECRYPTION key, is replaced by
    /// a key of a type that serves the purpose and that the version admits.
    #[test]
    fn should_replace_an_encryption_key_by_a_key_that_can_encrypt() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(16);
        for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
            let replaced = make_keys_addable(
                vec![(classical_key(4, purpose, SecurityLevel::MEDIUM), [0u8; 32])],
                &mut rng,
                platform_version,
            );
            let [(key, _)] = replaced.as_slice() else {
                panic!("expected one key");
            };
            assert_eq!(key.key_type(), KeyType::ECDSA_SECP256K1, "{purpose:?}");
            assert_eq!(key.purpose(), purpose);
            assert!(key_type_may_be_added(key, platform_version), "{purpose:?}");
        }
    }

    /// Before protocol version 16 the keys are left as they are.
    #[test]
    fn should_leave_classical_keys_before_protocol_version_16() {
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        let mut rng = StdRng::seed_from_u64(16);
        let keys = vec![(
            classical_key(0, Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            [0u8; 32],
        )];
        assert_eq!(
            make_keys_addable(keys.clone(), &mut rng, platform_version),
            keys
        );
    }
}
