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

use std::fmt;

use async_trait::async_trait;
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaRecSignature, EcdsaSecretKey, EcdsaSignature};
use dashcore::hashes::{hash160, sha256d};
use dashcore::{Address as DashAddress, AddressType, Network, ScriptBuf};
use dpp::address_funds::AddressWitness;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer as IdentitySigner;
use dpp::identity::{Identity, IdentityPublicKey, KeyType};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::ProtocolError;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::{Signer as CoreSigner, SignerMethod};

use dash_sdk::platform::identity_withdrawals::IdentityWithdrawal;
use dash_sdk::platform::masternode_payout_policy::MasternodePayoutPolicy;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::registered_payout_withdrawal::{
    prepare_registered_payout_withdrawal, PreparedRegisteredPayoutWithdrawal,
    RegisteredPayoutPreview,
};
use dash_sdk::platform::transition::status_by_hash::TransitionStatusByHash;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{IdentityBalance, IdentityNonceFetcher};
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_nonce::{
    IDENTITY_NONCE_VALUE_FILTER, IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES,
    MAX_MISSING_IDENTITY_REVISIONS, MISSING_IDENTITY_REVISIONS_FILTER,
};
use dpp::prelude::IdentityNonce;
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::{
    IdentityCreditWithdrawalTransition, MIN_CORE_FEE_PER_BYTE,
};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::withdrawal::payout_policy::decode_outputs;
use dpp::withdrawal::Pooling;

use crate::broadcast_outcome::{broadcast_tracking_delivery, BroadcastDelivery};
use crate::changeset::PlatformWalletPersistence;
use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use crate::wallet::core::is_signable_funding_account;
use crate::wallet::identity::network::{
    select_owner_withdrawal_key, select_transfer_withdrawal_key,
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
    pub amount_credits: u64,
    /// Which wallet key signs.
    pub signing_key: MasternodeWithdrawalKey,
    /// Destination for a transfer-key withdrawal. `None` ⇒ the registered
    /// payout address. MUST be `None` for [`MasternodeWithdrawalKey::Owner`]
    /// — Platform rejects an output script signed with the owner key.
    pub destination: Option<DashAddress>,
}

/// Convert a masternode's wire-order `pro_tx_hash` (the byte layout used by
/// Core `Txid` and masternode aggregation records) into Platform's canonical
/// 32-byte owner identity ID (`ProTxHash::to_byte_array()`, display order).
pub fn owner_identity_id_from_wire_pro_tx_hash(wire_pro_tx_hash: [u8; 32]) -> Identifier {
    let mut canonical = wire_pro_tx_hash;
    canonical.reverse();
    Identifier::new(canonical)
}

/// Signed registered-payout masternode withdrawal persisted before its first
/// broadcast so timeout reconciliation or idempotent rebroadcast never signs a
/// second withdrawal with a fresh identity nonce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRegisteredPayoutWithdrawal {
    /// Wire-order `pro_tx_hash` of the masternode.
    pub pro_tx_hash: [u8; 32],
    /// Canonical owner identity ID (`owner_identity_id_from_wire_pro_tx_hash`).
    pub owner_id: Identifier,
    /// Identity nonce signed into the V2 withdrawal transition.
    pub nonce: IdentityNonce,
    /// Gross credits requested in the withdrawal transition.
    pub gross_amount_credits: u64,
    /// Core fee rate (duffs/byte) signed into the transition.
    pub core_fee_per_byte: u32,
    /// SHA256d commitment of the enrolled payout policy bound into the transition.
    pub policy_commitment: [u8; 32],
    /// Consensus-exact Core fee in duffs previewed before signing.
    pub expected_core_fee_duffs: u32,
    /// Total net duffs distributed across outputs previewed before signing.
    pub expected_net_amount_duffs: u64,
    /// Consensus-encoded outputs blob previewed before signing.
    pub expected_outputs_blob: Vec<u8>,
    /// Deterministic withdrawal document ID (`Document::generate_document_id_v1`).
    pub expected_document_id: Identifier,
    /// SHA-256 hash of the serialized signed state transition.
    pub transition_hash: [u8; 32],
    /// Exact serialized signed `StateTransition` bytes for idempotent rebroadcast.
    pub signed_transition_bytes: Vec<u8>,
}

impl PendingRegisteredPayoutWithdrawal {
    /// Construct a persistence record from a signed [`PreparedRegisteredPayoutWithdrawal`].
    pub fn from_prepared(
        pro_tx_hash: [u8; 32],
        prepared: &PreparedRegisteredPayoutWithdrawal,
    ) -> Self {
        Self {
            pro_tx_hash,
            owner_id: prepared.preview.owner_id,
            nonce: prepared.nonce,
            gross_amount_credits: prepared.preview.gross_amount_credits,
            core_fee_per_byte: prepared.preview.core_fee_per_byte,
            policy_commitment: prepared.preview.policy_commitment,
            expected_core_fee_duffs: prepared.preview.core_fee_duffs,
            expected_net_amount_duffs: prepared.preview.net_amount_duffs,
            expected_outputs_blob: prepared.preview.encoded_outputs.clone(),
            expected_document_id: prepared.expected_document_id,
            transition_hash: prepared.transition_hash,
            signed_transition_bytes: prepared.signed_transition_bytes.clone(),
        }
    }

