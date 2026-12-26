//! The operator maintains exactly one address balance: the bank's
//! Platform address (`tdash1kzz…` via
//! [`BankWallet::primary_receive_address`]). The harness auto-rebalances
//! Platform-to-Core internally as needed. Everything else is
//! implementation detail.
//!
//! Three helpers preserve this invariant at suite start:
//!
//! 1. [`provision_transfer_key_if_missing`] — ensures the bank identity
//!    advertises a `Purpose::TRANSFER` / `SecurityLevel::CRITICAL` key
//!    so [`drain_bank_identity_to_addresses`] can use the
//!    `IdentityCreditTransferToAddresses` primitive. Production bank
//!    identities registered before the bank-flow refactor only carry
//!    AUTHENTICATION keys (DPP rejected such drains with `missing key:
//!    no transfer public key`). Idempotent; the helper short-circuits
//!    once the key is present.
//!
//! 2. [`drain_bank_identity_to_addresses`] — any credits accumulated on
//!    the bank identity (legacy + transient mid-run sinks) are moved
//!    back to the Platform address via the fast Platform-only
//!    `transfer_credits_to_addresses_with_external_signer` primitive.
//!
//! 3. [`refill_core_from_platform_if_below_threshold`] — if the bank's
//!    L1 Core balance is below the configured threshold, refill it from
//!    the Platform address via a (slow) Platform→Core withdrawal,
//!    chained `top_up_identity_from_addresses` → `withdraw_credits_with_external_signer`.
//!    Gated by the threshold so the slow path runs only when needed.
//!
//! After this refactor lands, the operator can ignore the Core address
//! and the bank identity. Only the Platform address needs external
//! top-ups.

use std::collections::BTreeMap;
use std::time::Duration;

use dash_sdk::platform::Fetch;
use dash_sdk::query_types::IdentityBalance;
use dashcore::consensus::encode::VarInt;
use dashcore::hashes::Hash;
use dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::transaction::TransactionPayload;
use dashcore::{Address, OutPoint, PubkeyHash, ScriptBuf, Transaction, TxOut};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, Purpose, SecurityLevel};
use dpp::version::PlatformVersion;
use key_wallet::wallet::managed_wallet_info::fee::estimate_tx_size;
use key_wallet::wallet::managed_wallet_info::transaction_builder::{
    BuilderError, MAX_STANDARD_ASSET_LOCK_INPUTS, MAX_STANDARD_ASSET_LOCK_SIZE,
};
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::{ChildIndex, Utxo};
use platform_wallet::{PlatformWallet, ASSET_LOCK_FUNDING_SOURCES};

use super::bank::{core_fee, BankWallet};
use super::bank_identity::BankIdentity;
use super::config::Config;
use super::signer::{added_identity_key, SeedBackedCoreSigner};
use super::wait::wait_for_identity_balance;
use super::wallet_factory::{default_fee_strategy, DEFAULT_ACCOUNT_INDEX_PUB};
use super::{FrameworkError, FrameworkResult};

/// Headroom kept on the bank identity after a Platform-side drain so a
/// follow-up `transfer_credits_to_addresses` (or core-refill chain) has
/// budget for its on-chain fee. Mirrors `IDENTITY_SWEEP_FEE_RESERVE` in
/// [`super::cleanup`] — empirically ~12-15M on testnet, 30M is generous.
const BANK_IDENTITY_DRAIN_FEE_RESERVE: Credits = 30_000_000;

/// 1 Core duff = 1000 Platform credits. Used by the core-refill chain to
/// translate duff thresholds / targets into credit-denominated transition
/// amounts, and by [`super::bank_plan`] for cross-type surplus math.
pub const CREDITS_PER_DUFF: u64 = 1_000;

/// Credit headroom kept on Platform beyond the bare deficit when an
/// asset-lock bootstrap funds it, so the immediately-following transition
/// fees don't re-underflow Platform. Shared by the planner's E5 sizing
/// ([`super::bank_plan`]) and the bank-identity bootstrap self-fund.
pub const PLATFORM_BOOTSTRAP_FEE_RESERVE: Credits = 100_000_000;

/// Credits the asset-lock address-funding transition itself burns, deducted
/// (`ReduceOutput(0)`) from the locked amount BEFORE it lands on the
/// recipient. Live paloma runs show this fee is ~93M credits, so the gross
/// lock must exceed the target by at least this much or the NET underflows
/// it. Shared by both sizing paths (planner E5 + bootstrap self-fund);
/// over-locking only leaves the bank more usable Platform balance.
pub const BOOTSTRAP_ASSET_LOCK_FEE_RESERVE: Credits = 150_000_000;

/// Core duffs to asset-lock so a Platform balance of `current_credits`
/// reaches `target_credits`. Ceil-divides the credit shortfall by
/// [`CREDITS_PER_DUFF`] so rounding never undershoots the target; returns
/// `0` when the balance already covers it. The single sizing rule both
/// the planner's E5 move and the bank-identity bootstrap use.
pub const fn bootstrap_lock_duff(current_credits: Credits, target_credits: Credits) -> u64 {
    target_credits
        .saturating_sub(current_credits)
        .div_ceil(CREDITS_PER_DUFF)
}

/// Net Platform credits that land on the recipient after a gross asset-lock
/// of `lock_duff` duffs, once the funding transition's own
/// [`BOOTSTRAP_ASSET_LOCK_FEE_RESERVE`] fee is deducted. The single
/// net-credit model both the planner's E5 sizing and the bootstrap
/// self-fund use to reason about post-lock balances. Saturates to `0` when
/// the lock is too small to cover its own fee.
pub fn bootstrap_lock_net_credits(lock_duff: u64) -> Credits {
    lock_duff
        .saturating_mul(CREDITS_PER_DUFF)
        .saturating_sub(BOOTSTRAP_ASSET_LOCK_FEE_RESERVE)
}

/// Measured Core spend of one full e2e pass: ~13 tDASH ≈ 1.3e9 duffs
/// (1 DASH = 1e8 duffs). All refill sizing below is derived from this.
const CORE_BURN_PER_FULL_PASS_DUFF: u64 = 1_300_000_000;

/// Default trip line for the core-refill fallback. Below this many duffs
/// of confirmed Core balance the harness rebalances Platform→Core so
/// CR-* / ID-007 cases have working capital. Sized at one full pass plus
/// ~0.5-pass margin (~2e9 duffs ≈ 20 tDASH) so the bank is topped up
/// before it can run dry mid-pass. Overrideable via
/// [`super::config::vars::CORE_REFILL_THRESHOLD_DUFF`].
pub const DEFAULT_CORE_REFILL_THRESHOLD_DUFF: u64 = 2_000_000_000;

/// Default target balance (duffs) the core-refill chain aims to reach
/// when triggered. Sized at ~3.8 full passes (~5e9 duffs ≈ 50 tDASH) so
/// a single (slow) Platform→Core withdrawal buys several passes of
/// runway. Overrideable via
/// [`super::config::vars::CORE_REFILL_TARGET_DUFF`].
pub const DEFAULT_CORE_REFILL_TARGET_DUFF: u64 = 5_000_000_000;

