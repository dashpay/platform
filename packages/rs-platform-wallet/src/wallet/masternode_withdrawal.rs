//! Claim (withdraw) Platform credits from a masternode's owner identity.
//!
//! A masternode's Platform rewards accrue on the identity whose id is the
//! masternode's proTxHash. Two wallet-derived keys can move them to L1 via
//! an Identity Credit Withdrawal, and Platform treats them differently
//! (`rs-drive-abci` `signature_purpose_matches_requirements`):
//!
//! - the **owner key** (`ProviderOwnerKeys`, registered in the ProRegTx as
//!   a hash160 → identity key with purpose `OWNER`) may withdraw, but
//!   only to the node's **registered payout address** — a withdrawal
//!   signed with it must not carry an output script;
//! - the **transfer key** — the pubkey behind the registered P2PKH
//!   payout script (identity key with purpose `TRANSFER`) — may withdraw
//!   to **any** destination.
//!
//! Everything that decides *which* key, *which* derivation path and
//! *which* output script lives here, so the FFI and the apps only marshal:
//!
//! 1. [`PlatformWallet::masternode_withdrawal_keys`] (sync, no network)
//!    answers which of the two keys this wallet holds — seedless, from
//!    the account xpubs / address pools — and the payout address.
//! 2. [`PlatformWallet::masternode_withdraw`] (async) fetches the
//!    identity, picks the matching identity key, refuses to broadcast if
//!    the identity doesn't carry it, and signs through a
//!    [`key_wallet::signer::Signer`] (on iOS the mnemonic-resolver-backed
//!    signer — the seed never becomes resident).

use std::cmp::Reverse;
use std::fmt;

use async_trait::async_trait;
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaRecSignature, EcdsaSecretKey, EcdsaSignature};
use dashcore::hashes::{hash160, sha256d};
use dashcore::{Address as DashAddress, AddressType, Network, ScriptBuf};
use dpp::address_funds::AddressWitness;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer as IdentitySigner;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::ProtocolError;
use integer_encoding::VarInt;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::{Signer as CoreSigner, SignerMethod};

use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
use dash_sdk::platform::Fetch;
use dpp::identity::core_script::CoreScript;
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::withdrawal::Pooling;

use crate::broadcast_outcome::{broadcast_tracking_delivery, BroadcastDelivery};
use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use crate::wallet::core::is_signable_funding_account;
use crate::wallet::identity::network::{
    check_withdrawal_destination, credit_signing_key, select_owner_withdrawal_key,
    select_transfer_withdrawal_key,
};
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::provider_key_at_index::ProviderKeyKind;

/// Which wallet-held key signs a masternode withdrawal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MasternodeWithdrawalKey {
    /// The `ProviderOwnerKeys` key. Platform routes the payout to the
    /// registered payout address; no destination may be chosen.
    Owner,
    /// The payout-script key (identity purpose `TRANSFER`). Any
    /// destination is allowed.
    Transfer,
}

/// Which masternode-withdrawal signing keys this wallet holds, plus the
/// node's registered payout address. Produced by
/// [`PlatformWallet::masternode_withdrawal_keys`]; consumed by the UI (to
/// decide whether the destination is editable) and by
/// [`PlatformWallet::masternode_withdraw`] (to derive-sign).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasternodeWithdrawalKeys {
    /// `Some((index, path))` when the masternode's owner key is one of this
    /// wallet's `ProviderOwnerKeys` (`m/9'/coin'/3'/2'/index`).
    pub owner_key: Option<(u32, DerivationPath)>,
    /// `Some(path)` when the registered payout script is a P2PKH to one of
    /// this wallet's funding-account addresses — the identity's `TRANSFER`
    /// key is then wallet-derivable at that path.
    pub transfer_key: Option<DerivationPath>,
    /// The registered payout address (base58 for this wallet's network),
    /// or `None` when the node has no payout script on record or it isn't
    /// encodable as an address. Owner-key withdrawals always pay here.
    pub payout_address: Option<String>,
    /// hash160 of the registered payout script's pubkey when it is P2PKH
    /// (the `TRANSFER` identity key's data); `None` for P2SH / unknown.
    pub payout_key_hash160: Option<[u8; 20]>,
}

impl MasternodeWithdrawalKeys {
    fn registered_address(&self, network: Network) -> Result<DashAddress, PlatformWalletError> {
        let payout = self.payout_address.as_deref().ok_or_else(|| {
            PlatformWalletError::InvalidParameter(
                "masternode has no payout address on record".to_string(),
            )
        })?;
        payout
            .parse::<DashAddress<dashcore::address::NetworkUnchecked>>()
            .map_err(|e| {
                PlatformWalletError::InvalidParameter(format!(
                    "payout address is not a valid Dash address: {e}"
                ))
            })?
            .require_network(network)
            .map_err(|e| {
                PlatformWalletError::InvalidParameter(format!(
                    "payout address is for another network: {e}"
                ))
            })
    }

    /// True when at least one wallet-held key can sign a withdrawal.
    pub fn can_withdraw(&self) -> bool {
        self.owner_key.is_some() || self.transfer_key.is_some()
    }

    /// True when the destination may differ from the payout address —
    /// i.e. the transfer key is in this wallet.
    pub fn can_choose_destination(&self) -> bool {
        self.transfer_key.is_some()
    }
}

/// One masternode withdrawal to submit.
#[derive(Debug, Clone)]
pub struct MasternodeWithdrawalRequest {
    /// proTxHash in stored WIRE order (as the aggregation returns it); the
    /// owner identity id is the display-order (reversed) form.
    pub pro_tx_hash: [u8; 32],
    /// Owner key hash160 from the ProRegTx (None ⇒ owner path unavailable).
    pub owner_key_hash: Option<[u8; 20]>,
    /// Amount to withdraw, in credits. Must be ≥ Platform's minimum
    /// withdrawal and a whole number of duffs (multiple of 1000 credits).
    /// The claim pays [`DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE`] for Core; from
    /// protocol version 14 that fee comes out of this amount, which raises
    /// the minimum by the asset unlock transaction's Core fee.
    pub amount_credits: u64,
    /// Which wallet key signs.
    pub signing_key: MasternodeWithdrawalKey,
    /// Destination for a transfer-key withdrawal. `None` ⇒ the registered
    /// payout address. MUST be `None` for [`MasternodeWithdrawalKey::Owner`]
    /// — Platform rejects an output script signed with the owner key.
    pub destination: Option<DashAddress>,
}

const DRIVE_FALLBACK_WINDOW: usize = 5;