    /// Deserialize the persisted signed state transition for idempotent rebroadcast.
    pub fn deserialize_state_transition(&self) -> Result<StateTransition, PlatformWalletError> {
        StateTransition::deserialize_from_bytes_untrusted(&self.signed_transition_bytes).map_err(
            |e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "corrupted pending masternode withdrawal transition bytes: {e}"
                ))
            },
        )
    }

    /// Verify that a proof-verified [`IdentityWithdrawal`] matches the exact
    /// previewed document ID, owner, gross amount, fee rate, policy commitment,
    /// Core fee, and ordered output breakdown.
    pub fn verify_withdrawal(
        &self,
        withdrawal: &IdentityWithdrawal,
    ) -> Result<(), PlatformWalletError> {
        if withdrawal.id != self.expected_document_id {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "proved withdrawal document ID mismatch: expected {}, got {}",
                self.expected_document_id, withdrawal.id
            )));
        }
        if withdrawal.owner_id != self.owner_id {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "proved withdrawal owner mismatch: expected {}, got {}",
                self.owner_id, withdrawal.owner_id
            )));
        }
        if withdrawal.amount != self.gross_amount_credits {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "proved withdrawal gross amount mismatch: expected {}, got {}",
                self.gross_amount_credits, withdrawal.amount
            )));
        }
        if withdrawal.core_fee_per_byte != self.core_fee_per_byte {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "proved withdrawal core fee rate mismatch: expected {}, got {}",
                self.core_fee_per_byte, withdrawal.core_fee_per_byte
            )));
        }
        let details = withdrawal.registered_payout().ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "proved withdrawal document is missing registered payout breakdown".to_string(),
            )
        })?;
        if details.policy_commitment != self.policy_commitment {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "proved withdrawal policy commitment mismatch: expected {}, got {}",
                hex::encode(self.policy_commitment),
                hex::encode(details.policy_commitment)
            )));
        }
        if details.core_fee_duffs != self.expected_core_fee_duffs {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "proved withdrawal core fee mismatch: previewed {} duffs, actual {} duffs",
                self.expected_core_fee_duffs, details.core_fee_duffs
            )));
        }
        let expected_outputs =
            decode_outputs(&self.expected_outputs_blob, self.expected_net_amount_duffs).map_err(
                |e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "corrupted persisted preview outputs blob: {e}"
                    ))
                },
            )?;
        if details.outputs.len() != expected_outputs.len() {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "proved withdrawal output count mismatch: expected {}, got {}",
                expected_outputs.len(),
                details.outputs.len()
            )));
        }
        for (index, (expected, actual)) in expected_outputs
            .iter()
            .zip(details.outputs.iter())
            .enumerate()
        {
            if expected.value != actual.amount_duffs
                || expected.script_pubkey != actual.output_script
            {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "proved withdrawal output {index} mismatch: previewed ({} duffs, {}), \
                     actual ({} duffs, {})",
                    expected.value,
                    hex::encode(expected.script_pubkey.as_bytes()),
                    actual.amount_duffs,
                    hex::encode(actual.output_script.as_bytes()),
                )));
            }
        }
        Ok(())
    }
}

/// Proved reconciliation outcome for a [`PendingRegisteredPayoutWithdrawal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MasternodeWithdrawalReconciliation {
    /// The deterministic withdrawal document was fetched with a proof (at any
    /// status: `QUEUED`, `POOLED`, `BROADCASTED`, `COMPLETE`, or `EXPIRED`)
    /// and matched the persisted preview; the pending record was removed.
    Executed(IdentityWithdrawal),
    /// Proved not to have executed (either committed in a proved block with a
    /// non-zero error code, or the owner's nonce was consumed while the
    /// deterministic withdrawal document was proved absent at a height >= the
    /// nonce proof height); the pending record was removed.
    Failed {
        consensus_code: Option<u32>,
        reason: String,
    },
    /// Still unsettled (document absent and nonce unused, or proofs not yet
    /// height-coherent); the pending record remains persisted and its exact
    /// `signed_transition_bytes` may be rebroadcast idempotently.
    Pending,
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
        // Resolve (path, expected hash160, destination) per signing key.
        let (path, expected_hash160, destination) = match request.signing_key {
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
                (path, owner_hash, None)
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
                    None => {
                        let payout = keys.payout_address.as_deref().ok_or_else(|| {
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
                            .require_network(self.network())
                            .map_err(|e| {
                                PlatformWalletError::InvalidParameter(format!(
                                    "payout address is for another network: {e}"
                                ))
                            })?
                    }
                };
                (path, payout_hash, Some(destination))
            }
        };

        execute_masternode_withdrawal(
            self.sdk(),
            self.persister().backend(),
            request.pro_tx_hash,
            request.amount_credits,
            request.signing_key,
            expected_hash160,
            path,
            destination,
            signer,
        )
        .await
    }

    /// Preview a registered-payout masternode withdrawal for `wire_pro_tx_hash`.
    /// Returns `Ok(None)` if the masternode is not enrolled for registered payouts
    /// or the network has not activated registered payout queries yet.
    pub async fn preview_masternode_withdrawal(
        &self,
        wire_pro_tx_hash: [u8; 32],
        amount_credits: u64,
    ) -> Result<Option<RegisteredPayoutPreview>, PlatformWalletError> {
        preview_masternode_withdrawal(self.sdk(), wire_pro_tx_hash, amount_credits).await
    }

    /// Load persisted pending registered-payout masternode withdrawals for this
    /// wallet's network.
    pub fn load_pending_masternode_withdrawals(
        &self,
    ) -> Result<Vec<PendingRegisteredPayoutWithdrawal>, PlatformWalletError> {
        self.persister()
            .backend()
            .load_pending_masternode_withdrawals(self.network())
            .map_err(|e| PlatformWalletError::Persistence(e.to_string()))
    }

    /// Reconcile a persisted pending registered-payout masternode withdrawal
    /// against proved Platform state (deterministic withdrawal document, proved
    /// block transaction status, and identity nonce).
    pub async fn reconcile_pending_masternode_withdrawal(
        &self,
        pending: &PendingRegisteredPayoutWithdrawal,
    ) -> Result<MasternodeWithdrawalReconciliation, PlatformWalletError> {
        reconcile_pending_masternode_withdrawal(
            self.sdk(),
            self.persister().backend(),
            self.network(),
            pending,
        )
        .await
    }
}

/// Preview a registered-payout masternode withdrawal for `wire_pro_tx_hash`
/// using the proved enrolled payout policy. Returns `Ok(None)` when the owner
/// identity is not enrolled or the network has not activated protocol version 16.
pub(crate) async fn preview_masternode_withdrawal(
    sdk: &dash_sdk::Sdk,
    wire_pro_tx_hash: [u8; 32],
    amount_credits: u64,
) -> Result<Option<RegisteredPayoutPreview>, PlatformWalletError> {
    if amount_credits == 0 {
        return Err(PlatformWalletError::InvalidParameter(
            "masternode withdrawal amount must be greater than zero".to_string(),
        ));
    }
    let owner_id = owner_identity_id_from_wire_pro_tx_hash(wire_pro_tx_hash);
    let policy = match MasternodePayoutPolicy::fetch(sdk, owner_id).await {
        Ok(Some(MasternodePayoutPolicy(Some(policy)))) => policy,
        Ok(Some(MasternodePayoutPolicy(None)))
        | Ok(None)
        | Err(dash_sdk::Error::ProtocolVersionNotActive { .. }) => return Ok(None),
        Err(e) => return Err(PlatformWalletError::Sdk(e)),
    };
    let preview = RegisteredPayoutPreview::new(
        owner_id,
        &policy,
        amount_credits,
        MIN_CORE_FEE_PER_BYTE,
        sdk.network,
        sdk.version(),
    )
    .map_err(|e| PlatformWalletError::InvalidParameter(e.to_string()))?;
    Ok(Some(preview))
}

