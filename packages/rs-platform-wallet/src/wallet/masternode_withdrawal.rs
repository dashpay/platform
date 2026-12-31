//! Claim (withdraw) Platform credits from a masternode's owner identity.

use crate::WalletResult;
use dash_sdk::platform::types::identity_with_keys::fetch_large_identity;
use std::cmp::Reverse;
use std::fmt;
use std::time::Duration;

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

use dash_sdk::dapi_client::DapiRequestExecutor;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::proto::{
    get_status_request::GetStatusRequestV0, get_status_response, GetStatusRequest,
    GetStatusResponse, ResponseMetadata,
};
use dash_sdk::platform::transition::broadcast::{BroadcastStateTransition, TypedWaitResult};
use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
use dash_sdk::RequestSettings;
use dpp::identity::core_script::CoreScript;
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;

use crate::broadcast_outcome::{broadcast_tracking_delivery, BroadcastDelivery};
use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use crate::wallet::core::is_signable_funding_account;
use crate::wallet::identity::network::{
    check_withdrawal_destination, credit_signing_key, select_owner_withdrawal_key,
    select_transfer_withdrawal_key,
};
use crate::wallet::platform_wallet::identity_withdrawal::{is_stored_by, read_withdrawal_document};
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::provider_key_at_index::ProviderKeyKind;
use crate::write_evidence::{split_typed_wait, WriteEvidence, WriteStep, Written};

/// Most reads of the document an executed withdrawal stores, while the nodes that answer are
/// behind the block the result wait's proof is of.
const DOCUMENT_READS: u32 = 3;

/// The wait between those reads.
const DOCUMENT_REREAD_DELAY: Duration = Duration::from_secs(1);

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
/// node's registered payout address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasternodeWithdrawalKeys {
    /// `Some((index, path))` when the masternode's owner key is one of this
    /// wallet's `ProviderOwnerKeys` (`m/9'/coin'/3'/2'/index`).
    pub owner_key: Option<(u32, DerivationPath)>,
    /// `Some(path)` when the registered payout script is a P2PKH to one of
    /// this wallet's funding-account addresses — the identity's `TRANSFER`
    /// key is then wallet-derivable at that path.
    pub transfer_key: Option<DerivationPath>,
    /// The registered payout address (base58 for this wallet's network), or `None` when the node
    /// has no payout script on record or it isn't encodable as an address.
    pub payout_address: Option<String>,
    /// hash160 of the registered payout script's pubkey when it is P2PKH
    /// (the `TRANSFER` identity key's data); `None` for P2SH / unknown.
    pub payout_key_hash160: Option<[u8; 20]>,
}

