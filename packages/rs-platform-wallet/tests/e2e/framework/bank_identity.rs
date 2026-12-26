//! Bank identity — transient mid-run sink, persisted across runs for
//! legacy compatibility.
//!
//! Identity-side test sweeps now drain directly to the bank's Platform
//! address (the single Platform-side funding pool — see
//! [`super::bank_rebalance`] for the design contract), so this identity
//! no longer accumulates credits during a run. It remains registered
//! and persisted at `<workdir>/bank_identity.json` because:
//!
//! - The core-refill chain ([`super::bank_rebalance::refill_core_from_platform_if_below_threshold`])
//!   uses it as a transient buffer when chaining
//!   `top_up_from_addresses` → `withdraw_credits_with_external_signer`.
//! - Any residual balance from older runs is drained back to the bank
//!   Platform address at suite start by
//!   [`super::bank_rebalance::drain_bank_identity_to_addresses`].
//!
//! Bootstrap policy:
//! - If `PLATFORM_WALLET_E2E_BANK_IDENTITY_ID` is set, parse it and
//!   trust the operator — no on-chain check at init time.
//! - Otherwise read `<workdir>/bank_identity.json`. If present,
//!   reuse the persisted id.
//! - Otherwise register a fresh identity from the bank's primary
//!   receive address, persist its id to the workdir slot, and
//!   reuse it on subsequent runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::platform::identity_keys::{
    look_up_identity_index, master_key_hashes, IdentityIndexLookup,
};
use dash_sdk::Sdk;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;
use key_wallet::wallet::managed_wallet_info::transaction_builder::MAX_STANDARD_ASSET_LOCK_INPUTS;
use key_wallet::Network;
use platform_wallet::{AssetLockFundingType, AssetLockStatus};
use serde::{Deserialize, Serialize};

use super::bank::BankWallet;
use super::bank_rebalance::{
    self, bootstrap_lock_duff, AssetLockFunding, Consolidation, BOOTSTRAP_ASSET_LOCK_FEE_RESERVE,
    PLATFORM_BOOTSTRAP_FEE_RESERVE,
};
use super::signer::{fresh_identity_keys, SeedBackedIdentitySigner};
use super::wait::{wait_for_identity_balance, wait_for_identity_visible_to_platform};
use super::{FrameworkError, FrameworkResult};

/// DIP-9 identity index reserved for the bank identity. Tests use
/// 0..N for their own identities; pinning the bank to a high index
/// keeps the two namespaces from colliding when a sweep run also
/// registers a fresh test identity at index 0.
pub const BANK_IDENTITY_INDEX: u32 = 0xBA77;

/// Credits the bootstrap commits to the bank identity. The bank's primary
/// Platform address must hold this plus the registration's estimated fee
/// ([`super::signer::FreshIdentityKeys::address_registration_fee`]), which the chain takes
/// from the address residual, before the bootstrap registers; short of
/// that it self-funds.
pub const BANK_IDENTITY_BOOTSTRAP_FUNDING: Credits = 200_000_000;

/// Post-registration on-chain visibility timeout for the bootstrap
/// path. Generous because bootstrap only happens once per bank.
const BOOTSTRAP_VISIBILITY_TIMEOUT: Duration = Duration::from_secs(60);

/// Persisted bank-identity record at `<workdir>/bank_identity.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedBankIdentity {
    /// Hex-encoded 32-byte identity id.
    identity_id_hex: String,
    /// Hex-encoded `wallet_id` (32 bytes) the identity was derived
    /// from. Cross-check on load — a different bank mnemonic on the
    /// same workdir is an operator error and surfaces as a clear
    /// mismatch instead of a silent wrong-bank sweep.
    wallet_id_hex: String,
    /// DIP-9 identity index used at registration. Pinned to
    /// [`BANK_IDENTITY_INDEX`] today; serialised so future bumps
    /// land cleanly without breaking older slots.
    identity_index: u32,
}

/// Bank identity handle — id plus a pre-built signer for its
/// auth keys.
#[derive(Clone)]
pub struct BankIdentity {
    /// On-chain identity id.
    pub id: Identifier,
    /// `Signer<IdentityPublicKey>` over the bank's seed at
    /// [`BANK_IDENTITY_INDEX`]. Wrapped in `Arc` so multiple sweep
    /// drivers can hold it without re-deriving the key cache.
    pub signer: Arc<SeedBackedIdentitySigner>,
    /// DIP-9 identity index recorded at registration / load.
    pub identity_index: u32,
}