/// Hard floor for the setup preflight: the minimum confirmed Core
/// balance needed to fund even a single full pass. If the bank is below
/// this *after* the setup refill attempt, the run is doomed and the
/// harness fails fast instead of burning a network slot on a guaranteed
/// mid-pass starvation.
pub const CORE_REFILL_OPERATIONAL_MIN_DUFF: u64 = CORE_BURN_PER_FULL_PASS_DUFF;

/// Identity-side credits a core refill reserves on top of the withdrawal:
/// the protocol's minimum credit-withdrawal fee, which the withdrawal's
/// estimated-fee check requires in addition to the amount.
fn core_refill_identity_fee_reserve(platform_version: &PlatformVersion) -> Credits {
    platform_version
        .fee_version
        .state_transition_min_fees
        .credit_withdrawal
}

/// Credits left on the bank's primary Platform address when sizing a
/// core-refill top-up from it: the address-funded top-up's own fee.
const CORE_REFILL_ADDRESS_FEE_RESERVE: Credits = 50_000_000;

/// Smallest core-refill withdrawal worth issuing. Below this the Core
/// withdrawal pool's cost and latency outweigh the duffs it returns.
const CORE_REFILL_MIN_WITHDRAW_DUFF: u64 = 1_000_000;

/// Sizing of one core refill: the bank identity is topped up with
/// `topup_credits` from the bank's primary Platform address, then
/// withdraws `withdraw_duff` to the bank's Core address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CoreRefillSize {
    withdraw_duff: u64,
    topup_credits: Credits,
    /// `false` when the address balance capped the refill below the
    /// shortfall to `target_duff`.
    covers_shortfall: bool,
}

/// Size a core refill to the Core shortfall (`target_duff - core_balance`),
/// capped by what the primary Platform address can fund after its own fee
/// and `identity_fee_reserve` (the withdrawal's minimum fee), leaving
/// `platform_keep` (the bank's Platform floor) on the address. `None` when nothing is needed or
/// the affordable withdrawal is below [`CORE_REFILL_MIN_WITHDRAW_DUFF`].
fn core_refill_size(
    core_balance: u64,
    target_duff: u64,
    address_credits: Credits,
    platform_keep: Credits,
    identity_fee_reserve: Credits,
) -> Option<CoreRefillSize> {
    let shortfall_duff = target_duff.checked_sub(core_balance).filter(|d| *d > 0)?;
    let affordable_duff = address_credits
        .saturating_sub(platform_keep)
        .saturating_sub(CORE_REFILL_ADDRESS_FEE_RESERVE)
        .saturating_sub(identity_fee_reserve)
        / CREDITS_PER_DUFF;
    let withdraw_duff = shortfall_duff.min(affordable_duff);
    if withdraw_duff < CORE_REFILL_MIN_WITHDRAW_DUFF {
        return None;
    }
    Some(CoreRefillSize {
        withdraw_duff,
        topup_credits: withdraw_duff * CREDITS_PER_DUFF + identity_fee_reserve,
        covers_shortfall: withdraw_duff == shortfall_duff,
    })
}

/// Deadline for the post-top-up identity-balance visibility wait inside
/// [`refill_core_from_platform_if_below_threshold`]. Sized like the
/// bank-identity bootstrap path — generous, because the helper runs once
/// per suite.
const CORE_REFILL_TOPUP_TIMEOUT: Duration = Duration::from_secs(60);

/// Ensure the bank identity advertises a `Purpose::TRANSFER` /
/// `SecurityLevel::CRITICAL` key so
/// [`drain_bank_identity_to_addresses`] (which broadcasts an
/// `IdentityCreditTransferToAddresses` transition) can satisfy DPP's
/// `purpose_requirement = [TRANSFER]` gate.
///
/// Production bank identities bootstrapped before the bank-flow
/// refactor were registered with only two AUTHENTICATION keys (a
/// MASTER for IdentityUpdate-signing and a HIGH for general auth);
/// the drain then failed with `Protocol error: missing key: no
/// transfer public key`, stranding ~9.58T credits on the bank
/// identity forever.
///
/// Flow:
///   - Fetch the identity from chain.
///   - If any TRANSFER-purpose key already exists, short-circuit (the
///     helper is idempotent on subsequent runs).
///   - Otherwise derive a fresh TRANSFER key at
///     `(identity_index, key_id = max_existing_key_id + 1)` of the type
///     the network admits at its protocol version
///     ([`added_identity_key`]); [`BankIdentity::signer`] signs either
///     type from the bank's seed.
///   - Broadcast an `IdentityUpdate` that adds the new key, signed by
///     the bank identity's MASTER auth key.
///
/// Returns the new key's `key_id` on a successful add, `Ok(None)`
/// when the helper short-circuited (existing TRANSFER key, fetch
/// failure, or broadcast failure). Best-effort: errors are logged at
/// WARN and surfaced to the caller as `Ok(None)` so harness init can
/// continue.
pub async fn provision_transfer_key_if_missing(
    bank: &BankWallet,
    bank_identity: &BankIdentity,
) -> FrameworkResult<Option<u32>> {
    let bank_wallet = bank.platform_wallet();
    let sdk = bank_wallet.sdk();

    // Snapshot the on-chain key set — the local IdentityManager
    // cache may be empty at this point in suite init (drain runs
    // before any `load_identity_by_index` call site).
    let identity = match Identity::fetch(sdk, bank_identity.id).await {
        Ok(Some(identity)) => identity,
        Ok(None) => {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                "transfer-key provision skipped: chain reports bank identity absent"
            );
            return Ok(None);
        }
        Err(err) => {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                error = %err,
                "transfer-key provision skipped: bank identity fetch failed"
            );
            return Ok(None);
        }
    };

    let already_present = identity
        .public_keys()
        .values()
        .any(|key| key.purpose() == Purpose::TRANSFER && key.disabled_at().is_none());
    if already_present {
        tracing::debug!(
            target: "platform_wallet::e2e::bank_rebalance",
            bank_identity_id = %bank_identity.id,
            "transfer-key provision no-op: bank identity already advertises a TRANSFER key"
        );
        return Ok(None);
    }

    let next_key_id: u32 = identity
        .public_keys()
        .keys()
        .copied()
        .max()
        .map(|max| max.saturating_add(1))
        .unwrap_or(0);

    let network_version = match sdk.network_protocol_version_now().await {
        Ok(version) => version,
        Err(err) => {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                error = %err,
                "transfer-key provision skipped: the network's protocol version is not proved"
            );
            return Ok(None);
        }
    };
    let new_key = match added_identity_key(
        bank.seed_bytes(),
        bank.network(),
        bank_identity.identity_index,
        next_key_id,
        Purpose::TRANSFER,
        SecurityLevel::CRITICAL,
        network_version,
    ) {
        Ok(key) => key,
        Err(err) => {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                next_key_id,
                error = %err,
                "transfer-key provision skipped: deriving the new key failed"
            );
            return Ok(None);
        }
    };

    // `update_identity_with_external_signer` looks the identity up in
    // the in-process IdentityManager (the same lookup the drain
    // primitive does later), so load it once here. Any failure means
    // the manager can't pick a MASTER key to sign the update —
    // surface as a skip rather than aborting harness init.
    if let Err(err) = bank_wallet
        .identity()
        .load_identity_by_index_from_seed(bank_identity.identity_index, bank.seed_bytes())
        .await
    {
        tracing::warn!(
            target: "platform_wallet::e2e::bank_rebalance",
            bank_identity_id = %bank_identity.id,
            identity_index = bank_identity.identity_index,
            error = %err,
            "transfer-key provision skipped: failed to load bank identity into manager"
        );
        return Ok(None);
    }

    match bank_wallet
        .identity()
        .update_identity_with_external_signer(
            &bank_identity.id,
            vec![new_key],
            vec![],
            bank_identity.signer.as_ref(),
            None,
        )
        .await
    {
        Ok(()) => {
            tracing::info!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                key_id = next_key_id,
                identity_index = bank_identity.identity_index,
                "provisioned TRANSFER key on bank identity \
                 (drain helper will now succeed on subsequent runs)"
            );
            Ok(Some(next_key_id))
        }
        Err(err) => {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                next_key_id,
                error = %err,
                "transfer-key provision broadcast failed; \
                 drain will continue to skip until the key lands"
            );
            Ok(None)
        }
    }
}