impl MasternodeWithdrawalKeys {
    fn registered_address(&self, network: Network) -> WalletResult<DashAddress> {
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PayoutRule {
    /// Use Drive's varint-ordered keys and bounded fallback window.
    Legacy,
    /// Choose the highest enabled numeric key ID within the transfer key limit.
    Capped(u16),
    /// Require both known rules to pay the same script across a possible upgrade.
    RequireAgreement,
    /// Refuse when the wallet cannot model a protocol version.
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DriveProtocolVersions {
    pub current: u32,
    pub next_epoch: u32,
}

impl PayoutRule {
    fn for_protocol(version: u32) -> Option<Self> {
        let platform_version = PlatformVersion::get_optional(version)?;
        match platform_version
            .drive
            .methods
            .identity
            .keys
            .fetch
            .fetch_withdrawal_destination_key
        {
            0 => Some(Self::Legacy),
            1 => platform_version
                .system_limits
                .max_transfer_keys_read_for_withdrawal
                .map(Self::Capped),
            _ => None,
        }
    }

    fn select(proved: u32, latest_verified: u32, status: Option<DriveProtocolVersions>) -> Self {
        let Some(proved_rule) = Self::for_protocol(proved) else {
            return Self::Unsupported;
        };
        let Some(latest_rule) = Self::for_protocol(PlatformVersion::latest().protocol_version)
        else {
            return Self::Unsupported;
        };
        if latest_verified > proved && Self::for_protocol(latest_verified).is_none() {
            return Self::Unsupported;
        }
        // Status is unproved and can only veto a payout. Omitted fields decode as zero.
        if let Some(versions) = status {
            if (versions.current != 0 && Self::for_protocol(versions.current).is_none())
                || (versions.next_epoch != 0 && Self::for_protocol(versions.next_epoch).is_none())
            {
                return Self::Unsupported;
            }
        }

        // Protocol versions only advance. An older identity proof cannot rule out
        // activation of a different payout rule before the withdrawal executes.
        if proved_rule == latest_rule {
            proved_rule
        } else {
            Self::RequireAgreement
        }
    }

    pub(crate) async fn fetch(sdk: &dash_sdk::Sdk, proved: u32) -> Self {
        let status = drive_protocol_versions(sdk).await;
        // A pinned SDK's construction version can differ from the network's.
        Self::select(
            proved,
            sdk.query_settings().verified_protocol_version,
            status,
        )
    }
}

async fn drive_protocol_versions(sdk: &dash_sdk::Sdk) -> Option<DriveProtocolVersions> {
    let request: GetStatusRequest = GetStatusRequestV0 {}.into();
    let settings = RequestSettings {
        retries: Some(0),
        ..RequestSettings::default()
    };
    let response = match sdk.execute(request, settings).await {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(%error, "failed to fetch Drive protocol versions from node status");
            return None;
        }
    };
    parse_drive_protocol_versions(&response.inner)
}

fn parse_drive_protocol_versions(response: &GetStatusResponse) -> Option<DriveProtocolVersions> {
    let get_status_response::Version::V0(status) = response.version.as_ref()?;
    let drive = status.version.as_ref()?.protocol.as_ref()?.drive.as_ref()?;
    Some(DriveProtocolVersions {
        current: drive.current,
        next_epoch: drive.next_epoch,
    })
}

/// The default owner payout or the reason it cannot be confirmed before signing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PayoutResolution {
    Pays(CoreScript),
    NoUsableKey,
    RuleDisagreement,
    UnsupportedProtocolVersion,
}

impl PayoutResolution {
    pub(crate) fn into_script(self) -> Option<CoreScript> {
        match self {
            Self::Pays(script) => Some(script),
            Self::NoUsableKey | Self::RuleDisagreement | Self::UnsupportedProtocolVersion => None,
        }
    }
}

/// Mirror Drive's destination for a withdrawal without an explicit output.
/// Agreement concerns the complete script, even if two different keys supply it.
pub(crate) fn drive_payout_script(identity: &Identity, rule: PayoutRule) -> PayoutResolution {
    let keys = identity
        .public_keys()
        .values()
        .filter(|key| key.purpose() == Purpose::TRANSFER);
    let key = match rule {
        PayoutRule::Legacy => {
            // RecentWithdrawalKeys reads references in descending varint byte order.
            let mut keys: Vec<_> = keys.collect();
            keys.sort_by_cached_key(|key| Reverse(key.id().encode_var_vec()));
            let mut keys = keys.into_iter();
            let Some(first) = keys.next() else {
                return PayoutResolution::NoUsableKey;
            };
            if first.is_disabled() {
                // Drive puts only the fallback window into a numeric BTreeMap.
                keys.take(DRIVE_FALLBACK_WINDOW)
                    .filter(|key| !key.is_disabled())
                    .max_by_key(|key| key.id())
            } else {
                Some(first)
            }
        }
        PayoutRule::Capped(max) => {
            // Disabled references count toward the read limit too.
            if keys.clone().nth(usize::from(max)).is_some() {
                return PayoutResolution::NoUsableKey;
            }
            keys.filter(|key| !key.is_disabled())
                .max_by_key(|key| key.id())
        }
        PayoutRule::RequireAgreement => {
            let Some(max) = PlatformVersion::latest()
                .system_limits
                .max_transfer_keys_read_for_withdrawal
            else {
                return PayoutResolution::UnsupportedProtocolVersion;
            };
            let capped = drive_payout_script(identity, PayoutRule::Capped(max)).into_script();
            let legacy = drive_payout_script(identity, PayoutRule::Legacy).into_script();
            return match (legacy, capped) {
                (Some(a), Some(b)) if a == b => PayoutResolution::Pays(a),
                (None, None) => PayoutResolution::NoUsableKey,
                _ => PayoutResolution::RuleDisagreement,
            };
        }
        PayoutRule::Unsupported => return PayoutResolution::UnsupportedProtocolVersion,
    };
    key.and_then(payout_script_for_key)
        .map_or(PayoutResolution::NoUsableKey, PayoutResolution::Pays)
}

// An unsupported winner makes the withdrawal unpayable even if an older key is usable.
fn payout_script_for_key(key: &IdentityPublicKey) -> Option<CoreScript> {
    match key.key_type() {
        KeyType::ECDSA_HASH160 => Some(CoreScript::new_p2pkh(key.public_key_hash().ok()?)),
        KeyType::BIP13_SCRIPT_HASH => Some(CoreScript::new_p2sh(key.public_key_hash().ok()?)),
        _ => None,
    }
}

const PROVIDER_KEY_WINDOW: u32 = 20;

impl PlatformWallet {
    /// Which masternode-withdrawal keys this wallet holds for the node described by
    /// `owner_key_hash` / `payout_script`, plus its payout address.
    ///
    /// `owner_key_index_hint` is a durable index the caller already knows for this owner key (the
    /// persisted ownership row, or the host's own address join). It is VERIFIED, never trusted: the
    /// key at that index is derived and compared first, so a restored wallet whose in-memory pool
    /// has no watermark (and whose owner key sits above the default scan window) still resolves.
    /// Without a hint — or if the hint doesn't match — the pool depth (at least
    /// [`PROVIDER_KEY_WINDOW`]) is scanned.
    pub fn masternode_withdrawal_keys(
        &self,
        owner_key_hash: Option<&[u8; 20]>,
        payout_script: Option<&[u8]>,
        owner_key_index_hint: Option<u32>,
    ) -> WalletResult<MasternodeWithdrawalKeys> {
        let network = self.network();

        let payout_address = payout_script.and_then(|script| {
            DashAddress::from_script(&ScriptBuf::from_bytes(script.to_vec()), network).ok()
        });
        let payout_key_hash160 = payout_address.as_ref().and_then(|address| {
            if address.address_type() != Some(AddressType::P2pkh) {
                return None;
            }
            let script = address.script_pubkey();
            let bytes = script.as_bytes();
            (bytes.len() == 25)
                .then(|| <[u8; 20]>::try_from(&bytes[3..23]).ok())
                .flatten()
        });

        let (owner_scan_max, transfer_key) = {
            let info = self.ledger().blocking_read()?;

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
    ) -> WalletResult<Option<(u32, DerivationPath)>> {
        if let Some(hint) = index_hint {
            match self.owner_key_matches_at(hint, owner_key_hash)? {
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

    fn owner_key_matches_at(
        &self,
        index: u32,
        owner_key_hash: &[u8; 20],
    ) -> WalletResult<Option<bool>> {
        let derived =
            match self.derive_provider_key_at_index(ProviderKeyKind::Owner, index, None, false) {
                Ok(derived) => derived,
                Err(PlatformWalletError::AddressNotFound(_)) => return Ok(None),
                Err(e) => return Err(e),
            };
        let hash: [u8; 20] = hash160::Hash::hash(&derived.public_key_bytes).to_byte_array();
        Ok(Some(&hash == owner_key_hash))
    }

    /// Submit an Identity Credit Withdrawal from the masternode's owner identity, signed with the
    /// wallet key chosen in `request.signing_key` and derived through `signer` at the path resolved
    /// by [`Self::masternode_withdrawal_keys`] (`keys`). Returns the identity's remaining credit
    /// balance as proven by Platform.
    ///
    /// Guards (all fail WITHOUT broadcasting):
    /// - owner path with a destination, or a key the wallet doesn't hold;
    /// - the owner path has no single registered payout address or Platform would pay elsewhere;
    /// - the identity is missing, or doesn't carry the expected
    ///   `OWNER` / `TRANSFER` key for the wallet's hash160.
    ///
    /// Outcomes of the broadcast are kept distinct. A transition that never left this wallet
    /// (refused before anything was sent) is an ordinary error and may be retried. Once a dispatch
    /// may have reached a node, anything short of a proved result, an endpoint's refusal or a
    /// consensus verdict included, is [`PlatformWalletError::MasternodeWithdrawalUnconfirmed`] and
    /// MUST NOT be retried until the claimable balance is re-read: no proof backs an endpoint's
    /// answer, and the identity nonce was already taken for this attempt, so a blind retry would
    /// submit a second withdrawal with the next one.
    ///
    /// Returns the identity's balance after the withdrawal with what the wait for it
    /// established ([`WriteStep::IdentityCreditWithdrawal`]).
    pub async fn masternode_withdraw<S: CoreSigner + ?Sized>(
        &self,
        request: MasternodeWithdrawalRequest,
        keys: &MasternodeWithdrawalKeys,
        signer: &S,
    ) -> WalletResult<Written<u64>> {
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
) -> WalletResult<Written<u64>> {
    // What an executed withdrawal pays. The signed bytes of an owner withdrawal do not name it,
    // and signing refuses one whose payout is not the expected script.
    let payout_script = destination
        .as_ref()
        .map(DashAddress::script_pubkey)
        .or_else(|| expected_payout.map(|script| ScriptBuf::from(script.to_vec())))
        .map(CoreScript::new)
        .unwrap_or_default();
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
    broadcast_masternode_withdrawal(
        sdk,
        &state_transition,
        identity_id,
        amount_credits,
        &payout_script,
    )
    .await
}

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
) -> WalletResult<(StateTransition, Identifier)> {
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

    let mut id_bytes = pro_tx_hash;
    id_bytes.reverse();
    let identity_id = Identifier::from(id_bytes);

    let (identity, metadata) = fetch_large_identity(sdk, identity_id, None).await?;
    let identity = identity.ok_or(PlatformWalletError::IdentityNotFound(identity_id))?;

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
        let rule = PayoutRule::fetch(sdk, metadata.protocol_version).await;
        let actual = match drive_payout_script(&identity, rule) {
            PayoutResolution::Pays(script) => script,
            PayoutResolution::NoUsableKey => {
                return Err(PlatformWalletError::InvalidIdentityData(
                    "Platform has no usable payout key for this masternode".to_string(),
                ));
            }
            PayoutResolution::RuleDisagreement => {
                return Err(PlatformWalletError::InvalidIdentityData(
                    "Cannot confirm the Platform payout across protocol versions. Please retry after the upgrade.".to_string(),
                ));
            }
            PayoutResolution::UnsupportedProtocolVersion => {
                return Err(PlatformWalletError::InvalidIdentityData(
                    "Cannot confirm the Platform payout for an unsupported protocol version. Please update your wallet.".to_string(),
                ));
            }
        };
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
    credit_signing_key(
        &identity,
        Some(&identity_key),
        &identity_signer,
        destination.is_none(),
        &StoppedKeyTypes::none(),
    )?;

    let definitive = |e: dash_sdk::Error| {
        crate::error::preserve_signer_key_unavailable_or(
            e,
            PlatformWalletError::identity_failure("masternode withdrawal failed"),
        )
    };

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

async fn broadcast_masternode_withdrawal(
    sdk: &dash_sdk::Sdk,
    state_transition: &StateTransition,
    identity_id: Identifier,
    amount_credits: u64,
    payout_script: &CoreScript,
) -> WalletResult<Written<u64>> {
    let delivery = broadcast_tracking_delivery(sdk, state_transition, None).await;
    settle_masternode_withdrawal(
        identity_id,
        amount_credits,
        delivery,
        || state_transition.wait_for_affected_state_with_wait_result(sdk, None),
        async |waited_at| {
            stored_its_document(sdk, state_transition, payout_script, waited_at).await
        },
    )
    .await
}

/// Whether a proved read shows the document that only the execution of the withdrawal
/// `state_transition` stores, in a block no later than the one `waited_at` is of, so that a
/// balance proved there is the one the withdrawal left. A node behind that block shows
/// nothing, and is asked again a moment later.
async fn stored_its_document(
    sdk: &dash_sdk::Sdk,
    state_transition: &StateTransition,
    payout_script: &CoreScript,
    waited_at: ResponseMetadata,
) -> WalletResult<bool> {
    let StateTransition::IdentityCreditWithdrawal(signed) = state_transition else {
        return Ok(false);
    };
    for attempt in 1.. {
        let (stored, read_at) = read_withdrawal_document(sdk, signed, payout_script).await?;
        if let Some(stored) = stored {
            return Ok(is_stored_by(&stored, signed) && stored.created_at <= waited_at.time_ms);
        }
        if read_at.height >= waited_at.height || attempt >= DOCUMENT_READS {
            break;
        }
        tokio::time::sleep(DOCUMENT_REREAD_DELAY).await;
    }
    Ok(false)
}

/// The identity's balance after the withdrawal, once a proof shows that it executed: the
/// wait's own (a receipt, from protocol version 16), or else `stored_its_document`, given the
/// block the wait's proof is of. The wait's state proof alone shows the balance at some block,
/// which a node can prove whether or not the withdrawal executed.
///
/// The balance comes back with what the wait established
/// ([`WriteStep::IdentityCreditWithdrawal`]). A withdrawal succeeds only with a result of its
/// wait, so the evidence is always that wait's: when the stored document is what shows the
/// execution, it shows it for the balance the wait proved.
async fn settle_masternode_withdrawal<W, Fut>(
    identity_id: Identifier,
    amount_credits: u64,
    delivery: BroadcastDelivery,
    wait: W,
    stored_its_document: impl AsyncFnOnce(ResponseMetadata) -> WalletResult<bool>,
) -> WalletResult<Written<u64>>
where
    W: FnOnce() -> Fut,
    Fut: std::future::Future<
        Output = Result<TypedWaitResult<StateTransitionProofResult>, dash_sdk::Error>,
    >,
{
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

    let waited = wait().await.map_err(|e| unconfirmed(e.to_string()))?;
    let execution_proved = waited.is_execution_proved();
    let (proved, wait) = split_typed_wait(waited);
    let waited_at = wait.metadata.clone();
    let withdrawn = |balance| Written {
        value: balance,
        evidence: WriteEvidence::waited(WriteStep::IdentityCreditWithdrawal, wait),
    };
    let StateTransitionProofResult::VerifiedPartialIdentity(partial) = proved else {
        return Err(unconfirmed(
            "the result proof did not carry the identity's balance".to_string(),
        ));
    };
    let balance = partial
        .balance
        .ok_or_else(|| unconfirmed("the result proof carried no identity balance".to_string()))?;
    if execution_proved {
        return Ok(withdrawn(balance));
    }
    match stored_its_document(waited_at).await {
        Ok(true) => Ok(withdrawn(balance)),
        Ok(false) => Err(unconfirmed(
            "a node answered with the identity's balance, and no proof shows that the \
             withdrawal executed"
                .to_string(),
        )),
        Err(e) => Err(unconfirmed(format!(
            "a node answered with the identity's balance, and whether the withdrawal executed \
             could not be read: {e}"
        ))),
    }
}

/// A [`CoreSigner`] over ONE raw secp256k1 secret, path-agnostic — the
/// tracked-masternode withdrawal signer, where the key was supplied by the
/// host (keychain / Keystore) instead of derived from a wallet seed.
pub struct RawSecretCoreSigner {
    secret: EcdsaSecretKey,
}

impl RawSecretCoreSigner {
    /// `secret` must be a valid secp256k1 scalar (32 bytes).
    pub fn from_bytes(secret: &[u8; 32]) -> WalletResult<Self> {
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

pub(crate) fn provider_owner_key_path(
    network: Network,
    index: u32,
) -> WalletResult<DerivationPath> {
    let base = AccountType::ProviderOwnerKeys.derivation_path(network);
    let child = ChildIndex::new(index)
        .map(ChildNumber::Normal)
        .map_err(|e| PlatformWalletError::KeyDerivation(format!("owner key index {index}: {e}")))?;
    Ok(base.child(child))
}

/// Signs identity state transitions with ONE wallet-derived secp256k1 key: the key at `path`, whose
/// compressed pubkey must hash160 to `expected_key_hash160` (the masternode identity key's data).
/// Any other key is refused, so a mismatched identity/wallet pairing can never produce a signature.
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
                    if rendered.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX) {
                        ProtocolError::Generic(rendered)
                    } else {
                        ProtocolError::Generic(format!(
                            "signer rejected the digest at {}: {rendered}",
                            self.path
                        ))
                    }
                })?;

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
mod tests;