impl std::fmt::Debug for BankIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BankIdentity")
            .field("id", &self.id)
            .field("identity_index", &self.identity_index)
            .finish_non_exhaustive()
    }
}

/// Resolve the bank identity, registering it on first run if needed.
///
/// Resolution order:
/// 1. `bank_identity_env` — operator-supplied hex id (already parsed
///    out of the env var by [`super::config::Config`]).
/// 2. `<workdir>/bank_identity.json` — first-run record produced by
///    a prior process on this slot.
/// 3. Auto-register from the bank's primary receive address, persist
///    the resulting id, return it.
///
/// Also returns the most Core duffs a bootstrap self-fund took from the
/// bank, `0` without one: the confirmed Core balance, fed asynchronously
/// by SPV, settles at most that far below its pre-bootstrap value.
pub async fn resolve_bank_identity(
    bank: &BankWallet,
    workdir: &Path,
    bank_identity_env: Option<&str>,
    network: Network,
    disable_spv: bool,
) -> FrameworkResult<(BankIdentity, u64)> {
    // Build the signer up front — it's cheap and used by every
    // resolution branch below for downstream sweeps regardless of
    // how the id is sourced.
    let signer = Arc::new(SeedBackedIdentitySigner::new(
        bank.seed_bytes(),
        network,
        BANK_IDENTITY_INDEX,
    )?);

    if let Some(raw) = bank_identity_env {
        let id = parse_identifier_hex(raw).map_err(|err| {
            FrameworkError::Bank(format!(
                "PLATFORM_WALLET_E2E_BANK_IDENTITY_ID = {raw:?} is not a 32-byte hex id: {err}"
            ))
        })?;
        tracing::info!(
            target: "platform_wallet::e2e::bank_identity",
            identity_id = %hex::encode(id),
            "loaded bank identity from env"
        );
        return Ok((
            BankIdentity {
                id,
                signer,
                identity_index: BANK_IDENTITY_INDEX,
            },
            0,
        ));
    }

    let path = workdir.join("bank_identity.json");
    let bank_wallet_id_hex = hex::encode(bank.platform_wallet().wallet_id());

    if let Some(persisted) = read_persisted(&path)? {
        if persisted.wallet_id_hex != bank_wallet_id_hex {
            return Err(FrameworkError::Bank(format!(
                "bank_identity.json wallet_id {} does not match active bank wallet id {}; \
                 either point PLATFORM_WALLET_E2E_BANK_IDENTITY_ID at the right id or \
                 remove the stale persistence file",
                persisted.wallet_id_hex, bank_wallet_id_hex
            )));
        }
        let id = parse_identifier_hex(&persisted.identity_id_hex).map_err(|err| {
            FrameworkError::Bank(format!(
                "bank_identity.json identity_id_hex {:?} is not a 32-byte hex id: {err}",
                persisted.identity_id_hex
            ))
        })?;
        tracing::info!(
            target: "platform_wallet::e2e::bank_identity",
            identity_id = %hex::encode(id),
            path = %path.display(),
            "loaded bank identity from workdir slot"
        );
        return Ok((
            BankIdentity {
                id,
                signer,
                identity_index: persisted.identity_index,
            },
            0,
        ));
    }

    // Bootstrap path — decide between two cases:
    //   (a) the on-chain identity already exists (workdir was wiped
    //       between runs but Drive still holds the prior registration)
    //       — look the bank's identity index up by its MASTER key hashes
    //       and reuse the id;
    //   (b) genuinely fresh — register from the bank's primary receive
    //       address.
    // Without (a) the second run after a wipe panics inside Drive with
    // `a unique key with that hash already exists` and cascades into
    // `tx already exists in cache` failures across the whole suite
    // (QA-100).
    let (id, core_outlay) = if let Some(existing_id) =
        try_recover_on_chain(bank.platform_wallet().sdk(), bank.seed_bytes(), network).await?
    {
        tracing::info!(
            target: "platform_wallet::e2e::bank_identity",
            identity_id = %hex::encode(existing_id),
            path = %path.display(),
            "bank identity recovered from on-chain state (workdir was wiped, identity already registered)"
        );
        (existing_id, 0)
    } else {
        let (id, core_outlay) = bootstrap_register(bank, network, disable_spv).await?;
        tracing::info!(
            target: "platform_wallet::e2e::bank_identity",
            identity_id = %hex::encode(id),
            path = %path.display(),
            "registered bank identity and persisted to workdir slot"
        );
        (id, core_outlay)
    };

    write_persisted(
        &path,
        &PersistedBankIdentity {
            identity_id_hex: hex::encode(id),
            wallet_id_hex: bank_wallet_id_hex,
            identity_index: BANK_IDENTITY_INDEX,
        },
    )?;

    Ok((
        BankIdentity {
            id,
            signer,
            identity_index: BANK_IDENTITY_INDEX,
        },
        core_outlay,
    ))
}