/// The network half of a masternode withdrawal, shared by the wallet path
/// ([`PlatformWallet::masternode_withdraw`], key resolved by derivation) and
/// the tracked path (`TrackedMasternodes::withdraw`, key supplied by the host):
/// fetch the owner identity (id = display-order proTxHash), select the enabled
/// OWNER / TRANSFER identity key matching `expected_hash160`, sign with `signer`
/// at `path` through [`DerivedKeyIdentitySigner`] (which re-checks the derived
/// key against `expected_hash160` before emitting a signature), broadcast, and
/// wait for the proved outcome.
///
/// When `signing_key == MasternodeWithdrawalKey::Owner` and Platform proves an
/// enrolled payout policy for the owner identity, this constructs and signs an
/// `IdentityCreditWithdrawalTransition::V2`, persists the signed transition
/// bytes, expected deterministic document ID, and transition hash via
/// `persister` **before** the first broadcast, and verifies the proved
/// withdrawal document against the consensus-exact preview before returning.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_masternode_withdrawal<S: CoreSigner + ?Sized + Sync>(
    sdk: &dash_sdk::Sdk,
    persister: &dyn PlatformWalletPersistence,
    pro_tx_hash: [u8; 32],
    amount_credits: u64,
    signing_key: MasternodeWithdrawalKey,
    expected_hash160: [u8; 20],
    path: DerivationPath,
    destination: Option<DashAddress>,
    signer: &S,
) -> Result<u64, PlatformWalletError> {
    // Nothing reached the network before the broadcast: every error of the
    // fetch, key selection, nonce read, build and signature is a refusal
    // before dispatch, keeping its diagnostic.
    let signed = sign_masternode_withdrawal(
        sdk,
        pro_tx_hash,
        amount_credits,
        signing_key,
        expected_hash160,
        path,
        destination,
        signer,
    )
    .await
    .map_err(PlatformWalletError::before_dispatch)?;
    match signed {
        SignedMasternodeWithdrawal::Legacy(state_transition, identity_id) => {
            broadcast_masternode_withdrawal(sdk, &state_transition, identity_id, amount_credits)
                .await
        }
        SignedMasternodeWithdrawal::Registered {
            prepared,
            pre_balance,
        } => {
            let pending = PendingRegisteredPayoutWithdrawal::from_prepared(pro_tx_hash, &prepared);
            // Keep the signed bytes and both identifiers before the first broadcast so a
            // timeout or restart can reconcile or rebroadcast the same withdrawal.
            persister
                .persist_pending_masternode_withdrawal(sdk.network, &pending)
                .map_err(|e| PlatformWalletError::Persistence(e.to_string()).before_dispatch())?;
            broadcast_registered_masternode_withdrawal(
                sdk,
                persister,
                &prepared,
                &pending,
                pre_balance,
            )
            .await
        }
    }
}

enum SignedMasternodeWithdrawal {
    Legacy(StateTransition, Identifier),
    Registered {
        prepared: PreparedRegisteredPayoutWithdrawal,
        pre_balance: u64,
    },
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
    signer: &S,
) -> Result<SignedMasternodeWithdrawal, PlatformWalletError> {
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

    let identity_id = owner_identity_id_from_wire_pro_tx_hash(pro_tx_hash);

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

    let identity_signer = DerivedKeyIdentitySigner {
        signer,
        path,
        expected_key_hash160: expected_hash160,
    };

    let definitive = |e: dash_sdk::Error| {
        crate::error::preserve_signer_key_unavailable_or(e, |e| {
            PlatformWalletError::InvalidIdentityData(format!("masternode withdrawal failed: {e}"))
        })
    };

    // Owner-key withdrawals check whether the owner identity is enrolled for
    // registered multi-output payouts (V2). If not enrolled or if the network
    // is below protocol version 16, fall back to the legacy V1 withdrawal path.
    if signing_key == MasternodeWithdrawalKey::Owner {
        let enrolled_policy = match MasternodePayoutPolicy::fetch(sdk, identity_id).await {
            Ok(Some(MasternodePayoutPolicy(Some(policy)))) => Some(policy),
            Ok(Some(MasternodePayoutPolicy(None)))
            | Ok(None)
            | Err(dash_sdk::Error::ProtocolVersionNotActive { .. }) => None,
            Err(e) => return Err(definitive(e)),
        };

        if let Some(policy) = enrolled_policy {
            let nonce = sdk
                .get_identity_nonce(identity_id, true, None)
                .await
                .map_err(definitive)?;
            let prepared = prepare_registered_payout_withdrawal(
                &identity,
                &policy,
                amount_credits,
                MIN_CORE_FEE_PER_BYTE,
                0,
                nonce,
                Some(&identity_key),
                &identity_signer,
                sdk.network,
                sdk.version(),
            )
            .await
            .map_err(definitive)?;

            return Ok(SignedMasternodeWithdrawal::Registered {
                prepared,
                pre_balance: identity.balance(),
            });
        }
    }

    // Build + sign locally (legacy V1 path). Nothing has left the wallet yet,
    // so every error here is definitive and retryable.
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
        MIN_CORE_FEE_PER_BYTE,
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

    Ok(SignedMasternodeWithdrawal::Legacy(
        state_transition,
        identity_id,
    ))
}

/// Broadcast a persisted V2 registered-payout withdrawal and settle it against
/// its strict execution proof.
async fn broadcast_registered_masternode_withdrawal(
    sdk: &dash_sdk::Sdk,
    persister: &dyn PlatformWalletPersistence,
    prepared: &PreparedRegisteredPayoutWithdrawal,
    pending: &PendingRegisteredPayoutWithdrawal,
    pre_balance: u64,
) -> Result<u64, PlatformWalletError> {
    let delivery = broadcast_tracking_delivery(sdk, &prepared.state_transition, None).await;
    let owner_id = prepared.preview.owner_id;
    settle_registered_masternode_withdrawal(
        persister,
        sdk.network,
        prepared,
        pending,
        pre_balance,
        delivery,
        || {
            prepared
                .state_transition
                .wait_for_response::<StateTransitionProofResult>(sdk, None)
        },
        || async move {
            IdentityBalance::fetch(sdk, owner_id)
                .await
                .map_err(PlatformWalletError::Sdk)
        },
    )
    .await
}