/// Credits a drain moves off a bank identity holding `pre`: everything
/// above `keep_credits + BANK_IDENTITY_DRAIN_FEE_RESERVE`, or `None`. The
/// transfer fee is paid from what stays, so the reserve sits on top of
/// the floor rather than inside it.
fn identity_drain_amount(pre: Credits, keep_credits: Credits) -> Option<Credits> {
    pre.checked_sub(keep_credits.saturating_add(BANK_IDENTITY_DRAIN_FEE_RESERVE))
        .filter(|amount| *amount > 0)
}

/// Drain the bank identity's Platform credits back to
/// [`BankWallet::primary_receive_address`] via the fast Platform-only
/// `transfer_credits_to_addresses_with_external_signer` primitive.
///
/// Leaves `keep_credits` (the bank plan passes the identity floor, which
/// its model of the drain assumes stays) plus
/// [`BANK_IDENTITY_DRAIN_FEE_RESERVE`], which pays the transfer fee and
/// headroom for a follow-up cost (e.g. the core-refill chain firing
/// immediately afterwards). No-op when the balance is at or below that.
///
/// Returns the amount drained (0 if no-op). Best-effort: failures are
/// logged at WARN and surfaced to the caller for context — the harness
/// init path treats them as non-fatal.
pub async fn drain_bank_identity_to_addresses(
    bank: &BankWallet,
    bank_identity: &BankIdentity,
    keep_credits: Credits,
) -> FrameworkResult<Credits> {
    let bank_wallet = bank.platform_wallet();
    let sdk = bank_wallet.sdk();

    // Ensure the bank identity is loaded into the bank wallet's
    // IdentityManager — `transfer_credits_to_addresses_with_external_signer`
    // looks it up there. On the persisted-id load path the manager
    // would otherwise be empty for the bank slot.
    if let Err(err) = bank_wallet
        .identity()
        .load_identity_by_index_from_seed(bank_identity.identity_index, bank.seed_bytes())
        .await
    {
        tracing::warn!(
            target: "platform_wallet::e2e::bank_rebalance",
            bank_identity_id = %bank_identity.id,
            identity_index = bank_identity.identity_index,
            error = %err,
            "drain skipped: failed to load bank identity into manager"
        );
        return Ok(0);
    }

    // Authoritative balance comes from chain, not from the local cache,
    // for the same reason as `cleanup::sweep_identities_with_seed` — a
    // stale cache flips this helper between "no-op" and "over-amount
    // transfer that the chain rejects".
    let pre: Credits = match IdentityBalance::fetch(sdk, bank_identity.id).await {
        Ok(Some(b)) => b,
        Ok(None) => {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                "drain skipped: chain reports bank identity absent"
            );
            return Ok(0);
        }
        Err(err) => {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                error = %err,
                "drain skipped: bank identity balance refresh failed"
            );
            return Ok(0);
        }
    };

    let Some(amount) = identity_drain_amount(pre, keep_credits) else {
        tracing::debug!(
            target: "platform_wallet::e2e::bank_rebalance",
            bank_identity_id = %bank_identity.id,
            pre,
            keep_credits,
            reserve = BANK_IDENTITY_DRAIN_FEE_RESERVE,
            "drain no-op: bank identity at or below what it keeps"
        );
        return Ok(0);
    };
    let outputs: BTreeMap<_, _> =
        std::iter::once((*bank.primary_receive_address(), amount)).collect();

    match bank_wallet
        .identity()
        .transfer_credits_to_addresses_with_external_signer(
            &bank_identity.id,
            outputs,
            bank_identity.signer.as_ref(),
            None,
        )
        .await
    {
        Ok((_address_infos, post, _)) => {
            tracing::info!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                pre,
                post,
                drained = amount,
                "drained bank identity credits back to bank Platform address"
            );
            Ok(amount)
        }
        Err(err) => {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                pre,
                attempted = amount,
                error = %err,
                "bank identity drain broadcast failed; continuing without drain. \
                 IdentityCreditTransferToAddresses requires a Purpose::TRANSFER / \
                 SecurityLevel::CRITICAL key on the bank identity. \
                 `provision_transfer_key_if_missing` runs at suite start to add one; \
                 if this WARN repeats, check that helper's log line for a broadcast \
                 failure and / or add a TRANSFER key manually via dash-evo-tool. \
                 See `framework::bank_rebalance` rustdoc for the operator invariant."
            );
            Ok(0)
        }
    }
}