/// Try to recover the bank identity by looking [`BANK_IDENTITY_INDEX`] up
/// on chain by the hashes its MASTER key may have: the post-quantum one a
/// new identity registers and the secp256k1 one every identity registered
/// before protocol version 16 carries (the SDK's `master_key_hashes`).
///
/// Returns what [`recovered_bank_identity`] makes of the answers.
async fn try_recover_on_chain(
    sdk: &Sdk,
    seed: &[u8; 64],
    network: Network,
) -> FrameworkResult<Option<Identifier>> {
    let hashes = master_key_hashes(seed, network, BANK_IDENTITY_INDEX).map_err(|err| {
        FrameworkError::Bank(format!(
            "deriving the bank identity's MASTER key hashes for recovery: {err}"
        ))
    })?;
    recovered_bank_identity(&look_up_identity_index(sdk, &hashes).await)
}

/// The bank identity `lookup` recovers once every hash was answered: the
/// first one found, in the SDK's order of the hashes, which puts the type a
/// new identity registers first (the workdir-wipe-after-prior-run case), or
/// `None` when none found one. An unanswered hash is a
/// [`FrameworkError::Bank`] even beside a match, since it may hold the
/// identity the SDK prefers; nor can it fall through to a fresh
/// registration, whose collision-on-register would panic the whole suite
/// (QA-100).
fn recovered_bank_identity(lookup: &IdentityIndexLookup) -> FrameworkResult<Option<Identifier>> {
    if let Some((key_type, err)) = lookup.unanswered.first() {
        return Err(FrameworkError::Bank(format!(
            "looking up the bank identity by its {key_type} MASTER key hash for recovery: {err}"
        )));
    }
    Ok(lookup.found.first().map(|found| found.identity.id()))
}