/// Mirror `IdentityCreditWithdrawalTransitionActionV0::try_from_identity_credit_withdrawal_v1`
/// for an owner withdrawal without an output script. Through protocol version 15,
/// `KeyRequestType::RecentWithdrawalKeys` reads one key, then a bounded fallback
/// window only if the first key is disabled.
pub(crate) fn drive_payout_script(identity: &Identity) -> Option<CoreScript> {
    // RecentWithdrawalKeys reads the TRANSFER tree in descending byte order.
    // Varint key IDs stop sorting numerically after 255.
    let mut keys: Vec<_> = identity
        .public_keys()
        .values()
        .filter(|key| key.purpose() == Purpose::TRANSFER)
        .collect();
    keys.sort_by_cached_key(|key| Reverse(key.id().encode_var_vec()));
    let mut keys = keys.into_iter();
    let first = keys.next()?;
    let key = if first.is_disabled() {
        // Drive puts the fallback results into a BTreeMap keyed by numeric ID.
        keys.take(DRIVE_FALLBACK_WINDOW)
            .filter(|key| !key.is_disabled())
            .max_by_key(|key| key.id())?
    } else {
        first
    };
    match key.key_type() {
        KeyType::ECDSA_HASH160 => Some(CoreScript::new_p2pkh(key.public_key_hash().ok()?)),
        KeyType::BIP13_SCRIPT_HASH => Some(CoreScript::new_p2sh(key.public_key_hash().ok()?)),
        KeyType::ECDSA_SECP256K1
        | KeyType::BLS12_381
        | KeyType::EDDSA_25519_HASH160
        | KeyType::ML_DSA_65
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::SLH_DSA_SHA2_128S
        | KeyType::ML_DSA_65_HASH256
        | KeyType::ECDSA_P384
        | KeyType::ML_DSA_65_ECDSA_P384
        | KeyType::ML_DSA_44 => None,
    }
}

/// Default provider-key scan window when the owner pool has no deeper
/// watermark — the same floor the operator derive-and-compare uses.
const PROVIDER_KEY_WINDOW: u32 = 20;

impl PlatformWallet {
    /// Which masternode-withdrawal keys this wallet holds for the node
    /// described by `owner_key_hash` / `payout_script`, plus its payout
    /// address. Seedless: the owner key is found by deriving the
    /// `ProviderOwnerKeys` public keys from the account xpub and comparing
    /// hash160s; the transfer key by looking the payout address up in the
    /// funding accounts' address pools.
    ///
    /// `owner_key_index_hint` is a durable index the caller already knows
    /// for this owner key (the persisted ownership row, or the host's own
    /// address join). It is VERIFIED, never trusted: the key at that index is
    /// derived and compared first, so a restored wallet whose in-memory pool
    /// has no watermark (and whose owner key sits above the default scan
    /// window) still resolves. Without a hint — or if the hint doesn't match —
    /// the pool depth (at least [`PROVIDER_KEY_WINDOW`]) is scanned.
    ///
    /// Blocking (takes the wallet-manager read lock) — call from a plain
    /// thread, not from inside the async runtime.
    pub fn masternode_withdrawal_keys(
        &self,
        owner_key_hash: Option<&[u8; 20]>,
        payout_script: Option<&[u8]>,
        owner_key_index_hint: Option<u32>,
    ) -> Result<MasternodeWithdrawalKeys, PlatformWalletError> {
        let network = self.network();

        // Payout script → address (+ the P2PKH pubkey hash that is the
        // identity's TRANSFER key data).
        let payout_address = payout_script.and_then(|script| {
            DashAddress::from_script(&ScriptBuf::from_bytes(script.to_vec()), network).ok()
        });
        let payout_key_hash160 = payout_address.as_ref().and_then(|address| {
            if address.address_type() != Some(AddressType::P2pkh) {
                return None;
            }
            let script = address.script_pubkey();
            // P2PKH: OP_DUP OP_HASH160 <20> OP_EQUALVERIFY OP_CHECKSIG
            let bytes = script.as_bytes();
            (bytes.len() == 25)
                .then(|| <[u8; 20]>::try_from(&bytes[3..23]).ok())
                .flatten()
        });

        // Under the wallet-manager read lock: the owner pool's depth and the
        // payout address's derivation path. Dropped before the derive loop
        // below (which takes the wallet's own state lock).
        let (owner_scan_max, transfer_key) = {
            let wm = self.wallet_manager().blocking_read();
            let info = wm.get_wallet_info(&self.wallet_id()).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id()))
            })?;

            let owner_scan_max = info
                .core_wallet
                .accounts
                .provider_owner_keys
                .as_ref()
                .and_then(|acct| {
                    acct.managed_account_type()
                        .address_pools()
                        .iter()
                        .filter_map(|p| p.highest_generated())
                        .max()
                })
                .map(|h| h.saturating_add(1))
                .unwrap_or(PROVIDER_KEY_WINDOW)
                .max(PROVIDER_KEY_WINDOW);

            let transfer_key = match (&payout_address, payout_key_hash160) {
                (Some(address), Some(_)) => info
                    .core_wallet
                    .accounts
                    .all_funding_accounts()
                    .into_iter()
                    .filter(|acc| is_signable_funding_account(acc.managed_account_type()))
                    .find_map(|acc| acc.address_derivation_path(address)),
                _ => None,
            };

            (owner_scan_max, transfer_key)
        };

        // Owner key: verify the caller's hint first, then derive-and-compare
        // over the pool depth. Seedless — `derive_provider_key_at_index`
        // reads the account xpub.
        let owner_key = match owner_key_hash {
            Some(target) => {
                self.find_owner_key(target, owner_scan_max, owner_key_index_hint, network)?
            }
            None => None,
        };

        Ok(MasternodeWithdrawalKeys {
            owner_key,
            transfer_key,
            payout_address: payout_address.map(|a| a.to_string()),
            payout_key_hash160,
        })
    }

    fn find_owner_key(
        &self,
        owner_key_hash: &[u8; 20],
        scan_max: u32,
        index_hint: Option<u32>,
        network: Network,
    ) -> Result<Option<(u32, DerivationPath)>, PlatformWalletError> {
        if let Some(hint) = index_hint {
            match self.owner_key_matches_at(hint, owner_key_hash)? {
                // No provider-owner-keys account at all ⇒ nothing to match.
                None => return Ok(None),
                Some(true) => return Ok(Some((hint, provider_owner_key_path(network, hint)?))),
                Some(false) => {} // stale hint — fall back to the scan
            }
        }
        for index in 0..scan_max {
            match self.owner_key_matches_at(index, owner_key_hash)? {
                None => return Ok(None),
                Some(true) => return Ok(Some((index, provider_owner_key_path(network, index)?))),
                Some(false) => {}
            }
        }
        Ok(None)
    }

    /// `Some(matches)` for the owner key derived at `index`; `None` when the
    /// wallet has no provider-owner-keys account to derive from.
    fn owner_key_matches_at(
        &self,
        index: u32,
        owner_key_hash: &[u8; 20],
    ) -> Result<Option<bool>, PlatformWalletError> {
        let derived =
            match self.derive_provider_key_at_index(ProviderKeyKind::Owner, index, None, false) {
                Ok(derived) => derived,
                Err(PlatformWalletError::AddressNotFound(_)) => return Ok(None),
                Err(e) => return Err(e),
            };
        let hash: [u8; 20] = hash160::Hash::hash(&derived.public_key_bytes).to_byte_array();
        Ok(Some(&hash == owner_key_hash))
    }

    /// Submit an Identity Credit Withdrawal from the masternode's owner
    /// identity, signed with the wallet key chosen in `request.signing_key`
    /// and derived through `signer` at the path resolved by
    /// [`Self::masternode_withdrawal_keys`] (`keys`). Returns the identity's
    /// remaining credit balance as proven by Platform.
    ///
    /// Guards (all fail WITHOUT broadcasting):
    /// - owner path with a destination, or a key the wallet doesn't hold;
    /// - the owner path has no single registered payout address or Platform would pay elsewhere;
    /// - the identity is missing, or doesn't carry the expected
    ///   `OWNER` / `TRANSFER` key for the wallet's hash160.
    ///
    /// Outcomes of the broadcast are kept distinct. A transition that never
    /// left this wallet (refused before anything was sent) is an ordinary
    /// error and may be retried. Once a dispatch may have reached a node,
    /// anything short of a proved result, an endpoint's refusal or a
    /// consensus verdict included, is
    /// [`PlatformWalletError::MasternodeWithdrawalUnconfirmed`] and MUST NOT
    /// be retried until the claimable balance is re-read: no proof backs an
    /// endpoint's answer, and the identity nonce was already taken for this
    /// attempt, so a blind retry would submit a second withdrawal with the
    /// next one.
    pub async fn masternode_withdraw<S: CoreSigner + ?Sized>(
        &self,
        request: MasternodeWithdrawalRequest,
        keys: &MasternodeWithdrawalKeys,
        signer: &S,
    ) -> Result<u64, PlatformWalletError> {
        // Resolve (path, expected hash160, destination, payout check) per signing key.
        let (path, expected_hash160, destination, expected_payout) = match request.signing_key {
            MasternodeWithdrawalKey::Owner => {
                if request.destination.is_some() {
                    return Err(PlatformWalletError::InvalidParameter(
                        "an owner-key withdrawal pays the registered payout address; a \
                         destination cannot be chosen"
                            .to_string(),
                    ));
                }
                let owner_hash = request.owner_key_hash.ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(
                        "masternode has no owner key hash on record".to_string(),
                    )
                })?;
                let (_, path) = keys.owner_key.clone().ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(
                        "this wallet does not hold the masternode's owner key".to_string(),
                    )
                })?;
                let payout = keys.registered_address(self.network())?.script_pubkey();
                (path, owner_hash, None, Some(payout))
            }
            MasternodeWithdrawalKey::Transfer => {
                let path = keys.transfer_key.clone().ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(
                        "this wallet does not hold the masternode's payout (transfer) key"
                            .to_string(),
                    )
                })?;
                let payout_hash = keys.payout_key_hash160.ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(
                        "masternode payout script is not a P2PKH address".to_string(),
                    )
                })?;
                // Default destination = the registered payout address; an
                // explicit one must be for this wallet's network.
                let destination = match request.destination {
                    Some(address) => address,
                    None => keys.registered_address(self.network())?,
                };
                (path, payout_hash, Some(destination), None)
            }
        };

        execute_masternode_withdrawal(
            self.sdk(),
            request.pro_tx_hash,
            request.amount_credits,
            request.signing_key,
            expected_hash160,
            path,
            destination,
            expected_payout.as_ref().map(|script| script.as_bytes()),
            signer,
        )
        .await
    }
}