/// Settle a V2 registered-payout withdrawal after its broadcast attempt.
///
/// - [`BroadcastDelivery::NeverDelivered`]: nothing left the wallet, so the
///   persisted pending record is removed and a retryable error is returned.
/// - [`BroadcastDelivery::Admitted`] / [`BroadcastDelivery::MaybeDelivered`]:
///   waits strictly for the proved withdrawal document and checks it against
///   the exact preview (including `coreFee` and ordered outputs). Only on a
///   matching proof is the pending record removed. Any wait error, stale-policy
///   verdict, or preview mismatch keeps the pending record persisted and
///   returns [`PlatformWalletError::MasternodeWithdrawalUnconfirmed`] for
///   proved reconciliation.
#[allow(clippy::too_many_arguments)]
async fn settle_registered_masternode_withdrawal<W, WFut, B, BFut>(
    persister: &dyn PlatformWalletPersistence,
    network: Network,
    prepared: &PreparedRegisteredPayoutWithdrawal,
    pending: &PendingRegisteredPayoutWithdrawal,
    pre_balance: u64,
    delivery: BroadcastDelivery,
    wait: W,
    fetch_post_balance: B,
) -> Result<u64, PlatformWalletError>
where
    W: FnOnce() -> WFut,
    WFut: std::future::Future<Output = Result<StateTransitionProofResult, dash_sdk::Error>>,
    B: FnOnce() -> BFut,
    BFut: std::future::Future<Output = Result<Option<IdentityBalance>, PlatformWalletError>>,
{
    let identity_id = prepared.preview.owner_id;
    let amount_credits = prepared.preview.gross_amount_credits;

    let broadcast_answer = match delivery {
        BroadcastDelivery::Admitted => None,
        BroadcastDelivery::NeverDelivered(e) => {
            if let Err(remove_err) =
                persister.remove_pending_masternode_withdrawal(network, &pending.transition_hash)
            {
                tracing::warn!(
                    identity = %identity_id,
                    error = %remove_err,
                    "failed to remove unsent pending masternode withdrawal"
                );
            }
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "masternode withdrawal failed: {e}"
            )));
        }
        BroadcastDelivery::MaybeDelivered(e) => {
            tracing::warn!(
                identity = %identity_id,
                error = %e,
                "registered masternode withdrawal broadcast may have been delivered; \
                 falling through to the result wait"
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
        Ok(proof_result) => match prepared.verify_proof_result(proof_result, network) {
            Ok(_verified_withdrawal) => {
                if let Err(remove_err) = persister
                    .remove_pending_masternode_withdrawal(network, &pending.transition_hash)
                {
                    tracing::warn!(
                        identity = %identity_id,
                        error = %remove_err,
                        "failed to remove settled pending masternode withdrawal"
                    );
                }
                match fetch_post_balance().await {
                    Ok(Some(balance)) => Ok(balance),
                    Ok(None) => Ok(pre_balance.saturating_sub(amount_credits)),
                    Err(e) => {
                        tracing::warn!(
                            identity = %identity_id,
                            error = %e,
                            "post-proof balance read failed after proved registered withdrawal; \
                             returning pre-balance minus withdrawn amount"
                        );
                        Ok(pre_balance.saturating_sub(amount_credits))
                    }
                }
            }
            Err(mismatch) => Err(unconfirmed(mismatch.to_string())),
        },
        Err(e) => Err(unconfirmed(e.to_string())),
    }
}

/// Reconcile a persisted [`PendingRegisteredPayoutWithdrawal`] against proved
/// Platform state without trusting unauthenticated endpoint answers:
///
/// 1. Fetch the deterministic withdrawal document (`pending.expected_document_id`)
///    with a proof. If present (in any lifecycle status), verify it against the
///    persisted preview, remove the pending record, and return
///    [`MasternodeWithdrawalReconciliation::Executed`].
/// 2. If absent, check proved block status via
///    [`dash_sdk::Sdk::state_transition_status_by_hash`]. A proved
///    [`TransitionStatusByHash::InBlock`] with a non-zero error code settles
///    the attempt as [`MasternodeWithdrawalReconciliation::Failed`] and removes
///    the pending record.
/// 3. Check the proved owner identity nonce. If the signed nonce is still
///    unused, keep the pending record intact and return
///    [`MasternodeWithdrawalReconciliation::Pending`] (the caller may
///    rebroadcast `pending.deserialize_state_transition()`). If the nonce is
///    consumed and the withdrawal document is proved absent at a block height
///    `>=` the nonce proof height (re-fetching the document once when the
///    initial document proof was older), remove the pending record and return
///    [`MasternodeWithdrawalReconciliation::Failed`].
pub async fn reconcile_pending_masternode_withdrawal(
    sdk: &dash_sdk::Sdk,
    persister: &dyn PlatformWalletPersistence,
    network: Network,
    pending: &PendingRegisteredPayoutWithdrawal,
) -> Result<MasternodeWithdrawalReconciliation, PlatformWalletError> {
    reconcile_pending_masternode_withdrawal_with(
        persister,
        network,
        pending,
        || async {
            let (doc, metadata) = sdk
                .fetch_identity_withdrawal_by_id_with_metadata(pending.expected_document_id)
                .await?;
            Ok((doc, metadata.height))
        },
        || async {
            sdk.state_transition_status_by_hash(pending.transition_hash, None)
                .await
                .ok()
        },
        || async {
            let (nonce, metadata) =
                IdentityNonceFetcher::fetch_with_metadata(sdk, pending.owner_id, None).await?;
            Ok((nonce.map(|fetcher| fetcher.0), metadata.height))
        },
    )
    .await
}