/// Register a fresh bank identity from the bank's primary receive
/// address. Caller is responsible for persistence and for having
/// already verified that the on-chain identity does not yet exist
/// for `master_key`'s public-key hash (see [`try_recover_on_chain`]).
///
/// When the primary Platform address is short of
/// [`BANK_IDENTITY_BOOTSTRAP_FUNDING`] plus the registration's estimated fee
/// and SPV is enabled, this self-funds the shortfall (plus
/// [`PLATFORM_BOOTSTRAP_FEE_RESERVE`]) via a one-time
/// Core→Platform asset-lock ([`bank_rebalance::asset_lock_core_to_platform`])
/// before registering. It hard-errors with an operator-actionable message
/// only when self-funding genuinely cannot proceed: `disable_spv` is set,
/// or the bank's final Core coins can't fund the lock at the wallet's fee.
/// It registers the keys the base wallet gives a new identity at the
/// network's protocol version ([`fresh_identity_keys`]).
/// Returns the id and the self-fund's Core outlay bound (`0` without one).
async fn bootstrap_register(
    bank: &BankWallet,
    network: Network,
    disable_spv: bool,
) -> FrameworkResult<(Identifier, u64)> {
    let bank_wallet = bank.platform_wallet();
    let seed = bank.seed_bytes();
    let funding_address = *bank.primary_receive_address();

    // The bank's primary Platform address must cover the bootstrap
    // funding before registering. If it's short, self-fund the shortfall
    // from the bank's Core balance via a one-time asset-lock (SPV-gated) —
    // only hard-error when self-funding can't proceed. On the Ok path
    // `fund_from_asset_lock` writes the proof-attested balance
    // synchronously before returning, so no post-fund re-check is needed.
    let fresh = fresh_identity_keys(bank_wallet.sdk(), seed, BANK_IDENTITY_INDEX).await?;
    let required =
        BANK_IDENTITY_BOOTSTRAP_FUNDING.saturating_add(fresh.address_registration_fee()?);
    let primary_balance = primary_platform_balance(bank, &funding_address).await;
    let core_outlay = if needs_self_fund(primary_balance, required) {
        self_fund_bootstrap(
            bank,
            &funding_address,
            primary_balance,
            required,
            network,
            disable_spv,
        )
        .await?
    } else {
        0
    };

    let identity_signer = SeedBackedIdentitySigner::new(seed, network, BANK_IDENTITY_INDEX)?;
    let placeholder = Identity::V0(IdentityV0 {
        id: Identifier::default(),
        public_keys: fresh.keys,
        balance: 0,
        revision: 0,
    });

    let inputs: BTreeMap<PlatformAddress, Credits> =
        std::iter::once((funding_address, BANK_IDENTITY_BOOTSTRAP_FUNDING)).collect();

    let (registered, _address_infos, _) = bank_wallet
        .identity()
        .register_from_addresses(
            &placeholder,
            inputs,
            None,
            BANK_IDENTITY_INDEX,
            &identity_signer,
            bank.address_signer(),
            None,
        )
        .await
        .map_err(|err| FrameworkError::Bank(format!("bank-identity bootstrap: {err}")))?;

    // Wait for the new identity to settle on chain so subsequent
    // sweeps can transfer credits to it without racing visibility.
    wait_for_identity_balance(
        bank_wallet.sdk(),
        registered.id(),
        BANK_IDENTITY_BOOTSTRAP_FUNDING / 2,
        BOOTSTRAP_VISIBILITY_TIMEOUT,
    )
    .await?;

    // The asset-lock-funded path can have a lagging DAPI replica return
    // `Ok(None)` for the fresh identity even after the balance wait clears
    // on one node; the very next harness step (`provision_transfer_key_if_missing`)
    // fetches this identity and silently skips on a miss. Gate on a
    // 2-success streak so that fetch sees a converged replica (QA-911).
    wait_for_identity_visible_to_platform(
        bank_wallet.sdk(),
        registered.id(),
        BOOTSTRAP_VISIBILITY_TIMEOUT,
        2,
    )
    .await?;

    Ok((registered.id(), core_outlay))
}

/// Confirmed credit balance of the bank's `address` on Platform, read
/// from the wallet's address-balance map (`0` if absent).
async fn primary_platform_balance(bank: &BankWallet, address: &PlatformAddress) -> Credits {
    bank.platform_wallet()
        .platform()
        .addresses_with_balances()
        .await
        .into_iter()
        .collect::<BTreeMap<PlatformAddress, Credits>>()
        .get(address)
        .copied()
        .unwrap_or(0)
}

/// The bootstrap must self-fund when the primary Platform balance is
/// strictly below the `required` credits of the registration and its fee.
/// A balance exactly at `required` is sufficient — no self-fund.
fn needs_self_fund(primary_credits: Credits, required: Credits) -> bool {
    primary_credits < required
}

/// Gross credits a self-fund locks toward: the `required` registration
/// credits, the post-bootstrap leaf-funding reserve, and the asset-lock
/// funding fee deducted from the lock before it lands. The first two set
/// the NET the address must hold; the third keeps that net intact.
const fn self_fund_target(required: Credits) -> Credits {
    required
        .saturating_add(PLATFORM_BOOTSTRAP_FEE_RESERVE)
        .saturating_add(BOOTSTRAP_ASSET_LOCK_FEE_RESERVE)
}

/// A tracked asset-lock is unconsumed (still holds committed Core value)
/// when it tops up a Platform address and has not reached the terminal
/// `Consumed` status. Minting a fresh lock while one of these exists would
/// orphan the prior lock's duffs (QA-001 double-spend).
fn is_unconsumed_address_lock(
    funding_type: AssetLockFundingType,
    status: &AssetLockStatus,
) -> bool {
    funding_type == AssetLockFundingType::AssetLockAddressTopUp
        && !matches!(status, AssetLockStatus::Consumed)
}