/// The network half of a masternode withdrawal, shared by the wallet path
/// ([`PlatformWallet::masternode_withdraw`], key resolved by derivation) and
/// the tracked path (`PlatformWalletManager::tracked_masternode_withdraw`,
/// key supplied by the host): fetch the owner identity (id = display-order
/// proTxHash), select the OWNER / TRANSFER identity key matching
/// `expected_hash160`, sign with `signer` at `path` through
/// [`DerivedKeyIdentitySigner`] (which re-checks the derived key against
/// `expected_hash160` before emitting a signature), broadcast, and wait for
/// the proved balance. Error semantics: a failure before the broadcast, or a
/// broadcast refused before anything was sent, stays retryable; every other
/// outcome short of a proved result is
/// [`PlatformWalletError::MasternodeWithdrawalUnconfirmed`]
/// ([`settle_masternode_withdrawal`]).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_masternode_withdrawal<S: CoreSigner + ?Sized + Sync>(
    sdk: &dash_sdk::Sdk,
    pro_tx_hash: [u8; 32],
    amount_credits: u64,
    signing_key: MasternodeWithdrawalKey,
    expected_hash160: [u8; 20],
    path: DerivationPath,
    destination: Option<DashAddress>,
    expected_payout: Option<&[u8]>,
    signer: &S,
) -> Result<u64, PlatformWalletError> {
    // Nothing reached the network before the broadcast: every error of the
    // fetch, key selection, nonce read, build and signature is a refusal
    // before dispatch, keeping its diagnostic.
    let (state_transition, identity_id) = sign_masternode_withdrawal(
        sdk,
        pro_tx_hash,
        amount_credits,
        signing_key,
        expected_hash160,
        path,
        destination,
        expected_payout,
        signer,
    )
    .await
    .map_err(PlatformWalletError::before_dispatch)?;
    broadcast_masternode_withdrawal(sdk, &state_transition, identity_id, amount_credits).await
}

/// The local half of [`execute_masternode_withdrawal`]: the owner identity
/// fetched, its key selected, and the withdrawal built and signed with the
/// identity id it withdraws from. Nothing is sent.
#[allow(clippy::too_many_arguments)]
async fn sign_masternode_withdrawal<S: CoreSigner + ?Sized + Sync>(
    sdk: &dash_sdk::Sdk,
    pro_tx_hash: [u8; 32],
    amount_credits: u64,
    signing_key: MasternodeWithdrawalKey,
    expected_hash160: [u8; 20],
    path: DerivationPath,
    destination: Option<DashAddress>,
    expected_payout: Option<&[u8]>,
    signer: &S,
) -> Result<(StateTransition, Identifier), PlatformWalletError> {
    if amount_credits == 0 {
        return Err(PlatformWalletError::InvalidParameter(
            "masternode withdrawal amount must be greater than zero".to_string(),
        ));
    }
    if !signer.supports(SignerMethod::Digest) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "signer backend cannot sign digests: it advertises {:?}, but an identity \
             credit withdrawal requires {:?}",
            signer.supported_methods(),
            SignerMethod::Digest,
        )));
    }

    // Owner identity id = display-order proTxHash.
    let mut id_bytes = pro_tx_hash;
    id_bytes.reverse();
    let identity_id = Identifier::from(id_bytes);

    let identity = Identity::fetch(sdk, identity_id)
        .await?
        .ok_or(PlatformWalletError::IdentityNotFound(identity_id))?;

    let identity_key = match signing_key {
        MasternodeWithdrawalKey::Owner => {
            select_owner_withdrawal_key(identity.public_keys().values(), &expected_hash160)
        }
        MasternodeWithdrawalKey::Transfer => {
            select_transfer_withdrawal_key(identity.public_keys().values(), &expected_hash160)
        }
    }
    .cloned()
    .ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!(
            "the masternode identity {identity_id} has no {} key matching this wallet's key \
             (hash160 {}); not broadcasting",
            match signing_key {
                MasternodeWithdrawalKey::Owner => "OWNER",
                MasternodeWithdrawalKey::Transfer => "TRANSFER",
            },
            hex::encode(expected_hash160),
        ))
    })?;

    check_withdrawal_destination(destination.as_ref(), Some(&identity_key))?;

    if signing_key == MasternodeWithdrawalKey::Owner {
        // The owner cannot commit to a destination in the transition. Compare the
        // whole script because the same hash can represent a pubkey or a script.
        let expected = expected_payout
            .filter(|script| !script.is_empty())
            .ok_or_else(|| {
                PlatformWalletError::InvalidParameter(
                    "cannot verify an owner withdrawal without a single registered payout script"
                        .to_string(),
                )
            })?;
        let actual = drive_payout_script(&identity).ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "Platform has no usable payout key for this masternode".to_string(),
            )
        })?;
        if actual.as_bytes() != expected {
            return Err(PlatformWalletError::InvalidIdentityData(
                "Platform would pay a different script than the registered masternode payout"
                    .to_string(),
            ));
        }
    }

    let identity_signer = DerivedKeyIdentitySigner {
        signer,
        path,
        expected_key_hash160: expected_hash160,
    };
    // The checks an identity withdrawal runs on its key: a CRITICAL key, enabled and unexpired,
    // of a type Platform verifies, and OWNER only for a withdrawal to the payout address.
    credit_signing_key(
        &identity,
        Some(&identity_key),
        &identity_signer,
        destination.is_none(),
    )?;

    let definitive = |e: dash_sdk::Error| {
        crate::error::preserve_signer_key_unavailable_or(e, |e| {
            PlatformWalletError::InvalidIdentityData(format!("masternode withdrawal failed: {e}"))
        })
    };

    // Build + sign locally. Nothing has left the wallet yet, so every
    // error here is definitive and retryable.
    let nonce = sdk
        .get_identity_nonce(identity_id, true, None)
        .await
        .map_err(definitive)?;
    let output_script = destination.map(|address| CoreScript::new(address.script_pubkey()));
    let state_transition = IdentityCreditWithdrawalTransition::try_from_identity(
        &identity,
        output_script,
        amount_credits,
        Pooling::Never,
        DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
        0,
        identity_signer,
        Some(&identity_key),
        PreferredKeyPurposeForSigningWithdrawal::TransferPreferred,
        nonce,
        sdk.version(),
        None,
    )
    .await
    .map_err(|e| definitive(dash_sdk::Error::Protocol(e)))?;

    Ok((state_transition, identity_id))
}