/// Refill the bank's Core (Layer-1) confirmed balance from the Platform
/// address pool when it dips below `threshold_duff`, targeting
/// `target_duff` afterwards, never taking the bank's primary Platform
/// address below `platform_keep`. Best-effort; never fails harness init.
///
/// Chain: `top_up_identity_from_addresses` (bank address → bank identity)
/// followed by `withdraw_credits_with_external_signer` (bank identity →
/// bank Core address). The withdrawal is the canonical slow path — it
/// rides the Core withdrawal pool — so it's gated behind the
/// `threshold_duff` check to avoid the cost on every run.
///
/// Returns the duff amount the withdrawal was issued for (0 when the
/// helper short-circuited because the balance was above the threshold or
/// because any sub-step failed).
pub async fn refill_core_from_platform_if_below_threshold(
    bank: &BankWallet,
    bank_identity: &BankIdentity,
    threshold_duff: u64,
    target_duff: u64,
    platform_keep: Credits,
) -> FrameworkResult<u64> {
    if target_duff <= threshold_duff {
        tracing::warn!(
            target: "platform_wallet::e2e::bank_rebalance",
            threshold_duff,
            target_duff,
            "core-refill skipped: misconfigured (target must exceed threshold)"
        );
        return Ok(0);
    }

    let core_balance = bank.core_balance_confirmed();
    if core_balance >= threshold_duff {
        tracing::debug!(
            target: "platform_wallet::e2e::bank_rebalance",
            core_balance,
            threshold_duff,
            "core-refill no-op: Core balance above threshold"
        );
        return Ok(0);
    }

    let bank_wallet = bank.platform_wallet();

    // Ensure the bank identity is loaded into the manager — both the
    // top-up and the withdrawal look it up there.
    if let Err(err) = bank_wallet
        .identity()
        .load_identity_by_index_from_seed(bank_identity.identity_index, bank.seed_bytes())
        .await
    {
        tracing::warn!(
            target: "platform_wallet::e2e::bank_rebalance",
            bank_identity_id = %bank_identity.id,
            error = %err,
            "core-refill skipped: failed to load bank identity into manager"
        );
        return Ok(0);
    }

    // Size the refill to the shortfall, capped by the primary address's
    // proof-verified balance: the top-up spends that one address.
    let address_credits = bank
        .cross_check_balance(bank_wallet.sdk())
        .await
        .independent_credits;
    let identity_fee_reserve = core_refill_identity_fee_reserve(bank_wallet.sdk().version());
    let Some(size) = core_refill_size(
        core_balance,
        target_duff,
        address_credits,
        platform_keep,
        identity_fee_reserve,
    ) else {
        tracing::warn!(
            target: "platform_wallet::e2e::bank_rebalance",
            core_balance,
            target_duff,
            address_credits,
            min_withdraw_duff = CORE_REFILL_MIN_WITHDRAW_DUFF,
            "core-refill skipped: the bank's primary Platform address cannot fund a \
             worthwhile refill; top up its Core or Platform address"
        );
        return Ok(0);
    };
    if !size.covers_shortfall {
        tracing::warn!(
            target: "platform_wallet::e2e::bank_rebalance",
            core_balance,
            target_duff,
            address_credits,
            withdraw_duff = size.withdraw_duff,
            "core-refill partial: the primary Platform address balance caps the \
             refill below the shortfall to target"
        );
    }
    let withdraw_credits: Credits = size.withdraw_duff * CREDITS_PER_DUFF;
    let topup_credits: Credits = size.topup_credits;

    let inputs: BTreeMap<_, _> =
        std::iter::once((*bank.primary_receive_address(), topup_credits)).collect();
    let identity_balance_after_topup = match bank_wallet
        .top_up_identity_from_addresses(&bank_identity.id, inputs, bank.address_signer(), None)
        .await
    {
        Ok(new_balance) => new_balance,
        Err(err) => {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                topup_credits,
                error = %err,
                "core-refill skipped: top_up_identity_from_addresses failed"
            );
            return Ok(0);
        }
    };

    // Wait for the new identity balance to be visible on chain before
    // issuing the withdrawal — the SDK's `WithdrawFromIdentity` rebuilds
    // the transition from `Identity::fetch`, so a stale view rejects
    // with `InsufficientIdentityBalance`.
    if let Err(err) = wait_for_identity_balance(
        bank_wallet.sdk(),
        bank_identity.id,
        identity_balance_after_topup,
        CORE_REFILL_TOPUP_TIMEOUT,
    )
    .await
    {
        tracing::warn!(
            target: "platform_wallet::e2e::bank_rebalance",
            bank_identity_id = %bank_identity.id,
            expected = identity_balance_after_topup,
            error = %err,
            "core-refill skipped: post-top-up identity balance never \
             converged; abandoning withdrawal"
        );
        return Ok(0);
    }

    let core_addr = match bank.primary_core_receive_address().await {
        Ok(addr) => addr,
        Err(err) => {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_rebalance",
                error = %err,
                "core-refill skipped: bank Core receive-address resolution failed"
            );
            return Ok(0);
        }
    };

    match bank_wallet
        .identity()
        .withdraw_credits_with_external_signer(
            &bank_identity.id,
            withdraw_credits,
            &core_addr,
            bank_identity.signer.as_ref(),
            None,
        )
        .await
    {
        Ok(()) => {
            tracing::info!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                core_balance_before = core_balance,
                target_duff,
                withdrew_credits = withdraw_credits,
                bank_core_addr = %core_addr,
                "Platform→Core refill issued (will settle through the Core \
                 withdrawal pool; the bank's confirmed balance updates after \
                 SPV observes the unlock)"
            );
            Ok(size.withdraw_duff)
        }
        Err(err) => {
            tracing::warn!(
                target: "platform_wallet::e2e::bank_rebalance",
                bank_identity_id = %bank_identity.id,
                withdraw_credits,
                error = %err,
                "core-refill withdrawal failed; Core balance unchanged"
            );
            Ok(0)
        }
    }
}

/// Setup preflight: assert the bank can fund at least one full e2e
/// pass. Call AFTER [`refill_core_from_platform_if_below_threshold`] at
/// suite start — if the confirmed Core balance is still below
/// [`CORE_REFILL_OPERATIONAL_MIN_DUFF`] the refill chain couldn't (or
/// didn't) deliver, so abort instead of entering a run guaranteed to
/// starve mid-pass.
///
/// Returns [`FrameworkError::Bank`] naming the fixed index-0 Core
/// top-up address and the exact shortfall (needed vs available), in the
/// same operator-actionable shape as [`BankWallet::send_core_to`]'s
/// under-funded error.
pub async fn assert_core_funded_for_one_pass(bank: &BankWallet) -> FrameworkResult<()> {
    let confirmed = bank.core_balance_confirmed();
    if confirmed >= CORE_REFILL_OPERATIONAL_MIN_DUFF {
        return Ok(());
    }

    let top_up_addr = match bank.primary_core_receive_address().await {
        Ok(addr) => addr.to_string(),
        Err(err) => format!("<unresolved: {err}>"),
    };
    let short = CORE_REFILL_OPERATIONAL_MIN_DUFF - confirmed;
    Err(FrameworkError::Bank(format!(
        "Bank Core under-funded for e2e run (preflight).\n  \
         confirmed : {confirmed} duffs\n  \
         required  : {CORE_REFILL_OPERATIONAL_MIN_DUFF} duffs (one full pass burns ~{burn})\n  \
         short by  : {short} duffs\n  \
         top up at : {top_up_addr}\n\
         \n\
         The Platform→Core auto-refill could not raise the bank above the \
         one-pass floor (Platform side likely empty too). Send testnet Core \
         duffs to the fixed address above, then re-run.",
        burn = CORE_BURN_PER_FULL_PASS_DUFF,
    )))
}