/// Top the bank's primary Platform `address` up to at least the
/// registration's `required` credits (plus
/// [`PLATFORM_BOOTSTRAP_FEE_RESERVE`]) via a Core→Platform asset-lock,
/// sizing the lock from the current balance ([`self_fund_target`]).
///
/// Pre-checks that self-funding can actually proceed and returns an
/// operator-actionable [`FrameworkError::Bank`] otherwise:
/// - `disable_spv` is set (the asset-lock proof needs SPV);
/// - a prior run left an unconsumed Platform asset-lock (minting a second
///   would orphan its Core value — see TODO(QA-001)); or
/// - the bank's final Core coins can't fund the lock at the wallet's fee,
///   or only with more inputs than key-wallet admits in an asset lock
///   ([`bank_rebalance::asset_lock_funding`]) — names the Core top-up
///   address and the coin that would cover it, or asks to consolidate.
///
/// Returns the lock's Core outlay bound
/// ([`bank_rebalance::asset_lock_core_to_platform`]).
async fn self_fund_bootstrap(
    bank: &BankWallet,
    address: &PlatformAddress,
    current_credits: Credits,
    required: Credits,
    network: Network,
    disable_spv: bool,
) -> FrameworkResult<u64> {
    if disable_spv {
        return Err(FrameworkError::Bank(format!(
            "bank primary address {} balance {} below the {} credits the bootstrap needs to register and \
             PLATFORM_WALLET_E2E_DISABLE_SPV is set, so the Core→Platform asset-lock \
             self-fund (which needs SPV for the ChainLocked proof) can't run. Enable SPV \
             or fund the bank's Platform address directly, then re-run.",
            address.to_bech32m_string(network),
            current_credits,
            required,
        )));
    }

    // QA-001 guard: refuse to mint a fresh lock if a prior run already
    // broadcast one (process died before the credit write + persistence).
    // The tracked-lock snapshot does not carry the recipient address, so we
    // can't yet target a resume to THIS address from here — bail loudly
    // instead of silently double-spending Core into a second lock.
    // TODO(QA-001): resume the existing lock via
    // `AssetLockFunding::FromExistingAssetLock { out_point }` once the
    // snapshot exposes the recipient (or a per-address lookup lands), so a
    // crashed mid-bootstrap re-run advances the in-flight lock instead of
    // erroring.
    let pending: Vec<_> = bank
        .platform_wallet()
        .asset_locks()
        .list_tracked_locks()
        .await
        .into_iter()
        .filter(|l| is_unconsumed_address_lock(l.funding_type, &l.status))
        .collect();
    if !pending.is_empty() {
        for lock in &pending {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_identity",
                outpoint = %lock.out_point,
                status = ?lock.status,
                "unconsumed Platform asset-lock from a prior run — NOT minting a fresh lock (QA-001)"
            );
        }
        return Err(FrameworkError::Bank(format!(
            "bank has {} unconsumed Platform asset-lock(s) from a prior run; a fresh self-fund \
             would orphan their Core value (double-spend). Resume or consume the existing \
             lock(s) before re-running the bootstrap (TODO(QA-001): auto-resume here).",
            pending.len(),
        )));
    }

    let target_credits = self_fund_target(required);
    let lock_duff = bootstrap_lock_duff(current_credits, target_credits);
    let confirmed_core_duff = bank.core_balance_confirmed();
    match bank_rebalance::asset_lock_funding(bank.platform_wallet(), lock_duff).await? {
        AssetLockFunding::Ready => {}
        AssetLockFunding::Consolidate(consolidation) => {
            return Err(FrameworkError::Bank(consolidation_advice(
                lock_duff,
                &consolidation,
                &core_top_up_address(bank).await,
            )));
        }
        AssetLockFunding::TopUp(top_up) => {
            let top_up_addr = core_top_up_address(bank).await;
            return Err(FrameworkError::Bank(format!(
                "bank Core balance too low to self-fund the bank-identity bootstrap.\n  \
                 Platform address : {addr}\n  \
                 Platform balance : {current_credits} credits (need {need} to register)\n  \
                 Core confirmed   : {confirmed_core_duff} duffs\n  \
                 Core required    : an asset-lock of {lock_duff} duffs net of the wallet's fee\n  \
                 Core top-up      : at least {top_up} duffs in one coin\n  \
                 Core top-up addr : {top_up_addr}\n\
                 \n\
                 Send testnet Core duffs to the Core address above, then re-run — the framework \
                 will asset-lock them into Platform credits automatically.",
                addr = address.to_bech32m_string(network),
                need = required,
            )));
        }
    }

    tracing::info!(
        target: "platform_wallet::e2e::bank_identity",
        platform_address = %address.to_bech32m_string(network),
        current_credits,
        target_credits,
        lock_duff,
        confirmed_core_duff,
        "bank-identity bootstrap: Platform short of funding, self-funding via Core→Platform asset-lock"
    );

    bank_rebalance::asset_lock_core_to_platform(bank, lock_duff, disable_spv).await
}