/// Broadcast the signed masternode withdrawal `state_transition`, keeping
/// what every dispatch proved ([`broadcast_tracking_delivery`]), then wait
/// for its result: split so an outcome that is not known stays typed
/// ([`settle_masternode_withdrawal`]).
async fn broadcast_masternode_withdrawal(
    sdk: &dash_sdk::Sdk,
    state_transition: &StateTransition,
    identity_id: Identifier,
    amount_credits: u64,
) -> Result<u64, PlatformWalletError> {
    let delivery = broadcast_tracking_delivery(sdk, state_transition, None).await;
    settle_masternode_withdrawal(identity_id, amount_credits, delivery, || {
        state_transition.wait_for_affected_state::<StateTransitionProofResult>(sdk, None)
    })
    .await
}

/// What a signed masternode withdrawal's broadcast (`delivery`) and result
/// wait (`wait`, run only when a dispatch may have reached a node) came to:
/// the identity's proved remaining balance, or the error the withdrawal
/// reports.
///
/// Only a transition that never left the wallet
/// ([`BroadcastDelivery::NeverDelivered`]: refused before anything was sent)
/// is an ordinary, retryable error: nothing holds its bytes but the wallet,
/// so it can never execute. Once a dispatch may have reached a node, every
/// outcome short of the proved balance is
/// [`PlatformWalletError::MasternodeWithdrawalUnconfirmed`]: a wait that
/// fails, an endpoint's refusal of the broadcast and a consensus verdict on
/// either call included. The endpoint that sends a verdict is
/// unauthenticated, no proof or quorum signature backs it, and one that kept
/// or forwarded the signed transition can answer with any verdict, while a
/// retry signs a second withdrawal with the next identity nonce.
///
/// The withdrawal keeps no record of its signed transition: what settles an
/// unconfirmed one is the identity's nonce (once the nonce it signed with
/// reads as used, it executed or can no longer execute) and the claimable
/// balance, which the host re-reads before it submits again.
async fn settle_masternode_withdrawal<W, Fut>(
    identity_id: Identifier,
    amount_credits: u64,
    delivery: BroadcastDelivery,
    wait: W,
) -> Result<u64, PlatformWalletError>
where
    W: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<StateTransitionProofResult, dash_sdk::Error>>,
{
    // What the broadcast was answered with, kept for the reason an
    // unconfirmed withdrawal reports.
    let broadcast_answer = match delivery {
        BroadcastDelivery::Admitted => None,
        BroadcastDelivery::NeverDelivered(e) => {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "masternode withdrawal failed: {e}"
            ))
            .before_dispatch());
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            tracing::warn!(
                identity = %identity_id,
                error = %e,
                "masternode withdrawal broadcast may have been delivered; falling through \
                 to the result wait"
            );
            Some(e.to_string())
        }
    };
    let unconfirmed = |waited: String| PlatformWalletError::MasternodeWithdrawalUnconfirmed {
        identity_id,
        amount_credits,
        reason: match &broadcast_answer {
            Some(answer) => format!("{waited}; its broadcast answered: {answer}"),
            None => waited,
        },
    };

    match wait().await {
        Ok(StateTransitionProofResult::VerifiedPartialIdentity(partial)) => partial
            .balance
            .ok_or_else(|| unconfirmed("the result proof carried no identity balance".to_string())),
        // Verified, but not the identity balance a withdrawal's result
        // carries: the remaining balance is not proved.
        Ok(_) => Err(unconfirmed(
            "the result proof did not carry the identity's balance".to_string(),
        )),
        Err(e) => Err(unconfirmed(e.to_string())),
    }
}

/// A [`CoreSigner`] over ONE raw secp256k1 secret, path-agnostic — the
/// tracked-masternode withdrawal signer, where the key was supplied by the
/// host (keychain / Keystore) instead of derived from a wallet seed. Every
/// `sign_ecdsa` call answers with this key regardless of the requested
/// path; [`DerivedKeyIdentitySigner`] then re-checks the produced public
/// key against the masternode identity key's hash160, so a wrong key still
/// cannot produce a broadcastable signature.
pub struct RawSecretCoreSigner {
    secret: EcdsaSecretKey,
}

impl RawSecretCoreSigner {
    /// `secret` must be a valid secp256k1 scalar (32 bytes).
    pub fn from_bytes(secret: &[u8; 32]) -> Result<Self, PlatformWalletError> {
        let secret = EcdsaSecretKey::from_bytes(secret).map_err(|_| {
            PlatformWalletError::InvalidParameter("not a valid secp256k1 private key".to_string())
        })?;
        Ok(Self { secret })
    }

    /// hash160 of this key's compressed public key.
    pub fn public_key_hash160(&self) -> [u8; 20] {
        let public = self.secret.public_key();
        hash160::Hash::hash(&public.to_compressed()).to_byte_array()
    }
}