/// E5 — bootstrap Platform credits from the bank's Core balance via a
/// one-time asset-lock. The crux of "fund only Core, the framework
/// handles the rest" (Core-only seed scenario).
///
/// Flow (test-only; the harness holds the seed, so it can materialise
/// the credit-output private key the production no-raw-key signer path
/// deliberately avoids):
///   1. Build + broadcast the L1 asset-lock tx and wait for its proof via
///      [`AssetLockManager::create_funded_asset_lock_proof`] using the
///      bank's seed-backed Core signer. Returns `(proof, path, _)`.
///   2. Materialise the credit-output [`PrivateKey`] from the seed at the
///      returned derivation path.
///   3. Convert the locked Dash to Platform credits on the bank's primary
///      receive address via [`PlatformAddressWallet::fund_from_asset_lock`].
///
/// Requires SPV: the proof needs a ChainLocked (or IS-locked) funding tx,
/// so this hard-errors when `disable_spv` is set — Core-only bootstrap
/// genuinely cannot run without SPV. All other failures surface as
/// [`FrameworkError::Bank`] so the unified floor check reports them.
///
/// Returns the most Core duffs the lock took from the bank
/// ([`asset_lock_outlay_bound`]); `0` when `amount_duff` is `0`.
pub async fn asset_lock_core_to_platform(
    bank: &BankWallet,
    amount_duff: u64,
    disable_spv: bool,
) -> FrameworkResult<u64> {
    use dpp::address_funds::PlatformAddress;
    use platform_wallet::AssetLockFunding;

    if disable_spv {
        return Err(FrameworkError::Bank(
            "Core-only bootstrap (asset-lock Core→Platform) requires SPV for the \
             ChainLocked funding proof, but PLATFORM_WALLET_E2E_DISABLE_SPV is set. \
             Either enable SPV or fund the bank's Platform address directly."
                .to_string(),
        ));
    }
    if amount_duff == 0 {
        return Ok(0);
    }

    let network = bank.network();
    let wallet = bank.platform_wallet();
    let core_signer = SeedBackedCoreSigner::new(*bank.seed_bytes(), network);

    // Fund the bank's primary Platform address from a wallet-balance
    // asset lock. The unified `fund_from_asset_lock` flow builds and
    // broadcasts the Core asset-lock tx, waits for its proof (IS → CL
    // fallback inside), and submits the platform-address top-up — the
    // bank harness no longer manages proof derivation by hand.
    let recipient: PlatformAddress = *bank.primary_receive_address();
    let mut addresses: BTreeMap<PlatformAddress, Option<Credits>> = BTreeMap::new();
    addresses.insert(recipient, None);

    // The asset-lock-funded transition has NO address inputs (the value
    // source is the lock itself), so `DeductFromInput(0)` is out of bounds.
    // Take the fee from the single recipient output instead.
    let built = parking_lot::Mutex::new(None);
    let record_built = |out_point: OutPoint| *built.lock() = Some(out_point);
    wallet
        .platform()
        .fund_from_asset_lock(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: amount_duff,
                account_index: DEFAULT_ACCOUNT_INDEX_PUB,
                max_fee_duffs: None,
            },
            DEFAULT_ACCOUNT_INDEX_PUB,
            addresses,
            default_fee_strategy(),
            bank.address_signer(),
            &core_signer,
            None,
            Some(&record_built),
        )
        .await
        .map_err(|e| {
            FrameworkError::Bank(format!(
                "asset-lock bootstrap: fund_from_asset_lock failed: {e}"
            ))
        })?;
    let lock_tx = match built.into_inner() {
        Some(out_point) => wallet
            .asset_locks()
            .list_tracked_locks()
            .await
            .into_iter()
            .find(|lock| lock.out_point == out_point)
            .map(|lock| lock.transaction),
        None => None,
    };
    // Without the lock's row, its fee is still capped by the builder's size limit.
    let outlay = lock_tx.map_or_else(
        || amount_duff.saturating_add(core_fee(MAX_STANDARD_ASSET_LOCK_SIZE)),
        |tx| asset_lock_outlay_bound(&tx, amount_duff),
    );

    super::funding_ledger::record_e5_lock(amount_duff);
    tracing::info!(
        target: "platform_wallet::e2e::bank_rebalance",
        amount_duff,
        recipient = %recipient.to_bech32m_string(network),
        "E5 bootstrap: asset-locked Core → Platform"
    );
    Ok(outlay)
}

/// Core fee of an asset lock with one credit output spending `inputs`
/// coins, with or without change, sized as key-wallet's builder sizes it:
/// a one-output send plus the payload.
pub(crate) fn asset_lock_fee(inputs: usize, change: bool) -> u64 {
    let payload = TransactionPayload::AssetLockPayloadType(AssetLockPayload {
        version: 1,
        credit_outputs: vec![TxOut {
            value: 0,
            script_pubkey: ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros()),
        }],
    })
    .max_signed_size();
    core_fee(estimate_tx_size(inputs, 1, change) + VarInt(payload as u64).len() + payload)
}

/// How `wallet`'s final coins fund an asset lock of `lock_duff` duffs.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AssetLockFunding {
    /// They fund it.
    Ready,
    /// They fund it once one more coin of at least this many duffs
    /// arrives ([`asset_lock_coin_top_up`]).
    TopUp(u64),
    /// They cover it, but key-wallet's builder selects more of them than
    /// [`MAX_STANDARD_ASSET_LOCK_INPUTS`]: they have to be consolidated
    /// into fewer coins first.
    Consolidate(Consolidation),
}

/// Final coins an asset lock's selection spends too many of, and what one
/// transaction sending them all to the wallet leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Consolidation {
    /// The coins key-wallet's builder selects for the lock.
    pub(crate) inputs: usize,
    /// How many final coins the lock may spend, and their value.
    pub(crate) coins: usize,
    pub(crate) total: u64,
    /// The wallet's fee of spending all those coins to one output.
    pub(crate) fee: u64,
    /// The smallest single coin that funds the lock: the lock and the fee
    /// of an asset lock spending that coin. Beside the fragmented coins,
    /// exactly this value: a larger coin leaves change, and key-wallet's
    /// selection prefers coins that need none, however many.
    pub(crate) needed: u64,
}

/// How `wallet`'s pooled final coins fund an asset lock of `lock_duff` at
/// the wallet's fee, as [`asset_lock_core_to_platform`] funds it: the
/// coin count the builder's input cap admits first, then the builder's own
/// selection from those coins, run without reserving or signing anything.
pub(crate) async fn asset_lock_funding(
    wallet: &PlatformWallet,
    lock_duff: u64,
) -> FrameworkResult<AssetLockFunding> {
    let (coins, height) = asset_lock_coins(wallet).await?;
    let input_cost = asset_lock_fee(1, false) - asset_lock_fee(0, false);
    let mut values: Vec<u64> = coins
        .iter()
        .map(|coin| coin.value())
        .filter(|value| *value > input_cost)
        .collect();
    values.sort_unstable_by(|a, b| b.cmp(a));
    if let Some(top_up) = asset_lock_coin_top_up(&values, lock_duff) {
        return Ok(AssetLockFunding::TopUp(top_up));
    }
    let change = Address::from_script(
        &ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros()),
        wallet.network(),
    )
    .map_err(|err| FrameworkError::Wallet(format!("asset-lock selection change: {err}")))?;
    let (coin_count, total) = (coins.len(), coins.iter().map(Utxo::value).sum());
    let selection = platform_wallet::core_transaction_builder()
        .set_current_height(height)
        .set_special_payload(TransactionPayload::AssetLockPayloadType(AssetLockPayload {
            version: 1,
            credit_outputs: vec![TxOut {
                value: lock_duff,
                script_pubkey: ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros()),
            }],
        }))
        .add_inputs(coins)
        .set_change_address(change)
        .build_unsigned_reserved();
    Ok(match selection {
        Err(BuilderError::TooManyInputs { count, .. }) => {
            AssetLockFunding::Consolidate(Consolidation {
                inputs: count,
                coins: coin_count,
                total,
                fee: core_fee(estimate_tx_size(coin_count, 1, false)),
                needed: lock_duff + asset_lock_fee(1, false),
            })
        }
        _ => AssetLockFunding::Ready,
    })
}