async fn reconcile_pending_masternode_withdrawal_with<FD, FDFut, FS, FSFut, FN, FNFut>(
    persister: &dyn PlatformWalletPersistence,
    network: Network,
    pending: &PendingRegisteredPayoutWithdrawal,
    mut fetch_doc: FD,
    fetch_tx_status: FS,
    fetch_nonce: FN,
) -> Result<MasternodeWithdrawalReconciliation, PlatformWalletError>
where
    FD: FnMut() -> FDFut,
    FDFut: std::future::Future<
        Output = Result<(Option<IdentityWithdrawal>, u64), PlatformWalletError>,
    >,
    FS: FnOnce() -> FSFut,
    FSFut: std::future::Future<Output = Option<TransitionStatusByHash>>,
    FN: FnOnce() -> FNFut,
    FNFut: std::future::Future<Output = Result<(Option<IdentityNonce>, u64), PlatformWalletError>>,
{
    let (doc, doc_height) = fetch_doc().await?;
    if let Some(withdrawal) = doc {
        pending.verify_withdrawal(&withdrawal)?;
        persister
            .remove_pending_masternode_withdrawal(network, &pending.transition_hash)
            .map_err(|e| PlatformWalletError::Persistence(e.to_string()))?;
        return Ok(MasternodeWithdrawalReconciliation::Executed(withdrawal));
    }

    if let Some(TransitionStatusByHash::InBlock {
        block_height,
        transaction,
        ..
    }) = fetch_tx_status().await
    {
        if transaction.code != 0 {
            persister
                .remove_pending_masternode_withdrawal(network, &pending.transition_hash)
                .map_err(|e| PlatformWalletError::Persistence(e.to_string()))?;
            return Ok(MasternodeWithdrawalReconciliation::Failed {
                consensus_code: Some(transaction.code),
                reason: format!(
                    "registered payout withdrawal committed in block {block_height} with \
                     consensus error code {}",
                    transaction.code
                ),
            });
        }
        if doc_height < block_height {
            let (refetched_doc, _) = fetch_doc().await?;
            if let Some(withdrawal) = refetched_doc {
                pending.verify_withdrawal(&withdrawal)?;
                persister
                    .remove_pending_masternode_withdrawal(network, &pending.transition_hash)
                    .map_err(|e| PlatformWalletError::Persistence(e.to_string()))?;
                return Ok(MasternodeWithdrawalReconciliation::Executed(withdrawal));
            }
        }
        return Ok(MasternodeWithdrawalReconciliation::Pending);
    }

    let (stored_nonce, nonce_height) = fetch_nonce().await?;
    let nonce_unused =
        stored_nonce.is_none_or(|stored| identity_nonce_proves_unused(stored, pending.nonce));
    if nonce_unused {
        return Ok(MasternodeWithdrawalReconciliation::Pending);
    }

    if doc_height < nonce_height {
        let (refetched_doc, refetched_height) = fetch_doc().await?;
        if let Some(withdrawal) = refetched_doc {
            pending.verify_withdrawal(&withdrawal)?;
            persister
                .remove_pending_masternode_withdrawal(network, &pending.transition_hash)
                .map_err(|e| PlatformWalletError::Persistence(e.to_string()))?;
            return Ok(MasternodeWithdrawalReconciliation::Executed(withdrawal));
        }
        if refetched_height < nonce_height {
            return Ok(MasternodeWithdrawalReconciliation::Pending);
        }
    }

    persister
        .remove_pending_masternode_withdrawal(network, &pending.transition_hash)
        .map_err(|e| PlatformWalletError::Persistence(e.to_string()))?;
    Ok(MasternodeWithdrawalReconciliation::Failed {
        consensus_code: None,
        reason: format!(
            "identity nonce {} was consumed at height {} while withdrawal document {} was \
             proved absent",
            pending.nonce, nonce_height, pending.expected_document_id
        ),
    })
}