/// The operator's way out when key-wallet would spend more of the bank's
/// coins on the bootstrap's asset lock of `lock_duff` than its input limit
/// admits, `top_up_addr` being the bank's Core address: consolidating them
/// when one transaction sending them all there leaves at least the coin the
/// lock needs, otherwise funding a coin of exactly that value beside them.
fn consolidation_advice(
    lock_duff: u64,
    consolidation: &Consolidation,
    top_up_addr: &str,
) -> String {
    let Consolidation {
        inputs,
        coins,
        total,
        fee,
        needed,
    } = *consolidation;
    let consolidated = total.saturating_sub(fee);
    let cause = format!(
        "bank Core coins cover the bank-identity bootstrap's asset-lock of {lock_duff} \
         duffs, but key-wallet would spend {inputs} of them on it, over its limit of \
         {MAX_STANDARD_ASSET_LOCK_INPUTS} inputs for an asset lock."
    );
    if consolidated >= needed {
        format!(
            "{cause}\nConsolidate: send all {coins} final coins ({total} duffs) in one \
             transaction to the bank's own Core address {top_up_addr}; its {fee}-duff fee \
             leaves a coin of {consolidated} duffs, at least the {needed} the lock needs with \
             its fee. Then re-run."
        )
    } else {
        format!(
            "{cause}\nConsolidating all {coins} final coins ({total} duffs) in one transaction \
             would leave {consolidated} duffs after its {fee}-duff fee, {short} short of the \
             {needed} the lock needs with its fee. Send one coin of exactly {needed} duffs to \
             the bank's Core address {top_up_addr} instead, then re-run: beside these coins, a \
             larger one leaves change, and key-wallet then prefers these coins if they need \
             none.",
            short = needed - consolidated
        )
    }
}

/// The bank's Core receive address for an operator message, or why it is
/// unknown.
async fn core_top_up_address(bank: &BankWallet) -> String {
    match bank.primary_core_receive_address().await {
        Ok(addr) => addr.to_string(),
        Err(err) => format!("<unresolved: {err}>"),
    }
}

fn parse_identifier_hex(raw: &str) -> Result<Identifier, String> {
    let trimmed = raw.trim();
    let bytes = hex::decode(trimmed).map_err(|err| err.to_string())?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|v: Vec<u8>| format!("expected 32 bytes, got {}", v.len()))?;
    Ok(Identifier::from(arr))
}

fn read_persisted(path: &Path) -> FrameworkResult<Option<PersistedBankIdentity>> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let parsed: PersistedBankIdentity = serde_json::from_slice(&bytes).map_err(|err| {
                FrameworkError::Bank(format!(
                    "parsing bank_identity.json at {}: {err}",
                    path.display()
                ))
            })?;
            Ok(Some(parsed))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(FrameworkError::Bank(format!(
            "reading bank_identity.json at {}: {err}",
            path.display()
        ))),
    }
}

fn write_persisted(path: &Path, record: &PersistedBankIdentity) -> FrameworkResult<()> {
    use std::io::Write;

    let bytes = serde_json::to_vec_pretty(record).map_err(|err| {
        FrameworkError::Bank(format!(
            "serialising bank_identity.json to {}: {err}",
            path.display()
        ))
    })?;
    let parent = path
        .parent()
        .ok_or_else(|| FrameworkError::Bank(format!("path {} has no parent", path.display())))?;
    std::fs::create_dir_all(parent)
        .map_err(|err| FrameworkError::Bank(format!("creating {}: {err}", parent.display())))?;

    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|err| {
        FrameworkError::Bank(format!("creating temp file in {}: {err}", parent.display()))
    })?;
    tmp.write_all(&bytes).map_err(|err| {
        FrameworkError::Bank(format!("writing temp file {}: {err}", tmp.path().display()))
    })?;
    tmp.as_file_mut().flush().map_err(|err| {
        FrameworkError::Bank(format!(
            "flushing temp file {}: {err}",
            tmp.path().display()
        ))
    })?;
    tmp.persist(path).map_err(|err| {
        FrameworkError::Bank(format!("persisting temp file -> {}: {err}", path.display()))
    })?;
    Ok(())
}