/// The final coins of `wallet`'s [`ASSET_LOCK_FUNDING_SOURCES`] accounts an
/// asset lock may spend, in the order the builder is offered them, and the
/// wallet's height.
async fn asset_lock_coins(wallet: &PlatformWallet) -> FrameworkResult<(Vec<Utxo>, u32)> {
    let index = ChildIndex::new(DEFAULT_ACCOUNT_INDEX_PUB)
        .map_err(|err| FrameworkError::Wallet(format!("asset-lock funding account: {err}")))?;
    let wm = wallet.wallet_manager().read().await;
    let info = wm.get_wallet_info(&wallet.wallet_id()).ok_or_else(|| {
        FrameworkError::Wallet("wallet missing from manager for asset-lock funding".into())
    })?;
    let height = info.core_wallet.last_processed_height();
    let accounts = &info.core_wallet.accounts;
    let funding = ASSET_LOCK_FUNDING_SOURCES
        .iter()
        .filter_map(|source| source.account_type(index))
        .filter_map(|account_type| accounts.funds_account(&account_type))
        .chain(
            ASSET_LOCK_FUNDING_SOURCES
                .contains(&AccountTypePreference::AllDashpayReceivingFunds)
                .then(|| accounts.dashpay_receival_accounts.values())
                .into_iter()
                .flatten(),
        );
    let coins = funding
        .flat_map(|account| account.spendable_utxos(height))
        .filter(|utxo| utxo.is_confirmed || utxo.is_instantlocked)
        .cloned()
        .collect();
    Ok((coins, height))
}

/// The smallest single coin that lets coins of `values` (largest first)
/// fund an asset lock of `lock_duff` without change, within key-wallet's
/// [`MAX_STANDARD_ASSET_LOCK_INPUTS`]: the lock and the fee of the largest
/// coins the cap admits, less what those coins bring, plus the fee of the
/// new coin, plus the net value of the smallest of them when the new coin
/// takes its place under a full cap. `None` when the coins already can.
fn asset_lock_coin_top_up(values: &[u64], lock_duff: u64) -> Option<u64> {
    let base_fee = asset_lock_fee(0, false);
    let input_cost = asset_lock_fee(1, false) - base_fee;
    let used = &values[..values.len().min(MAX_STANDARD_ASSET_LOCK_INPUTS)];
    let net: u64 = used.iter().map(|value| value - input_cost).sum();
    if net.saturating_sub(base_fee) >= lock_duff {
        return None;
    }
    let displaced = match used.last() {
        Some(smallest) if used.len() == MAX_STANDARD_ASSET_LOCK_INPUTS => smallest - input_cost,
        _ => 0,
    };
    Some(lock_duff + base_fee + input_cost + displaced - net)
}

/// The most Core duffs the asset lock `tx` of `lock_duff` takes from the
/// wallet: the lock, the fee of its inputs with change, and change too
/// small to keep, which coin selection leaves to the fee.
pub(crate) fn asset_lock_outlay_bound(tx: &Transaction, lock_duff: u64) -> u64 {
    let unkept_change = ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros())
        .dust_value()
        .to_sat();
    lock_duff
        .saturating_add(asset_lock_fee(tx.input.len(), true))
        .saturating_add(unkept_change)
}

/// E3 — top up the bank identity from the bank's Platform address pool by
/// `credits`. Thin wrapper over `top_up_identity_from_addresses` that loads the
/// identity into the manager first (the primitive looks it up there).
pub async fn top_up_identity_from_platform(
    bank: &BankWallet,
    bank_identity: &BankIdentity,
    credits: Credits,
) -> FrameworkResult<()> {
    if credits == 0 {
        return Ok(());
    }
    let bank_wallet = bank.platform_wallet();
    bank_wallet
        .identity()
        .load_identity_by_index_from_seed(bank_identity.identity_index, bank.seed_bytes())
        .await
        .map_err(|e| FrameworkError::Bank(format!("E3 top-up: load bank identity failed: {e}")))?;

    let inputs: BTreeMap<_, _> =
        std::iter::once((*bank.primary_receive_address(), credits)).collect();
    bank_wallet
        .top_up_identity_from_addresses(&bank_identity.id, inputs, bank.address_signer(), None)
        .await
        .map(|_new_balance| {
            super::funding_ledger::record_identity_requested(credits);
        })
        .map_err(|e| {
            FrameworkError::Bank(format!(
                "E3 top-up: top_up_identity_from_addresses failed: {e}"
            ))
        })
}

/// E4 — shield `credits` from the bank's Platform address into its
/// shielded pool. Prover-gated: if shielded support isn't configured on
/// the manager (no `configure_shielded` ran, so the coordinator is
/// `None`), this WARNs and skips rather than hanging on proof generation.
/// Best-effort like the other slow edges.
pub async fn shield_from_platform(bank: &BankWallet, credits: Credits, config: &Config) {
    if credits == 0 {
        return;
    }
    if config.min_shielded_credits == 0 {
        return;
    }
    if !shielded_is_ready(bank).await {
        tracing::warn!(
            target: "platform_wallet::e2e::bank_rebalance",
            credits,
            "E4 shield skipped: the bank does not bind a shielded pool at \
             setup (unimplemented — SH cases self-fund their own per-test \
             shielded pool). Set PLATFORM_WALLET_E2E_MIN_SHIELDED_CREDITS=0 \
             to silence this floor check."
        );
        return;
    }

    tracing::warn!(
        target: "platform_wallet::e2e::bank_rebalance",
        credits,
        "E4 shield requested but the harness does not yet bind the shielded \
         pool / warm the Orchard prover at setup; skipping. Tracked as a \
         follow-up — shielded setup-funding lands with the shielded case suite."
    );
}

/// Total bank shielded balance (sum across shielded accounts), or `0`
/// when shielded support isn't configured/bound yet. Best-effort.
pub async fn shielded_total_balance(bank: &BankWallet) -> Credits {
    if !shielded_is_ready(bank).await {
        return 0;
    }
    // When a coordinator is wired, sum the per-account balances. Until the
    // harness binds shielded at setup this returns 0 (not-ready above).
    0
}