impl fmt::Debug for RawSecretCoreSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawSecretCoreSigner")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl CoreSigner for RawSecretCoreSigner {
    type Error = String;

    fn supported_methods(&self) -> &[SignerMethod] {
        &[SignerMethod::Digest]
    }

    async fn sign_ecdsa(
        &self,
        _path: &DerivationPath,
        sighash: [u8; 32],
    ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
        // Recoverable signing preserves RFC6979 bytes without low-R grinding.
        Ok((
            self.secret
                .sign_recoverable(&sighash)
                .signature()
                .map_err(|e| e.to_string())?,
            self.secret.public_key(),
        ))
    }

    async fn public_key(&self, _path: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
        Ok(self.secret.public_key())
    }
}

/// `m/9'/coin'/3'/2'/index` — the `ProviderOwnerKeys` account base path plus
/// the (non-hardened) key index, exactly as the account's address pool
/// derives it.
pub(crate) fn provider_owner_key_path(
    network: Network,
    index: u32,
) -> Result<DerivationPath, PlatformWalletError> {
    let base = AccountType::ProviderOwnerKeys.derivation_path(network);
    let child = ChildIndex::new(index)
        .map(ChildNumber::Normal)
        .map_err(|e| PlatformWalletError::KeyDerivation(format!("owner key index {index}: {e}")))?;
    Ok(base.child(child))
}

// ---------------------------------------------------------------------------
// Signer adapter: key-wallet `Signer` at a fixed path ⇒ dpp identity signer
// ---------------------------------------------------------------------------

/// Signs identity state transitions with ONE wallet-derived secp256k1 key:
/// the key at `path`, whose compressed pubkey must hash160 to
/// `expected_key_hash160` (the masternode identity key's data). Any other
/// key is refused, so a mismatched identity/wallet pairing can never
/// produce a signature.
///
/// Signature encoding follows `dashcore::signer::sign`: double-SHA256 the
/// signable bytes, ECDSA-sign, and emit the 65-byte compact *recoverable*
/// form (`27 + 4 + recid` prefix for a compressed key). The key-wallet
/// signer returns a plain signature + pubkey, so the recovery id is found
/// by trial — the same trick `CoreWallet::sign_message` uses.
///
/// Shared by the masternode withdrawal (owner / payout key) and the
/// masternode vote (voting key, `wallet::masternode_vote`).
pub(crate) struct DerivedKeyIdentitySigner<'a, S: ?Sized> {
    pub(crate) signer: &'a S,
    pub(crate) path: DerivationPath,
    pub(crate) expected_key_hash160: [u8; 20],
}

impl<'a, S: ?Sized> fmt::Debug for DerivedKeyIdentitySigner<'a, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DerivedKeyIdentitySigner")
            .field("path", &self.path.to_string())
            .field(
                "expected_key_hash160",
                &hex::encode(self.expected_key_hash160),
            )
            .finish()
    }
}

impl<'a, S: ?Sized> DerivedKeyIdentitySigner<'a, S> {
    fn matches(&self, key: &IdentityPublicKey) -> bool {
        match key.key_type() {
            KeyType::ECDSA_HASH160 => key.data().as_slice() == self.expected_key_hash160.as_slice(),
            KeyType::ECDSA_SECP256K1 => {
                hash160::Hash::hash(key.data().as_slice()).to_byte_array()
                    == self.expected_key_hash160
            }
            _ => false,
        }
    }
}