/// Path to the persisted bank-identity record under `workdir`.
/// Exposed so tests can introspect / reset the file.
pub fn persisted_path(workdir: &Path) -> PathBuf {
    workdir.join("bank_identity.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The consolidation advice recommends consolidating only when one
    /// transaction sending all the coins leaves at least the coin the lock
    /// needs, fee included; otherwise it says how far consolidation falls
    /// short and asks for a coin of exactly that value beside the others.
    #[test]
    fn should_advise_a_consolidation_only_when_it_leaves_the_coin_the_lock_needs() {
        let short = Consolidation {
            inputs: 101,
            coins: 102,
            total: 1_871_200,
            fee: 1_514_000,
            needed: 372_900,
        };
        let advice = consolidation_advice(350_000, &short, "yBank");
        for part in [
            "leave 357200 duffs after its 1514000-duff fee, 15700 short of the 372900",
            "Send one coin of exactly 372900 duffs to the bank's Core address yBank instead",
        ] {
            assert!(advice.contains(part), "{part:?} in {advice}");
        }
        for wrong in ["Consolidate:", "at least"] {
            assert!(!advice.contains(wrong), "{wrong:?} in {advice}");
        }

        let enough = Consolidation {
            total: 1_886_900,
            ..short
        };
        let advice = consolidation_advice(350_000, &enough, "yBank");
        for part in [
            "Consolidate: send all 102 final coins (1886900 duffs) in one transaction",
            "own Core address yBank; its 1514000-duff fee leaves a coin of 372900 duffs, at \
             least the 372900",
        ] {
            assert!(advice.contains(part), "{part:?} in {advice}");
        }
    }

    /// A lookup of the bank's identity index recovers its identity only once every hash was
    /// answered: the first found, in the SDK's order, or none on a complete miss.
    #[test]
    fn should_recover_the_bank_identity_only_from_a_complete_lookup() {
        use dash_sdk::platform::identity_keys::IdentityFoundByMasterKey;
        use dpp::identity::KeyType;

        let found = |key_type, id: u8| IdentityFoundByMasterKey {
            key_type,
            identity: Identity::V0(IdentityV0 {
                id: Identifier::from([id; 32]),
                public_keys: BTreeMap::new(),
                balance: 0,
                revision: 0,
            }),
            metadata: Default::default(),
        };
        let unanswered = || {
            vec![(
                KeyType::ML_DSA_65_ECDSA_P384,
                dash_sdk::Error::Generic("no answer".into()),
            )]
        };
        let lookup = |found, unanswered| IdentityIndexLookup { found, unanswered };

        let partial = lookup(vec![found(KeyType::ECDSA_SECP256K1, 2)], unanswered());
        assert!(matches!(
            recovered_bank_identity(&partial),
            Err(FrameworkError::Bank(_))
        ));
        assert!(matches!(
            recovered_bank_identity(&lookup(vec![], unanswered())),
            Err(FrameworkError::Bank(_))
        ));
        assert_eq!(
            recovered_bank_identity(&lookup(vec![], vec![])).expect("a complete miss"),
            None
        );
        let both = lookup(
            vec![
                found(KeyType::ML_DSA_65_ECDSA_P384, 1),
                found(KeyType::ECDSA_SECP256K1, 2),
            ],
            vec![],
        );
        assert_eq!(
            recovered_bank_identity(&both).expect("complete matches"),
            Some(Identifier::from([1; 32]))
        );
    }

    #[test]
    fn self_fund_triggers_only_strictly_below_floor() {
        let required = BANK_IDENTITY_BOOTSTRAP_FUNDING + 125_000_000;
        // The funding alone leaves the address nothing for the registration fee.
        assert!(needs_self_fund(BANK_IDENTITY_BOOTSTRAP_FUNDING, required));
        assert!(needs_self_fund(required - 1, required));
        // Exactly at the floor is sufficient — no self-fund (the `<` boundary).
        assert!(!needs_self_fund(required, required));
        assert!(!needs_self_fund(required + 1, required));
    }

    #[test]
    fn lock_sizing_from_empty_hits_the_exact_duff_count() {
        // 325M + 100M + 150M = 575M credits / 1000 credits-per-duff == 575_000 duffs.
        let target = self_fund_target(BANK_IDENTITY_BOOTSTRAP_FUNDING + 125_000_000);
        assert_eq!(bootstrap_lock_duff(0, target), 575_000);
    }

    #[test]
    fn only_unconsumed_address_locks_block_minting() {
        let address_top_up = AssetLockFundingType::AssetLockAddressTopUp;
        // Any non-consumed address top-up still holds Core value → blocks a fresh mint.
        assert!(is_unconsumed_address_lock(
            address_top_up,
            &AssetLockStatus::Built
        ));
        assert!(is_unconsumed_address_lock(
            address_top_up,
            &AssetLockStatus::Broadcast
        ));
        // Consumed → no longer holds value, doesn't block.
        assert!(!is_unconsumed_address_lock(
            address_top_up,
            &AssetLockStatus::Consumed
        ));
        // A different funding type (e.g. identity registration) isn't ours.
        assert!(!is_unconsumed_address_lock(
            AssetLockFundingType::IdentityRegistration,
            &AssetLockStatus::Broadcast
        ));
    }

    /// From zero Platform credits the bootstrap locks its whole gross target. A bank holding
    /// exactly the coin the preflight reports builds that lock and one duff less does not; the
    /// lock's Core outlay stays within the bound the harness waits on, with or without change.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_self_fund_from_zero_credits_with_exactly_the_reported_core_coin() {
        use super::super::offline_core::{funded_bip44_wallet, OFFLINE_SEED};
        use super::super::signer::SeedBackedCoreSigner;

        let lock = bootstrap_lock_duff(0, self_fund_target(BANK_IDENTITY_BOOTSTRAP_FUNDING));
        /// The preflight's top-up, and the built lock's Core outlay with its bound.
        async fn self_fund(coins: &[u64], lock: u64) -> (Option<u64>, Option<(u64, u64)>) {
            let (manager, wallet) = funded_bip44_wallet(coins).await;
            let top_up = match bank_rebalance::asset_lock_funding(&wallet, lock)
                .await
                .expect("a funding verdict")
            {
                AssetLockFunding::Ready => None,
                AssetLockFunding::TopUp(top_up) => Some(top_up),
                consolidate => panic!("{consolidate:?}"),
            };
            let signer = SeedBackedCoreSigner::new(OFFLINE_SEED, Network::Testnet);
            let built = wallet
                .asset_locks()
                .build_asset_lock_transaction(
                    lock,
                    0,
                    AssetLockFundingType::AssetLockAddressTopUp,
                    0,
                    &signer,
                )
                .await;
            let outlay = built.ok().map(|(tx, _)| {
                let change: u64 = tx
                    .output
                    .iter()
                    .filter(|output| !output.script_pubkey.is_op_return())
                    .map(|output| output.value)
                    .sum();
                let spent = coins.iter().sum::<u64>() - change;
                (spent, bank_rebalance::asset_lock_outlay_bound(&tx, lock))
            });
            let shutdown = manager.shutdown().await;
            assert!(shutdown.all_clean(), "manager teardown: {shutdown:?}");
            (top_up, outlay)
        }

        let (Some(coin), None) = self_fund(&[], lock).await else {
            panic!("an empty bank cannot self-fund");
        };
        let (None, Some((spent, bound))) = self_fund(&[coin], lock).await else {
            panic!("the reported coin funds the lock");
        };
        assert!(spent <= bound, "outlay {spent} above its bound {bound}");
        let (Some(_), None) = self_fund(&[coin - 1], lock).await else {
            panic!("one duff less than the reported coin does not fund the lock");
        };
        let (None, Some((spent, bound))) = self_fund(&[100 * lock], lock).await else {
            panic!("a large coin funds the lock with change");
        };
        assert!(spent <= bound, "outlay {spent} above its bound {bound}");
    }
}