/// Whether shielded support is configured + bound enough to read a
/// balance / build a shield. Currently always `false` because the harness
/// does not call `configure_shielded` at setup; the gate is here so E4 /
/// the balance read fail-soft (WARN + skip) instead of hanging once
/// shielded setup lands.
async fn shielded_is_ready(_bank: &BankWallet) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The preflight's verdict on an asset lock of `lock` from final BIP-44 coins of `coins`,
    /// and how building that lock from them ends.
    async fn lock_from(coins: &[u64], lock: u64) -> (AssetLockFunding, Result<(), String>) {
        use super::super::offline_core::{funded_bip44_wallet, OFFLINE_SEED};
        use key_wallet::Network;
        use platform_wallet::AssetLockFundingType;

        let (manager, wallet) = funded_bip44_wallet(coins).await;
        let funding = asset_lock_funding(&wallet, lock)
            .await
            .expect("a funding verdict");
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
        let shutdown = manager.shutdown().await;
        assert!(shutdown.all_clean(), "manager teardown: {shutdown:?}");
        (funding, built.map(drop).map_err(|err| err.to_string()))
    }

    /// key-wallet builds an asset lock from at most 100 inputs. With 100 or 101 equal final
    /// coins that only past the cap would cover the lock, the preflight reports a top-up, the
    /// reported coin builds the lock, and one duff less does not.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_size_the_asset_lock_top_up_within_the_input_cap() {
        const COIN: u64 = 24_800;
        const LOCK: u64 = 1_000_000;
        for count in [100, 101] {
            let coins = vec![COIN; count];
            let (AssetLockFunding::TopUp(top_up), Err(_)) = lock_from(&coins, LOCK).await else {
                panic!("{count} coins of {COIN} duffs cannot fund the lock within the cap");
            };
            let (AssetLockFunding::Ready, Ok(())) =
                lock_from(&[coins.clone(), vec![top_up]].concat(), LOCK).await
            else {
                panic!("the reported {top_up}-duff coin funds the lock beside {count} coins");
            };
            let (AssetLockFunding::TopUp(_), Err(_)) =
                lock_from(&[coins, vec![top_up - 1]].concat(), LOCK).await
            else {
                panic!("one duff less than the reported coin does not fund the lock");
            };
        }
    }

    /// Coins whose largest 100 cover the lock can still be ones key-wallet's selection spends
    /// 101 of, past its cap: the preflight then asks for consolidation, not readiness, as the
    /// build fails on the cap. It reports the single coin that funds the lock, which here one
    /// transaction consolidating all the coins falls short of. Funding a coin of exactly that
    /// value beside them lets the next preflight and build through; one duff more lets the
    /// selection prefer the fragmented coins again, which fund the lock without change.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_ask_for_consolidation_when_the_selection_exceeds_the_input_cap() {
        const LOCK: u64 = 350_000;
        let coins = [vec![18_300; 99], vec![16_550, 16_549]].concat();
        let (AssetLockFunding::TopUp(top_up), Err(_)) = lock_from(&coins, LOCK).await else {
            panic!("101 coins whose largest 100 fall short need a top-up");
        };
        let coins = [coins, vec![top_up + 1]].concat();
        let (funding, built) = lock_from(&coins, LOCK).await;
        let AssetLockFunding::Consolidate(consolidation) = funding else {
            panic!("the selection exceeds the cap: {funding:?}");
        };
        assert_eq!(
            consolidation,
            Consolidation {
                inputs: 101,
                coins: 102,
                total: coins.iter().sum(),
                fee: core_fee(estimate_tx_size(102, 1, false)),
                needed: LOCK + asset_lock_fee(1, false),
            }
        );
        let err = built.expect_err("the build exceeds the cap");
        assert!(
            err.contains("Asset lock requires 101 inputs, exceeding the limit of 100"),
            "{err}"
        );

        let needed = consolidation.needed;
        assert!(consolidation.total - consolidation.fee < needed);
        let (AssetLockFunding::Ready, Ok(())) = lock_from(&[needed], LOCK).await else {
            panic!("a coin of {needed} duffs funds the lock");
        };
        let (AssetLockFunding::TopUp(_), Err(_)) = lock_from(&[needed - 1], LOCK).await else {
            panic!("a coin one duff short of {needed} does not fund the lock");
        };
        let (AssetLockFunding::Ready, Ok(())) =
            lock_from(&[coins.clone(), vec![needed]].concat(), LOCK).await
        else {
            panic!("a coin of {needed} duffs beside the fragmented coins funds the lock");
        };
        let (AssetLockFunding::Consolidate(_), Err(_)) =
            lock_from(&[coins, vec![needed + 1]].concat(), LOCK).await
        else {
            panic!(
                "beside a coin of one duff more, 101 fragmented coins fund the lock without change"
            );
        };
    }

    /// Pin the CREDITS_PER_DUFF constant — getting this wrong silently
    /// converts 1 DASH into either 1000 DASH or 0.001 DASH downstream.
    #[test]
    fn credits_per_duff_is_one_thousand() {
        assert_eq!(CREDITS_PER_DUFF, 1_000);
    }

    /// Pin the shared bootstrap fee reserve — both the planner's E5 sizing
    /// and the bank-identity bootstrap depend on this value.
    #[test]
    fn platform_bootstrap_fee_reserve_is_pinned() {
        assert_eq!(PLATFORM_BOOTSTRAP_FEE_RESERVE, 100_000_000);
    }

    /// Pin the asset-lock funding-fee reserve — it must stay above the
    /// live-observed ~93M funding fee or both sizing paths under-net.
    #[test]
    fn bootstrap_asset_lock_fee_reserve_is_pinned() {
        assert_eq!(BOOTSTRAP_ASSET_LOCK_FEE_RESERVE, 150_000_000);
    }

    #[test]
    fn identity_drain_keeps_the_floor_and_the_fee_reserve() {
        // The live failure: 96.16M on the identity, 100M floor. The old
        // drain kept only the 30M fee reserve and moved 70M off.
        assert_eq!(identity_drain_amount(96_164_640, 100_000_000), None);
        // The fee reserve sits on top of the floor: the transfer fee is paid
        // from what stays, so keeping exactly the floor ends below it.
        assert_eq!(
            identity_drain_amount(250_000_000, 100_000_000),
            Some(150_000_000 - BANK_IDENTITY_DRAIN_FEE_RESERVE)
        );
        // With no floor the drain still keeps the reserve.
        assert_eq!(
            identity_drain_amount(100_000_000, 0),
            Some(100_000_000 - BANK_IDENTITY_DRAIN_FEE_RESERVE)
        );
        assert_eq!(
            identity_drain_amount(BANK_IDENTITY_DRAIN_FEE_RESERVE, 0),
            None
        );
    }

    /// The live identity-fee reserve: the protocol's minimum credit-withdrawal fee.
    fn fee_reserve() -> Credits {
        core_refill_identity_fee_reserve(PlatformVersion::latest())
    }

    #[test]
    fn core_refill_reserves_the_minimum_withdrawal_fee() {
        // The live failure: the top-up reserved 50M, the withdrawal's
        // estimated-fee check required amount + 400M.
        assert_eq!(fee_reserve(), 400_000_000);
        let size = core_refill_size(
            1_256_497_807,
            5_000_000_000,
            3_049_707_681_167,
            0,
            fee_reserve(),
        )
        .expect("partial refill");
        assert_eq!(
            size.topup_credits - size.withdraw_duff * CREDITS_PER_DUFF,
            fee_reserve(),
            "the identity must hold amount + minimum withdrawal fee"
        );
    }

    #[test]
    fn core_refill_size_covers_only_the_shortfall() {
        let size = core_refill_size(
            1_299_592_196,
            2_000_000_000,
            2_221_771_107_367,
            0,
            fee_reserve(),
        )
        .expect("refill needed and affordable");
        assert_eq!(size.withdraw_duff, 700_407_804);
        assert_eq!(
            size.topup_credits,
            700_407_804 * CREDITS_PER_DUFF + fee_reserve()
        );
        assert!(size.covers_shortfall);
    }

    #[test]
    fn core_refill_size_is_capped_by_the_address_balance() {
        // The first live failure: a 5e9-duff target against a ~2.2e12-credit address.
        let address = 2_221_771_107_367;
        let size = core_refill_size(
            0,
            DEFAULT_CORE_REFILL_TARGET_DUFF,
            address,
            0,
            fee_reserve(),
        )
        .expect("partial refill still worthwhile");
        assert!(!size.covers_shortfall);
        assert!(size.topup_credits + CORE_REFILL_ADDRESS_FEE_RESERVE <= address);
        assert_eq!(
            size.withdraw_duff,
            (address - CORE_REFILL_ADDRESS_FEE_RESERVE - fee_reserve()) / CREDITS_PER_DUFF
        );
    }

    #[test]
    fn core_refill_leaves_the_platform_floor_on_the_address() {
        // The live failure: the capped refill took the address to 47M
        // against a 100M Platform floor.
        let (address, floor) = (3_079_568_247_187, 100_000_000);
        let size = core_refill_size(1_221_477_092, 4_300_945_339, address, floor, fee_reserve())
            .expect("partial refill");
        assert!(
            size.topup_credits + CORE_REFILL_ADDRESS_FEE_RESERVE + floor <= address,
            "the refill must leave the Platform floor on the address"
        );
    }

    #[test]
    fn core_refill_size_skips_when_nothing_needed_or_unaffordable() {
        assert_eq!(
            core_refill_size(5_000, 5_000, u64::MAX, 0, fee_reserve()),
            None
        );
        assert_eq!(
            core_refill_size(6_000, 5_000, u64::MAX, 0, fee_reserve()),
            None
        );
        // Address cannot even cover the fees.
        assert_eq!(
            core_refill_size(0, 5_000_000_000, 400_000_000, 0, fee_reserve()),
            None
        );
        // Affordable but below the worthwhile minimum.
        let tiny = CORE_REFILL_ADDRESS_FEE_RESERVE
            + fee_reserve()
            + (CORE_REFILL_MIN_WITHDRAW_DUFF - 1) * CREDITS_PER_DUFF;
        assert_eq!(
            core_refill_size(0, 5_000_000_000, tiny, 0, fee_reserve()),
            None
        );
    }

    #[test]
    fn bootstrap_lock_duff_ceils_the_shortfall() {
        // Already covered → 0 duffs.
        assert_eq!(bootstrap_lock_duff(1_000, 1_000), 0);
        assert_eq!(bootstrap_lock_duff(2_000, 1_000), 0);
        // Exact multiple of CREDITS_PER_DUFF.
        assert_eq!(bootstrap_lock_duff(0, 2_000), 2);
        // Sub-duff shortfall rounds UP, never down to 0.
        assert_eq!(bootstrap_lock_duff(0, 1), 1);
        assert_eq!(bootstrap_lock_duff(0, 1_001), 2);
    }

    #[test]
    fn bootstrap_lock_net_credits_subtracts_the_funding_fee() {
        // Gross 450M − 150M fee reserve = 300M net.
        assert_eq!(bootstrap_lock_net_credits(450_000), 300_000_000);
        // A lock too small to cover its own fee nets 0 (saturating).
        assert_eq!(bootstrap_lock_net_credits(100_000), 0);
    }

    /// 1 duff round-trips through the duff→credits cast used by the
    /// core-refill helper at the 1000x ratio. Mirrors what
    /// `refill_core_from_platform_if_below_threshold` does to compute
    /// `withdraw_credits` from `target_duff`.
    #[test]
    fn duff_to_credits_conversion_round_trips() {
        let duff: u64 = 1;
        let credits: Credits = duff.saturating_mul(CREDITS_PER_DUFF);
        assert_eq!(credits, 1_000);
        let duff_back: u64 = (credits / CREDITS_PER_DUFF) as u64;
        assert_eq!(duff_back, duff);
    }

    /// Misconfigured (target ≤ threshold) is caught before any chain
    /// contact — pinned as a guard so a future "swap the args" edit
    /// can't silently waste a slow withdrawal.
    #[test]
    fn refill_misconfig_target_must_exceed_threshold() {
        let threshold = DEFAULT_CORE_REFILL_THRESHOLD_DUFF;
        let target = DEFAULT_CORE_REFILL_TARGET_DUFF;
        assert!(
            target > threshold,
            "defaults must obey target > threshold (target={target} threshold={threshold})"
        );
    }

    /// The refill defaults must stay anchored to the measured per-pass
    /// burn: the trip line covers ≥1 full pass and the target buys ≥3.
    /// A future tweak that drops these below the burn would let the
    /// bank starve mid-run again.
    #[test]
    fn refill_defaults_cover_measured_burn() {
        const {
            assert!(
                DEFAULT_CORE_REFILL_THRESHOLD_DUFF >= CORE_BURN_PER_FULL_PASS_DUFF,
                "threshold must cover >=1 full pass of measured burn"
            );
            assert!(
                DEFAULT_CORE_REFILL_TARGET_DUFF >= CORE_BURN_PER_FULL_PASS_DUFF * 3,
                "target must buy >=3 full passes of measured burn"
            );
        }
        // Preflight floor is exactly one pass: below it a run cannot
        // finish, so failing fast is the only correct behaviour.
        assert_eq!(
            CORE_REFILL_OPERATIONAL_MIN_DUFF, CORE_BURN_PER_FULL_PASS_DUFF,
            "preflight floor must equal one full pass of burn"
        );
        const {
            assert!(
                DEFAULT_CORE_REFILL_THRESHOLD_DUFF >= CORE_REFILL_OPERATIONAL_MIN_DUFF,
                "auto-refill trip line must sit at or above the hard preflight floor so \
                 a healthy run never lands in the fail-fast window"
            );
        }
    }
}