#[async_trait]
impl<'a, S> IdentitySigner<IdentityPublicKey> for DerivedKeyIdentitySigner<'a, S>
where
    S: CoreSigner + ?Sized + Sync,
{
    async fn sign(
        &self,
        identity_public_key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        if !self.matches(identity_public_key) {
            return Err(ProtocolError::Generic(format!(
                "masternode key signer holds only the key with hash160 {}, not {:?}",
                hex::encode(self.expected_key_hash160),
                identity_public_key.id()
            )));
        }

        let digest: [u8; 32] = sha256d::Hash::hash(data).to_byte_array();
        let (signature, public_key) =
            self.signer
                .sign_ecdsa(&self.path, digest)
                .await
                .map_err(|e| {
                    let rendered = e.to_string();
                    // Keep the typed key-unavailable marker at position 0 so
                    // the FFI still maps it to `ErrorSigningKeyUnavailable`.
                    if rendered.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX) {
                        ProtocolError::Generic(rendered)
                    } else {
                        ProtocolError::Generic(format!(
                            "signer rejected the digest at {}: {rendered}",
                            self.path
                        ))
                    }
                })?;

        // Bind the derived key to the identity key BEFORE emitting anything:
        // a wrong index / wrong seed yields a different pubkey.
        let derived_hash: [u8; 20] =
            hash160::Hash::hash(&public_key.to_compressed()).to_byte_array();
        if derived_hash != self.expected_key_hash160 {
            return Err(ProtocolError::Generic(format!(
                "the key derived at {} does not match the masternode identity key (hash160 {} \
                 vs {}); refusing to sign",
                self.path,
                hex::encode(derived_hash),
                hex::encode(self.expected_key_hash160)
            )));
        }

        let recoverable = (0..4i32)
            .filter_map(|id| EcdsaRecSignature::from_parts(signature, id as u8, true).ok())
            .find(|candidate| {
                EcdsaPublicKey::recover(&digest, candidate)
                    .is_ok_and(|recovered| recovered == public_key)
            })
            .ok_or_else(|| {
                ProtocolError::Generic(
                    "no recovery id in 0..=3 recovers the signing key".to_string(),
                )
            })?;

        Ok(recoverable.as_bytes().to_vec().into())
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(
            "masternode key signer does not produce address witnesses".to_string(),
        ))
    }

    fn can_sign_with(&self, identity_public_key: &IdentityPublicKey) -> bool {
        self.matches(identity_public_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
    use crate::test_support::{test_platform_wallet_manager_on, NoopTestPersister};
    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_client::DapiClientError;
    use dash_sdk::dapi_grpc::tonic::{Code, Status};
    use dash_sdk::error::StateTransitionBroadcastError;
    use dashcore::crypto::ecdsa::{EcdsaPublicKey as PublicKey, EcdsaSecretKey as SecretKey};
    use dpp::consensus::basic::identity::WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError;
    use dpp::consensus::basic::{BasicError, UnsupportedFeatureError};
    use dpp::consensus::ConsensusError;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{PartialIdentity, Purpose, SecurityLevel};
    use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::str::FromStr;
    use std::sync::Arc;

    /// The identity the withdrawal tests withdraw from, and the amount.
    const WITHDRAWN_FROM: [u8; 32] = [0x31; 32];
    const WITHDRAWN: u64 = 1_000_000;

    /// A node's refusal of a dispatch, as an offline or overloaded endpoint
    /// answers one.
    fn unavailable() -> dash_sdk::Error {
        dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
            Status::new(Code::Unavailable, "test"),
        )))
    }

    fn verdict() -> ConsensusError {
        ConsensusError::BasicError(BasicError::UnsupportedFeatureError(
            UnsupportedFeatureError::new("test".to_string(), 1),
        ))
    }

    /// A consensus verdict as a broadcast returns one.
    fn broadcast_verdict() -> dash_sdk::Error {
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(verdict())))
    }

    /// A consensus verdict as the result wait returns one.
    fn wait_verdict() -> dash_sdk::Error {
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: 1,
            message: "rejected".to_string(),
            cause: Some(verdict()),
        })
    }

    fn wait_timeout() -> dash_sdk::Error {
        dash_sdk::Error::TimeoutReached(std::time::Duration::from_secs(80), "waiting".to_string())
    }

    fn proved_balance(balance: Option<u64>) -> StateTransitionProofResult {
        StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
            id: Identifier::from(WITHDRAWN_FROM),
            loaded_public_keys: Default::default(),
            balance,
            revision: None,
            not_found_public_keys: Default::default(),
        })
    }

    fn is_unconfirmed(settled: &Result<u64, PlatformWalletError>) -> bool {
        matches!(
            settled,
            Err(PlatformWalletError::MasternodeWithdrawalUnconfirmed {
                identity_id,
                amount_credits: WITHDRAWN,
                ..
            }) if *identity_id == Identifier::from(WITHDRAWN_FROM)
        )
    }

    /// Once a dispatch may have reached a node, a withdrawal whose result is
    /// not proved is unconfirmed, never failed: a node's refusal of the
    /// broadcast and a consensus verdict on either call included, as no proof
    /// backs an endpoint's answer and a retry signs a second withdrawal. The
    /// reason keeps what the wait and the broadcast were answered with.
    #[tokio::test]
    async fn should_report_a_masternode_withdrawal_unconfirmed_once_a_dispatch_may_have_reached_a_node(
    ) {
        let cases = [
            (
                "a node refused the broadcast, the wait timed out",
                BroadcastDelivery::MaybeDelivered(unavailable()),
                wait_timeout(),
            ),
            (
                "the broadcast was answered with a consensus verdict",
                BroadcastDelivery::MaybeDelivered(broadcast_verdict()),
                wait_timeout(),
            ),
            (
                "admitted, the wait was answered with a consensus verdict",
                BroadcastDelivery::Admitted,
                wait_verdict(),
            ),
            (
                "admitted, the wait timed out",
                BroadcastDelivery::Admitted,
                wait_timeout(),
            ),
        ];
        for (case, delivery, wait_error) in cases {
            let broadcast_answer = match &delivery {
                BroadcastDelivery::MaybeDelivered(e) => Some(e.to_string()),
                _ => None,
            };
            let waited = wait_error.to_string();
            let settled = settle_masternode_withdrawal(
                Identifier::from(WITHDRAWN_FROM),
                WITHDRAWN,
                delivery,
                || std::future::ready(Err(wait_error)),
            )
            .await;
            let Err(PlatformWalletError::MasternodeWithdrawalUnconfirmed { reason, .. }) = settled
            else {
                panic!("{case}: {settled:?}");
            };
            assert!(reason.contains(&waited), "{case}: {reason}");
            if let Some(answer) = broadcast_answer {
                assert!(reason.contains(&answer), "{case}: {reason}");
            }
        }
    }

    /// Only a withdrawal whose transition never left the wallet is an
    /// ordinary failure, reported `NotSent`, and nothing waits for its
    /// result.
    #[tokio::test]
    async fn should_report_a_masternode_withdrawal_failed_only_when_nothing_was_sent() {
        let waited = Cell::new(false);
        let settled = settle_masternode_withdrawal(
            Identifier::from(WITHDRAWN_FROM),
            WITHDRAWN,
            BroadcastDelivery::NeverDelivered(dash_sdk::Error::DapiClientError(
                DapiClientError::NoAvailableAddresses,
            )),
            || {
                waited.set(true);
                std::future::ready(Err(wait_timeout()))
            },
        )
        .await;
        let error = settled.expect_err("a withdrawal never sent must fail");
        assert_eq!(
            error.payment_delivery(),
            crate::error::PaymentDelivery::NotSent,
            "{error:?}"
        );
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::InvalidIdentityData(_)
            ),
            "{error:?}"
        );
        assert!(!waited.get(), "nothing was sent, so nothing is waited for");
    }

    /// A proved result returns the identity's remaining balance, whatever the
    /// broadcast answered; a proof that carries no balance leaves the
    /// withdrawal unconfirmed.
    #[tokio::test]
    async fn should_return_a_masternode_withdrawal_s_proved_balance() {
        for delivery in [
            BroadcastDelivery::Admitted,
            BroadcastDelivery::MaybeDelivered(unavailable()),
        ] {
            let settled = settle_masternode_withdrawal(
                Identifier::from(WITHDRAWN_FROM),
                WITHDRAWN,
                delivery,
                || std::future::ready(Ok(proved_balance(Some(7)))),
            )
            .await;
            assert!(matches!(settled, Ok(7)), "{settled:?}");
        }
        let settled = settle_masternode_withdrawal(
            Identifier::from(WITHDRAWN_FROM),
            WITHDRAWN,
            BroadcastDelivery::Admitted,
            || std::future::ready(Ok(proved_balance(None))),
        )
        .await;
        assert!(is_unconfirmed(&settled), "{settled:?}");
    }

    /// The broadcast of a signed withdrawal through a network SDK: a node that
    /// refuses the connection leaves it unconfirmed, as a transport failure
    /// cannot show that nothing was sent, and an SDK with no address to send
    /// to leaves it failed.
    #[tokio::test]
    async fn should_report_a_masternode_withdrawal_unconfirmed_when_its_node_refuses_the_connection(
    ) {
        let transition: StateTransition = IdentityCreditWithdrawalTransitionV1 {
            identity_id: Identifier::from(WITHDRAWN_FROM),
            amount: WITHDRAWN,
            nonce: 4,
            ..Default::default()
        }
        .into();

        let (refusing, _port) = sdk_refusing_connections();
        let refused = broadcast_masternode_withdrawal(
            &refusing,
            &transition,
            Identifier::from(WITHDRAWN_FROM),
            WITHDRAWN,
        )
        .await;
        assert!(is_unconfirmed(&refused), "{refused:?}");

        let never_sent = broadcast_masternode_withdrawal(
            &sdk_without_addresses(),
            &transition,
            Identifier::from(WITHDRAWN_FROM),
            WITHDRAWN,
        )
        .await;
        let never_sent = never_sent.expect_err("nothing was sent");
        assert_eq!(
            never_sent.payment_delivery(),
            crate::error::PaymentDelivery::NotSent
        );
        assert!(
            matches!(
                never_sent.dispatched_source(),
                PlatformWalletError::InvalidIdentityData(_)
            ),
            "{never_sent:?}"
        );
    }

    /// Test signer: one fixed secp256k1 key regardless of path.
    struct FixedKeySigner {
        secret: SecretKey,
    }

    #[async_trait]
    impl CoreSigner for FixedKeySigner {
        type Error = String;

        fn supported_methods(&self) -> &[SignerMethod] {
            &[SignerMethod::Digest]
        }

        async fn sign_ecdsa(
            &self,
            _path: &DerivationPath,
            sighash: [u8; 32],
        ) -> Result<(EcdsaSignature, PublicKey), Self::Error> {
            Ok((
                self.secret
                    .sign_recoverable(&sighash)
                    .signature()
                    .map_err(|e| e.to_string())?,
                self.secret.public_key(),
            ))
        }

        async fn public_key(&self, _path: &DerivationPath) -> Result<PublicKey, Self::Error> {
            Ok(self.secret.public_key())
        }
    }

    fn fixture() -> (FixedKeySigner, [u8; 20], IdentityPublicKey) {
        let secret = SecretKey::from_bytes(&[0x42u8; 32]).expect("valid scalar");
        let pubkey = secret.public_key();
        let hash: [u8; 20] = hash160::Hash::hash(&pubkey.to_compressed()).to_byte_array();
        let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::OWNER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            read_only: false,
            data: BinaryData::new(hash.to_vec()),
            disabled_at: None,
        });
        (FixedKeySigner { secret }, hash, key)
    }

    /// A withdrawal refused before its broadcast (here the masternode
    /// identity holds no key matching the wallet's) is `NotSent`, keeping its
    /// diagnostic, whatever its variant would say after a dispatch.
    #[tokio::test]
    async fn should_report_a_withdrawal_refused_before_its_broadcast_as_not_sent() {
        use dpp::identity::v0::IdentityV0;
        let (signer, hash, _) = fixture();
        let identity_id = Identifier::from(WITHDRAWN_FROM);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        sdk.mock()
            .expect_fetch::<Identity, Identifier>(
                identity_id,
                Some(Identity::V0(IdentityV0 {
                    id: identity_id,
                    public_keys: Default::default(),
                    balance: WITHDRAWN,
                    revision: 0,
                })),
            )
            .await
            .expect("set the identity fetch expectation");

        let error = execute_masternode_withdrawal(
            &sdk,
            WITHDRAWN_FROM,
            WITHDRAWN,
            MasternodeWithdrawalKey::Owner,
            hash,
            DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
            None,
            None,
            &signer,
        )
        .await
        .expect_err("no key of the identity matches");

        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::InvalidIdentityData(message) if message.contains("not broadcasting")
            ),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn signature_verifies_against_the_identity_key_hash() {
        let (signer, hash, key) = fixture();
        let adapter = DerivedKeyIdentitySigner {
            signer: &signer,
            path: DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
            expected_key_hash160: hash,
        };
        assert!(adapter.can_sign_with(&key));

        let data = b"identity credit withdrawal signable bytes";
        let signature = adapter.sign(&key, data).await.expect("signs");
        assert_eq!(signature.len(), 65);
        // Same contract as `dashcore::signer::verify_hash_signature`: recover
        // from double-SHA256(data) and compare hash160s.
        let digest = sha256d::Hash::hash(data).to_byte_array();
        dashcore::signer::verify_hash_signature(&digest, signature.as_slice(), &hash)
            .expect("recoverable signature matches the identity key hash");
    }

    #[tokio::test]
    async fn refuses_keys_it_does_not_hold() {
        let (signer, hash, _) = fixture();
        let adapter = DerivedKeyIdentitySigner {
            signer: &signer,
            path: DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
            expected_key_hash160: hash,
        };
        let other = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 7,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            read_only: false,
            data: BinaryData::new(vec![0x11u8; 20]),
            disabled_at: None,
        });
        assert!(!adapter.can_sign_with(&other));
        assert!(adapter.sign(&other, b"x").await.is_err());
    }

    #[tokio::test]
    async fn refuses_to_sign_when_the_derived_key_differs() {
        let (signer, _, key) = fixture();
        // Expect a different hash than the signer's key actually derives.
        let adapter = DerivedKeyIdentitySigner {
            signer: &signer,
            path: DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
            expected_key_hash160: [0x99u8; 20],
        };
        // `key` carries the signer's real hash, so `matches` is false and
        // nothing is signed; rebuild a key that claims the wrong hash to
        // reach the post-derivation binding check.
        let claimed = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::OWNER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            read_only: false,
            data: BinaryData::new(vec![0x99u8; 20]),
            disabled_at: None,
        });
        let err = adapter.sign(&claimed, b"x").await.unwrap_err().to_string();
        assert!(err.contains("does not match"), "{err}");
        let _ = key;
    }

    #[test]
    fn owner_key_path_is_dip3_owner_base_plus_normal_index() {
        let mainnet = provider_owner_key_path(Network::Mainnet, 4).unwrap();
        assert_eq!(mainnet.to_string(), "m/9'/5'/3'/2'/4");
        let testnet = provider_owner_key_path(Network::Testnet, 0).unwrap();
        assert_eq!(testnet.to_string(), "m/9'/1'/3'/2'/0");
    }

    #[test]
    fn keys_flags() {
        let none = MasternodeWithdrawalKeys {
            owner_key: None,
            transfer_key: None,
            payout_address: None,
            payout_key_hash160: None,
        };
        assert!(!none.can_withdraw());
        assert!(!none.can_choose_destination());

        let owner_only = MasternodeWithdrawalKeys {
            owner_key: Some((0, DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap())),
            ..none.clone()
        };
        assert!(owner_only.can_withdraw());
        assert!(!owner_only.can_choose_destination());

        let transfer = MasternodeWithdrawalKeys {
            transfer_key: Some(DerivationPath::from_str("m/44'/1'/0'/0/3").unwrap()),
            ..none
        };
        assert!(transfer.can_withdraw());
        assert!(transfer.can_choose_destination());
    }

    #[tokio::test]
    async fn should_refuse_an_owner_key_withdrawal_to_a_chosen_address_before_any_request() {
        let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        let (signer, hash, _) = fixture();
        let keys = MasternodeWithdrawalKeys {
            owner_key: Some((0, DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap())),
            transfer_key: None,
            payout_address: None,
            payout_key_hash160: None,
        };
        let request = MasternodeWithdrawalRequest {
            pro_tx_hash: [0x5A; 32],
            owner_key_hash: Some(hash),
            amount_credits: WITHDRAWN,
            signing_key: MasternodeWithdrawalKey::Owner,
            destination: Some(DashAddress::dummy(Network::Testnet, 1)),
        };

        let result = wallet.masternode_withdraw(request, &keys, &signer).await;
        assert!(
            matches!(&result, Err(PlatformWalletError::InvalidParameter(message))
                if message.contains("destination cannot be chosen")),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn should_refuse_a_withdrawal_key_platform_would_refuse() {
        use crate::wallet::identity::network::signature_refusal_of;
        use dpp::consensus::signature::SignatureError;
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
        use dpp::identity::v0::IdentityV0;

        let pro_tx_hash = [0x5A; 32];
        let mut id_bytes = pro_tx_hash;
        id_bytes.reverse();
        let identity_id = Identifier::from(id_bytes);
        let withdraw = |key: IdentityPublicKey, destination: Option<DashAddress>| async move {
            let (signer, hash, _) = fixture();
            let identity: Identity = IdentityV0 {
                id: identity_id,
                public_keys: [
                    (key.id(), key),
                    (1, payout_key(1, KeyType::ECDSA_HASH160, false)),
                ]
                .into_iter()
                .collect(),
                balance: 1_000_000,
                revision: 0,
            }
            .into();
            let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
            sdk.mock()
                .expect_fetch::<Identity, Identifier>(identity_id, Some(identity))
                .await
                .unwrap();
            execute_masternode_withdrawal(
                &sdk,
                pro_tx_hash,
                1,
                MasternodeWithdrawalKey::Owner,
                hash,
                DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
                destination,
                Some(CoreScript::new_p2pkh([1; 20]).as_bytes()),
                &signer,
            )
            .await
        };
        // Every refusal here happens before dispatch: assert that class, then
        // judge the error it wraps.
        fn refused(result: &Result<u64, PlatformWalletError>) -> Option<&PlatformWalletError> {
            let error = result.as_ref().err()?;
            assert_eq!(
                error.payment_delivery(),
                crate::PaymentDelivery::NotSent,
                "{error:?}"
            );
            assert!(
                matches!(error, PlatformWalletError::RefusedBeforeDispatch { .. }),
                "{error:?}"
            );
            Some(error.dispatched_source())
        }
        let (_, _, owner_key) = fixture();

        let mut disabled = owner_key.clone();
        disabled.set_disabled_at(1);
        let result = withdraw(disabled, None).await;
        assert!(
            matches!(
                refused(&result),
                Some(PlatformWalletError::InvalidIdentityData(message))
                    if message.contains("no OWNER key")
            ),
            "{result:?}"
        );

        let mut wrong_level = owner_key.clone();
        wrong_level.set_security_level(SecurityLevel::HIGH);
        let result = withdraw(wrong_level, None).await;
        assert!(
            matches!(refused(&result), Some(PlatformWalletError::Sdk(error))
                if matches!(signature_refusal_of(error), Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(_)))),
            "{result:?}"
        );

        for key in [
            owner_key.clone(),
            owner_key.clone().with_limits(None, Some(1)),
        ] {
            let destination = DashAddress::dummy(Network::Testnet, 1);
            let expected = ConsensusError::from(
                WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError::new(
                    CoreScript::new(destination.script_pubkey()),
                    key.id(),
                ),
            );
            let result = withdraw(key, Some(destination)).await;
            assert!(
                matches!(refused(&result), Some(PlatformWalletError::Sdk(error))
                    if error.consensus_error() == Some(&expected)),
                "an OWNER key cannot withdraw to a chosen address: {result:?}"
            );
        }

        // The mock answers only the identity fetch, so a key that passes the check fails at
        // the next request, the nonce fetch.
        let result = withdraw(owner_key, None).await;
        assert!(
            matches!(
                refused(&result),
                Some(PlatformWalletError::InvalidIdentityData(message))
                    if message.starts_with("masternode withdrawal failed")
                        && message.contains("GetIdentityNonce")
            ),
            "a CRITICAL ECDSA_HASH160 OWNER key passes and the withdrawal goes on: {result:?}"
        );
    }

    fn identity_of(id: Identifier, public_keys: BTreeMap<u32, IdentityPublicKey>) -> Identity {
        use dpp::identity::v0::IdentityV0;
        IdentityV0 {
            id,
            public_keys,
            balance: 1_000_000_000,
            revision: 0,
        }
        .into()
    }

    fn payout_key(id: u32, key_type: KeyType, disabled: bool) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type,
            read_only: true,
            data: BinaryData::new(vec![id as u8; 20]),
            disabled_at: disabled.then_some(1),
        }
        .into()
    }

    #[tokio::test]
    async fn should_check_the_registered_payout_before_requesting_an_owner_nonce() {
        let p2pkh = CoreScript::new_p2pkh([1; 20]);
        let p2sh = CoreScript::new_p2sh([1; 20]);
        let stale = CoreScript::new_p2pkh([2; 20]);
        for (key_type, expected, allowed) in [
            (Some(KeyType::ECDSA_HASH160), Some(&p2sh), false),
            (Some(KeyType::BIP13_SCRIPT_HASH), Some(&p2sh), true),
            (Some(KeyType::ECDSA_HASH160), Some(&p2pkh), true),
            (Some(KeyType::ECDSA_HASH160), Some(&stale), false),
            (Some(KeyType::ECDSA_HASH160), None, false),
            (None, Some(&p2pkh), false),
        ] {
            let (signer, hash, owner) = fixture();
            let mut keys = BTreeMap::from([(owner.id(), owner)]);
            if let Some(kind) = key_type {
                keys.insert(1, payout_key(1, kind, false));
            }
            let identity = identity_of(Identifier::from(WITHDRAWN_FROM), keys);
            let mut sdk = dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .unwrap();
            sdk.mock()
                .expect_fetch::<Identity, Identifier>(identity.id(), Some(identity))
                .await
                .unwrap();
            let (manager, wallet_id) =
                test_platform_wallet_manager_on(sdk, Arc::new(NoopTestPersister)).await;
            let wallet = manager
                .get_wallet(&wallet_id)
                .await
                .expect("registered wallet");
            let keys = MasternodeWithdrawalKeys {
                owner_key: Some((0, provider_owner_key_path(Network::Testnet, 0).unwrap())),
                transfer_key: None,
                payout_address: expected.map(|script| {
                    DashAddress::from_script(script, Network::Testnet)
                        .unwrap()
                        .to_string()
                }),
                payout_key_hash160: None,
            };
            let request = MasternodeWithdrawalRequest {
                pro_tx_hash: WITHDRAWN_FROM,
                owner_key_hash: Some(hash),
                amount_credits: WITHDRAWN,
                signing_key: MasternodeWithdrawalKey::Owner,
                destination: None,
            };
            let error = wallet
                .masternode_withdraw(request, &keys, &signer)
                .await
                .unwrap_err();
            assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
            // The mock has no nonce response. Only an accepted payout reaches that request.
            let (PlatformWalletError::InvalidIdentityData(message)
            | PlatformWalletError::InvalidParameter(message)) = error.dispatched_source()
            else {
                panic!("{error:?}");
            };
            if allowed {
                assert!(message.contains("GetIdentityNonce"), "{message}");
            } else {
                assert!(
                    message.contains("payout"),
                    "{key_type:?} {expected:?}: {message}"
                );
            }
        }
    }

    #[test]
    fn should_resolve_payout_by_varint_order_then_numeric_fallback_within_six_keys() {
        let resolve = |ids: &[(u32, bool)]| {
            let keys = ids
                .iter()
                .map(|&(id, disabled)| (id, payout_key(id, KeyType::ECDSA_HASH160, disabled)))
                .collect();
            drive_payout_script(&identity_of(Identifier::from([1; 32]), keys))
        };
        // 255 = ff 01, 254 = fe 01, 256 = 80 02.
        assert_eq!(
            resolve(&[(255, false), (256, false)]),
            Some(CoreScript::new_p2pkh([255; 20]))
        );
        assert_eq!(
            resolve(&[(255, true), (254, false), (256, false)]),
            Some(CoreScript::new_p2pkh([0; 20]))
        );
        let mut ids = vec![
            (1, false),
            (2, true),
            (3, true),
            (4, true),
            (5, true),
            (6, true),
        ];
        assert_eq!(resolve(&ids), Some(CoreScript::new_p2pkh([1; 20])));
        ids.push((7, true));
        assert_eq!(resolve(&ids), None);
        let keys = BTreeMap::from([
            (1, payout_key(1, KeyType::ECDSA_HASH160, false)),
            (2, payout_key(2, KeyType::ECDSA_SECP256K1, false)),
        ]);
        assert_eq!(
            drive_payout_script(&identity_of(Identifier::from([1; 32]), keys)),
            None
        );
    }
}