/// Whether Platform's proved `stored` identity nonce bitfield proves that
/// `used` has not yet been merged into the identity's nonce window.
fn identity_nonce_proves_unused(stored: IdentityNonce, used: IdentityNonce) -> bool {
    let tip = stored & IDENTITY_NONCE_VALUE_FILTER;
    if used > tip {
        return true;
    }
    if used == tip {
        return false;
    }
    let position = tip - used;
    if position > MAX_MISSING_IDENTITY_REVISIONS {
        return false;
    }
    let missing = stored & MISSING_IDENTITY_REVISIONS_FILTER;
    missing & (1u64 << (position - 1 + IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES)) != 0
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
    use crate::changeset::{ClientStartState, PersistenceError, PlatformWalletChangeSet};
    use crate::wallet::platform_wallet::WalletId;
    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_client::DapiClientError;
    use dash_sdk::dapi_grpc::tonic::{Code, Status};
    use dash_sdk::error::StateTransitionBroadcastError;
    use dash_sdk::platform::blocks::BlockTransaction;
    use dash_sdk::platform::transition::registered_payout_withdrawal::is_stale_policy_error;
    use dash_sdk::SdkBuilder;
    use dashcore::crypto::ecdsa::{EcdsaPublicKey as PublicKey, EcdsaSecretKey as SecretKey};
    use dashcore::{ProTxHash, PubkeyHash, ScriptHash, TxOut, Txid};
    use dpp::consensus::basic::{BasicError, UnsupportedFeatureError};
    use dpp::consensus::state::identity::registered_payout_withdrawal_error::{
        RegisteredPayoutWithdrawalError, RegisteredPayoutWithdrawalRefusal,
    };
    use dpp::consensus::ConsensusError;
    use dpp::document::{Document, DocumentV0};
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{PartialIdentity, Purpose, SecurityLevel};
    use dpp::platform_value::{platform_value, Value};
    use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use dpp::system_data_contracts::withdrawals_contract;
    use dpp::system_data_contracts::withdrawals_contract::v1::document_types::withdrawal;
    use dpp::system_data_contracts::withdrawals_contract::WithdrawalStatus;
    use dpp::version::PlatformVersion;
    use dpp::withdrawal::payout_policy::{encode_outputs, PayoutPolicy, PayoutPolicyEntry};
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::str::FromStr;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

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
            &PendingWithdrawalMemoryPersister::default(),
            WITHDRAWN_FROM,
            WITHDRAWN,
            MasternodeWithdrawalKey::Owner,
            hash,
            DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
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

    #[derive(Default)]
    struct PendingWithdrawalMemoryPersister {
        records: Mutex<BTreeMap<[u8; 32], PendingRegisteredPayoutWithdrawal>>,
        fail_persist: AtomicBool,
        persist_calls: AtomicUsize,
        remove_calls: AtomicUsize,
    }

    impl PendingWithdrawalMemoryPersister {
        fn snapshot(&self) -> Vec<PendingRegisteredPayoutWithdrawal> {
            self.records.lock().unwrap().values().cloned().collect()
        }
    }

    impl PlatformWalletPersistence for PendingWithdrawalMemoryPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }

        fn persist_pending_masternode_withdrawal(
            &self,
            _network: Network,
            pending: &PendingRegisteredPayoutWithdrawal,
        ) -> Result<(), PersistenceError> {
            self.persist_calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_persist.load(Ordering::SeqCst) {
                return Err(PersistenceError::backend("disk full"));
            }
            self.records
                .lock()
                .unwrap()
                .insert(pending.transition_hash, pending.clone());
            Ok(())
        }

        fn remove_pending_masternode_withdrawal(
            &self,
            _network: Network,
            transition_hash: &[u8; 32],
        ) -> Result<(), PersistenceError> {
            self.remove_calls.fetch_add(1, Ordering::SeqCst);
            self.records.lock().unwrap().remove(transition_hash);
            Ok(())
        }

        fn load_pending_masternode_withdrawals(
            &self,
            _network: Network,
        ) -> Result<Vec<PendingRegisteredPayoutWithdrawal>, PersistenceError> {
            Ok(self.snapshot())
        }
    }

    fn golden_non_palindromic_pro_tx_hash() -> ([u8; 32], Identifier) {
        let display_hex = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        let wire_bytes = Txid::from_str(display_hex)
            .expect("valid display txid")
            .to_byte_array();
        let canonical_pro_tx = ProTxHash::from_str(display_hex).expect("valid display ProTxHash");
        let canonical_owner_id = Identifier::new(canonical_pro_tx.to_byte_array());
        // Wire bytes and canonical owner ID bytes must be exact reverses (non-palindromic).
        assert_ne!(wire_bytes, canonical_owner_id.to_buffer());
        (wire_bytes, canonical_owner_id)
    }

    fn golden_payout_policy() -> PayoutPolicy {
        PayoutPolicy::new(vec![
            PayoutPolicyEntry {
                script: ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0x11; 20])),
                share_bps: 6_000,
            },
            PayoutPolicyEntry {
                script: ScriptBuf::new_p2sh(&ScriptHash::from_byte_array([0x11; 20])),
                share_bps: 4_000,
            },
        ])
        .expect("valid golden policy")
    }

    fn registered_owner_identity(owner_id: Identifier, owner_key: IdentityPublicKey) -> Identity {
        Identity::V0(IdentityV0 {
            id: owner_id,
            public_keys: BTreeMap::from([(owner_key.id(), owner_key)]),
            balance: 500_000_000,
            revision: 1,
        })
    }

    fn proved_registered_withdrawal_document(
        prepared: &PreparedRegisteredPayoutWithdrawal,
        status: u8,
        core_fee_override: Option<u32>,
        outputs_blob_override: Option<Vec<u8>>,
    ) -> Document {
        let core_fee = core_fee_override.unwrap_or(prepared.preview.core_fee_duffs);
        let outputs_blob =
            outputs_blob_override.unwrap_or_else(|| prepared.preview.encoded_outputs.clone());
        let first_script = prepared.preview.outputs[0]
            .output_script
            .as_bytes()
            .to_vec();
        Document::V0(DocumentV0 {
            id: prepared.expected_document_id,
            owner_id: prepared.preview.owner_id,
            properties: BTreeMap::from([
                (
                    withdrawal::properties::AMOUNT.to_string(),
                    Value::U64(prepared.preview.gross_amount_credits),
                ),
                (
                    withdrawal::properties::CORE_FEE_PER_BYTE.to_string(),
                    Value::U32(prepared.preview.core_fee_per_byte),
                ),
                (
                    withdrawal::properties::POOLING.to_string(),
                    Value::U8(Pooling::Never as u8),
                ),
                (
                    withdrawal::properties::OUTPUT_SCRIPT.to_string(),
                    Value::Bytes(first_script),
                ),
                (
                    withdrawal::properties::STATUS.to_string(),
                    Value::U8(status),
                ),
                ("kind".to_string(), platform_value!(1u8)),
                (
                    "policyCommitment".to_string(),
                    Value::Bytes32(prepared.preview.policy_commitment),
                ),
                ("coreFee".to_string(), Value::U32(core_fee)),
                ("outputs".to_string(), Value::Bytes(outputs_blob)),
            ]),
            revision: Some(1),
            created_at: Some(1_700_000_000_000),
            updated_at: Some(1_700_000_001_000),
            created_at_block_height: Some(100),
            updated_at_block_height: Some(101),
            ..Default::default()
        })
    }

    async fn sample_prepared_registered_withdrawal() -> (
        [u8; 32],
        PreparedRegisteredPayoutWithdrawal,
        PendingRegisteredPayoutWithdrawal,
    ) {
        let (wire_pro_tx, owner_id) = golden_non_palindromic_pro_tx_hash();
        let (signer, owner_hash, owner_key) = fixture();
        let identity = registered_owner_identity(owner_id, owner_key.clone());
        let policy = golden_payout_policy();
        let identity_signer = DerivedKeyIdentitySigner {
            signer: &signer,
            path: DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap(),
            expected_key_hash160: owner_hash,
        };
        let prepared = prepare_registered_payout_withdrawal(
            &identity,
            &policy,
            100_000_000,
            MIN_CORE_FEE_PER_BYTE,
            0,
            9,
            Some(&owner_key),
            &identity_signer,
            Network::Testnet,
            PlatformVersion::latest(),
        )
        .await
        .expect("prepares V2 withdrawal");
        let pending = PendingRegisteredPayoutWithdrawal::from_prepared(wire_pro_tx, &prepared);
        (wire_pro_tx, prepared, pending)
    }

    #[tokio::test]
    async fn should_reverse_non_palindromic_pro_tx_hash_to_canonical_owner_id_and_persist_v2_before_broadcast(
    ) {
        let (wire_pro_tx, canonical_owner_id) = golden_non_palindromic_pro_tx_hash();
        assert_eq!(
            owner_identity_id_from_wire_pro_tx_hash(wire_pro_tx),
            canonical_owner_id
        );

        let (signer, owner_hash, owner_key) = fixture();
        let identity = registered_owner_identity(canonical_owner_id, owner_key);
        let policy = golden_payout_policy();
        let path = DerivationPath::from_str("m/9'/1'/3'/2'/0").unwrap();
        let gross_credits = 100_000_000u64;
        let expected_commitment =
            hex::decode("08d614cc25376289bc29025fe577e18f7e49abbb91d11301e5278107b52fccc6")
                .expect("golden hex");

        // 1) Preview uses canonical owner ID reversed from wire pro_tx_hash.
        let mut preview_sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .expect("mock sdk");
        preview_sdk
            .mock()
            .expect_fetch(
                canonical_owner_id,
                Some(MasternodePayoutPolicy(Some(policy.clone()))),
            )
            .await
            .expect("mock policy");
        let preview = preview_masternode_withdrawal(&preview_sdk, wire_pro_tx, gross_credits)
            .await
            .expect("preview succeeds")
            .expect("enrolled policy produces preview");
        assert_eq!(preview.owner_id, canonical_owner_id);
        assert_eq!(
            preview.policy_commitment.as_slice(),
            expected_commitment.as_slice()
        );

        // 2) Pre-broadcast persistence failure aborts BEFORE any broadcast attempt.
        let mut fail_sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .expect("mock sdk");
        fail_sdk
            .mock()
            .expect_fetch(canonical_owner_id, Some(identity.clone()))
            .await
            .expect("mock identity")
            .expect_fetch(
                canonical_owner_id,
                Some(MasternodePayoutPolicy(Some(policy.clone()))),
            )
            .await
            .expect("mock policy")
            .expect_fetch(canonical_owner_id, Some(IdentityNonceFetcher(6)))
            .await
            .expect("mock nonce");

        let failing_persister = PendingWithdrawalMemoryPersister::default();
        failing_persister.fail_persist.store(true, Ordering::SeqCst);
        let err = execute_masternode_withdrawal(
            &fail_sdk,
            &failing_persister,
            wire_pro_tx,
            gross_credits,
            MasternodeWithdrawalKey::Owner,
            owner_hash,
            path.clone(),
            None,
            &signer,
        )
        .await
        .expect_err("persistence failure must abort before broadcast");
        assert_eq!(err.payment_delivery(), crate::PaymentDelivery::NotSent);
        assert!(
            matches!(err.dispatched_source(), PlatformWalletError::Persistence(_)),
            "{err:?}"
        );
        assert_eq!(failing_persister.persist_calls.load(Ordering::SeqCst), 1);
        assert!(failing_persister.snapshot().is_empty());

        // 3) When persistence succeeds, the exact signed V2 bytes, expected
        //    deterministic document ID, and transition hash are stored BEFORE
        //    broadcast (even when the mock broadcast is unmocked and fails as
        //    MaybeDelivered/Unconfirmed).
        let mut persist_sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .expect("mock sdk");
        persist_sdk
            .mock()
            .expect_fetch(canonical_owner_id, Some(identity))
            .await
            .expect("mock identity")
            .expect_fetch(
                canonical_owner_id,
                Some(MasternodePayoutPolicy(Some(policy))),
            )
            .await
            .expect("mock policy")
            .expect_fetch(canonical_owner_id, Some(IdentityNonceFetcher(6)))
            .await
            .expect("mock nonce");

        let persister = PendingWithdrawalMemoryPersister::default();
        let outcome = execute_masternode_withdrawal(
            &persist_sdk,
            &persister,
            wire_pro_tx,
            gross_credits,
            MasternodeWithdrawalKey::Owner,
            owner_hash,
            path,
            None,
            &signer,
        )
        .await;
        assert!(
            matches!(
                outcome,
                Err(PlatformWalletError::MasternodeWithdrawalUnconfirmed { identity_id, .. })
                    if identity_id == canonical_owner_id
            ),
            "unmocked broadcast leaves withdrawal unconfirmed with pending record kept: {outcome:?}"
        );
        let stored = persister.snapshot();
        assert_eq!(stored.len(), 1);
        let pending = &stored[0];
        assert_eq!(pending.pro_tx_hash, wire_pro_tx);
        assert_eq!(pending.owner_id, canonical_owner_id);
        assert_eq!(pending.nonce, 7);
        assert_eq!(
            pending.policy_commitment.as_slice(),
            expected_commitment.as_slice()
        );
        assert_eq!(
            pending.expected_document_id,
            Document::generate_document_id_v1(
                &withdrawals_contract::ID,
                &canonical_owner_id,
                withdrawal::NAME,
                &pending.policy_commitment,
                7,
            )
        );
        let roundtripped = pending
            .deserialize_state_transition()
            .expect("persisted transition bytes deserialize");
        assert_eq!(
            roundtripped.transaction_id().expect("hashes"),
            pending.transition_hash
        );
        assert!(matches!(
            roundtripped,
            StateTransition::IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition::V2(_))
        ));
    }

    #[tokio::test]
    async fn should_settle_registered_withdrawal_and_reject_preview_vs_actual_fee_mismatch() {
        let (_, prepared, pending) = sample_prepared_registered_withdrawal().await;
        let persister = PendingWithdrawalMemoryPersister::default();

        // 1) NeverDelivered removes the persisted pending record and returns retryable error.
        persister
            .persist_pending_masternode_withdrawal(Network::Testnet, &pending)
            .unwrap();
        let never = settle_registered_masternode_withdrawal(
            &persister,
            Network::Testnet,
            &prepared,
            &pending,
            500_000_000,
            BroadcastDelivery::NeverDelivered(dash_sdk::Error::DapiClientError(
                DapiClientError::NoAvailableAddresses,
            )),
            || std::future::ready(Err(wait_timeout())),
            || std::future::ready(Ok(None)),
        )
        .await;
        assert!(matches!(
            never,
            Err(PlatformWalletError::InvalidIdentityData(_))
        ));
        assert!(persister.snapshot().is_empty());

        // 2) Admitted + matching proved document (even at POOLED status) removes pending
        //    and returns proved post-withdrawal balance.
        persister
            .persist_pending_masternode_withdrawal(Network::Testnet, &pending)
            .unwrap();
        let pooled_doc = proved_registered_withdrawal_document(
            &prepared,
            WithdrawalStatus::POOLED as u8,
            None,
            None,
        );
        let settled = settle_registered_masternode_withdrawal(
            &persister,
            Network::Testnet,
            &prepared,
            &pending,
            500_000_000,
            BroadcastDelivery::Admitted,
            || {
                std::future::ready(Ok(StateTransitionProofResult::VerifiedDocuments(
                    BTreeMap::from([(prepared.expected_document_id, Some(pooled_doc))]),
                )))
            },
            || std::future::ready(Ok(Some(399_999_500))),
        )
        .await
        .expect("matching proof settles withdrawal");
        assert_eq!(settled, 399_999_500);
        assert!(persister.snapshot().is_empty());

        // 3) Preview vs actual fee mismatch keeps pending persisted and reports Unconfirmed.
        persister
            .persist_pending_masternode_withdrawal(Network::Testnet, &pending)
            .unwrap();
        let tampered_fee = prepared.preview.core_fee_duffs + 1;
        let mut tampered_outputs: Vec<TxOut> = prepared
            .preview
            .outputs
            .iter()
            .map(|o| TxOut {
                value: o.amount_duffs,
                script_pubkey: o.output_script.clone(),
            })
            .collect();
        tampered_outputs[0].value -= 1;
        let tampered_blob =
            encode_outputs(&tampered_outputs, prepared.preview.net_amount_duffs - 1)
                .expect("encodes tampered outputs");
        let bad_fee_doc = proved_registered_withdrawal_document(
            &prepared,
            WithdrawalStatus::QUEUED as u8,
            Some(tampered_fee),
            Some(tampered_blob),
        );
        let mismatch = settle_registered_masternode_withdrawal(
            &persister,
            Network::Testnet,
            &prepared,
            &pending,
            500_000_000,
            BroadcastDelivery::Admitted,
            || {
                std::future::ready(Ok(StateTransitionProofResult::VerifiedDocuments(
                    BTreeMap::from([(prepared.expected_document_id, Some(bad_fee_doc))]),
                )))
            },
            || std::future::ready(Ok(Some(400_000_000))),
        )
        .await;
        let Err(PlatformWalletError::MasternodeWithdrawalUnconfirmed { reason, .. }) = mismatch
        else {
            panic!("expected Unconfirmed on fee mismatch, got {mismatch:?}");
        };
        assert!(reason.contains("core fee mismatch"), "{reason}");
        assert_eq!(
            persister.snapshot().len(),
            1,
            "fee mismatch must keep pending record persisted"
        );
    }

    #[tokio::test]
    async fn should_preserve_pending_on_stale_policy_verdict_and_reconcile_proved_failure() {
        let (_, prepared, pending) = sample_prepared_registered_withdrawal().await;
        let persister = PendingWithdrawalMemoryPersister::default();
        persister
            .persist_pending_masternode_withdrawal(Network::Testnet, &pending)
            .unwrap();

        let stale_consensus = ConsensusError::from(RegisteredPayoutWithdrawalError::new(
            prepared.preview.owner_id,
            RegisteredPayoutWithdrawalRefusal::StalePolicy,
        ));
        let stale_wait_err =
            dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
                code: 40000,
                message: "policy commitment is stale".to_string(),
                cause: Some(stale_consensus),
            });
        assert!(is_stale_policy_error(&stale_wait_err));

        // Unauthenticated stale-policy verdict keeps pending persisted as Unconfirmed.
        let unconfirmed = settle_registered_masternode_withdrawal(
            &persister,
            Network::Testnet,
            &prepared,
            &pending,
            500_000_000,
            BroadcastDelivery::Admitted,
            || std::future::ready(Err(stale_wait_err)),
            || std::future::ready(Ok(None)),
        )
        .await;
        let Err(PlatformWalletError::MasternodeWithdrawalUnconfirmed { reason, .. }) = unconfirmed
        else {
            panic!("expected Unconfirmed, got {unconfirmed:?}");
        };
        assert!(reason.contains("stale"), "{reason}");
        assert_eq!(persister.snapshot().len(), 1);

        // Once the failed transition is proved in a block with non-zero code, reconciliation
        // marks it Failed and removes the pending record.
        let failed_block_tx = BlockTransaction {
            state_transition: prepared.state_transition.clone(),
            hash: pending.transition_hash,
            code: 40000,
            result_data: Vec::new(),
            gas_used: 12_345,
        };
        let reconciled = reconcile_pending_masternode_withdrawal_with(
            &persister,
            Network::Testnet,
            &pending,
            || std::future::ready(Ok((None, 250))),
            || {
                std::future::ready(Some(TransitionStatusByHash::InBlock {
                    block_height: 250,
                    block_hash: [0xaa; 32],
                    block_time_ms: 1_700_000_250_000,
                    transaction: Box::new(failed_block_tx),
                }))
            },
            || std::future::ready(Ok((Some(pending.nonce), 250))),
        )
        .await
        .expect("reconciliation succeeds");
        assert!(
            matches!(
                reconciled,
                MasternodeWithdrawalReconciliation::Failed {
                    consensus_code: Some(40000),
                    ..
                }
            ),
            "{reconciled:?}"
        );
        assert!(persister.snapshot().is_empty());
    }

    #[tokio::test]
    async fn should_reconcile_timeout_across_executed_pending_consumed_nonce_and_cross_height_race()
    {
        let (_, prepared, pending) = sample_prepared_registered_withdrawal().await;
        let persister = PendingWithdrawalMemoryPersister::default();

        // (a) Timeout leaves pending persisted; reconciliation finds proved COMPLETE document
        //     -> verifies preview, removes pending, returns Executed.
        persister
            .persist_pending_masternode_withdrawal(Network::Testnet, &pending)
            .unwrap();
        let complete_doc = proved_registered_withdrawal_document(
            &prepared,
            WithdrawalStatus::COMPLETE as u8,
            None,
            None,
        );
        let complete_withdrawal =
            IdentityWithdrawal::try_from_document(&complete_doc, Network::Testnet)
                .expect("decodes complete registered withdrawal");
        let executed = reconcile_pending_masternode_withdrawal_with(
            &persister,
            Network::Testnet,
            &pending,
            || std::future::ready(Ok((Some(complete_withdrawal.clone()), 300))),
            || std::future::ready(None),
            || std::future::ready(Ok((Some(pending.nonce), 300))),
        )
        .await
        .expect("reconciles executed");
        assert_eq!(
            executed,
            MasternodeWithdrawalReconciliation::Executed(complete_withdrawal.clone())
        );
        assert!(persister.snapshot().is_empty());

        // (b) Document absent + nonce still unused -> Pending, record preserved intact
        //     for idempotent rebroadcast of exact signed bytes.
        persister
            .persist_pending_masternode_withdrawal(Network::Testnet, &pending)
            .unwrap();
        let still_pending = reconcile_pending_masternode_withdrawal_with(
            &persister,
            Network::Testnet,
            &pending,
            || std::future::ready(Ok((None, 310))),
            || {
                std::future::ready(Some(TransitionStatusByHash::Unknown {
                    node_height: Some(310),
                }))
            },
            || std::future::ready(Ok((Some(pending.nonce - 1), 310))),
        )
        .await
        .expect("reconciles pending");
        assert_eq!(still_pending, MasternodeWithdrawalReconciliation::Pending);
        assert_eq!(persister.snapshot(), vec![pending.clone()]);

        // (c) Cross-height race: initial doc absent at height 310, nonce consumed at 315;
        //     refetch at 315 finds the document -> Executed (never falsely Failed!).
        let calls = AtomicUsize::new(0);
        let refetched_exec = reconcile_pending_masternode_withdrawal_with(
            &persister,
            Network::Testnet,
            &pending,
            || {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                let result = if n == 0 {
                    Ok((None, 310))
                } else {
                    Ok((Some(complete_withdrawal.clone()), 315))
                };
                std::future::ready(result)
            },
            || std::future::ready(None),
            || std::future::ready(Ok((Some(pending.nonce), 315))),
        )
        .await
        .expect("reconciles refetched executed");
        assert_eq!(
            refetched_exec,
            MasternodeWithdrawalReconciliation::Executed(complete_withdrawal)
        );
        assert!(persister.snapshot().is_empty());

        // (d) Cross-height race where refetch is still behind nonce height -> Pending (safe).
        persister
            .persist_pending_masternode_withdrawal(Network::Testnet, &pending)
            .unwrap();
        let lagging_refetch = reconcile_pending_masternode_withdrawal_with(
            &persister,
            Network::Testnet,
            &pending,
            || std::future::ready(Ok((None, 310))),
            || std::future::ready(None),
            || std::future::ready(Ok((Some(pending.nonce), 315))),
        )
        .await
        .expect("lagging refetch stays pending");
        assert_eq!(lagging_refetch, MasternodeWithdrawalReconciliation::Pending);
        assert_eq!(persister.snapshot().len(), 1);

        // (e) Coherent absence at height >= nonce height with consumed nonce -> Failed + removed.
        let coherent_failed = reconcile_pending_masternode_withdrawal_with(
            &persister,
            Network::Testnet,
            &pending,
            || std::future::ready(Ok((None, 320))),
            || std::future::ready(None),
            || std::future::ready(Ok((Some(pending.nonce), 320))),
        )
        .await
        .expect("reconciles coherent failure");
        assert!(
            matches!(
                coherent_failed,
                MasternodeWithdrawalReconciliation::Failed {
                    consensus_code: None,
                    ..
                }
            ),
            "{coherent_failed:?}"
        );
        assert!(persister.snapshot().is_empty());
    }
}
