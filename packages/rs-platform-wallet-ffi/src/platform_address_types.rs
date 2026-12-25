//! C-compatible types for platform address wallet FFI.

use dpp::address_funds::{AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::fee::Credits;
use dpp::prelude::AddressNonce;
use platform_wallet::wallet::platform_addresses::{
    AddressBalanceChange, AddressBalanceChangeEntry, CompactedAddressBalanceChange,
    CompactedAddressBalanceChangeEntry,
};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::os::raw::c_char;

// ---------------------------------------------------------------------------
// PlatformAddress representation
// ---------------------------------------------------------------------------

/// Fixed-size C-compatible platform address.
///
/// `address_type` mirrors the [`PlatformAddress`] variant discriminant
/// (`0 = P2pkh`, `1 = P2sh`) and is preserved faithfully by the
/// [`TryFrom<PlatformAddress>`] direction, which fails for `P2pqkh` and `P2pqsh`. The **reverse** direction
/// ([`TryFrom<PlatformAddressFFI>`]) used by the platform-address
/// transfer/withdraw entry points (`parse_outputs`,
/// `parse_explicit_inputs`, `parse_explicit_inputs_with_nonces`) accepts
/// `0` (P2PKH) **only** — see that impl for why. Callers driving those
/// entry points must pass `address_type = 0`.
///
/// ## Not a destination from protocol version 16
///
/// The 20-byte `hash` holds a P2PKH or P2SH address only, and from protocol
/// version 16 neither may be credited. An entry point that pays to a
/// `PlatformAddressFFI` therefore pays to no address that version accepts;
/// pay through the `*_typed` entry points instead, which take a
/// [`PlatformAddressDestinationFFI`] of any address type.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PlatformAddressFFI {
    /// `0 = P2pkh`, `1 = P2sh`.
    ///
    /// NOTE: the platform-address transfer/withdraw surface only honors
    /// `0` on the way **in** (see [`TryFrom<PlatformAddressFFI>`]); `1`
    /// round-trips out of [`TryFrom<PlatformAddress>`] but is rejected if
    /// fed back into a transfer/withdraw input or output.
    pub address_type: u8,
    /// 20-byte hash
    pub hash: [u8; 20],
}

impl TryFrom<PlatformAddress> for PlatformAddressFFI {
    type Error = &'static str;
    /// Fails for a `P2pqkh` or `P2pqsh` address: its 32-byte hash does not
    /// fit the 20-byte `hash` field, and it has no `address_type` here.
    fn try_from(addr: PlatformAddress) -> Result<Self, Self::Error> {
        match addr {
            PlatformAddress::P2pkh(hash) => Ok(Self {
                address_type: 0,
                hash,
            }),
            PlatformAddress::P2sh(hash) => Ok(Self {
                address_type: 1,
                hash,
            }),
            PlatformAddress::P2pqkh(_) | PlatformAddress::P2pqsh(_) => {
                Err(POST_QUANTUM_ADDRESS_NOT_REPRESENTABLE)
            }
        }
    }
}

/// The error for a `P2pqkh` or `P2pqsh` address that reaches a
/// `PlatformAddressFFI`.
pub const POST_QUANTUM_ADDRESS_NOT_REPRESENTABLE: &str =
    "post-quantum platform addresses (P2PQKH or P2PQSH) are not supported by this FFI yet: \
     PlatformAddressFFI carries a 20-byte hash";

impl TryFrom<PlatformAddressFFI> for PlatformAddress {
    type Error = &'static str;
    /// Accepts `address_type = 0` (P2PKH) **only**.
    ///
    /// This conversion backs the platform-address transfer/withdraw
    /// inputs and outputs (`parse_explicit_inputs`,
    /// `parse_explicit_inputs_with_nonces`, `parse_outputs`). P2SH
    /// (`address_type = 1`) is intentionally rejected here even though
    /// the [`PlatformAddress`] enum and the consensus transition can
    /// represent it:
    ///
    /// - **Inputs** are spent via `Signer<PlatformAddress>`, whose FFI
    ///   `VTableSigner::sign_create_witness` produces only P2PKH
    ///   witnesses and explicitly errors on P2SH (the iOS
    ///   `KeychainSigner` holds P2PKH key material only). A P2SH input
    ///   cannot be signed on this path.
    /// - **Outputs/recipients** on this surface are always P2PKH in
    ///   practice: the wallet derives P2PKH platform-payment addresses,
    ///   and the Swift transfer UI tags own-wallet and pasted-hash
    ///   recipients as P2PKH.
    ///
    /// Accepting `1` here would only relocate the failure deeper (to the
    /// signer for inputs) without enabling a working P2SH transfer, so
    /// the contract is narrowed to P2PKH and the rejection is specific.
    /// The identity-side siblings (`identity_transfer.rs`,
    /// `identity_registration_with_signer.rs`) accept `1` because there
    /// the address is a pure recipient signed by an *identity* key, never
    /// spent as a `PlatformAddress` — a genuinely different capability.
    fn try_from(ffi: PlatformAddressFFI) -> Result<Self, Self::Error> {
        match ffi.address_type {
            0 => Ok(PlatformAddress::P2pkh(ffi.hash)),
            1 => Err("platform-address transfers/withdrawals support P2PKH \
                      (address_type 0) only; P2SH (address_type 1) cannot be \
                      signed or spent on this surface"),
            _ => Err(
                "invalid address_type (platform-address transfers/withdrawals \
                      accept P2PKH, address_type 0, only)",
            ),
        }
    }
}

impl From<key_wallet::PlatformP2PKHAddress> for PlatformAddressFFI {
    fn from(addr: key_wallet::PlatformP2PKHAddress) -> Self {
        Self {
            address_type: 0,
            hash: addr.to_bytes(),
        }
    }
}

// ---------------------------------------------------------------------------
// Fee strategy
// ---------------------------------------------------------------------------

/// C-compatible fee strategy step.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FeeStrategyStepFFI {
    /// 0 = DeductFromInput, 1 = ReduceOutput
    pub step_type: u8,
    pub index: u16,
}

impl From<FeeStrategyStepFFI> for AddressFundsFeeStrategyStep {
    fn from(step: FeeStrategyStepFFI) -> Self {
        match step.step_type {
            0 => AddressFundsFeeStrategyStep::DeductFromInput(step.index),
            _ => AddressFundsFeeStrategyStep::ReduceOutput(step.index),
        }
    }
}

/// Parse a C array of fee strategy steps into a Rust Vec.
///
/// # Safety
/// `ptr` must point to `count` valid `FeeStrategyStepFFI` elements, or be null if `count == 0`.
pub unsafe fn parse_fee_strategy(
    ptr: *const FeeStrategyStepFFI,
    count: usize,
) -> Vec<AddressFundsFeeStrategyStep> {
    if ptr.is_null() || count == 0 {
        return vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
    }
    std::slice::from_raw_parts(ptr, count)
        .iter()
        .map(|s| AddressFundsFeeStrategyStep::from(*s))
        .collect()
}

// ---------------------------------------------------------------------------
// Input selection
// ---------------------------------------------------------------------------

/// C-compatible input selection type tag.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSelectionType {
    Explicit = 0,
    ExplicitWithNonces = 1,
    Auto = 2,
}

/// Explicit input entry (address + balance).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ExplicitInputFFI {
    pub address: PlatformAddressFFI,
    pub balance: u64,
}

/// Explicit input entry with nonce.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ExplicitInputWithNonceFFI {
    pub address: PlatformAddressFFI,
    pub nonce: u32,
    pub balance: u64,
}

/// Parse explicit inputs into a BTreeMap.
///
/// # Safety
/// `ptr` must point to `count` valid elements.
pub unsafe fn parse_explicit_inputs(
    ptr: *const ExplicitInputFFI,
    count: usize,
) -> Result<BTreeMap<PlatformAddress, Credits>, &'static str> {
    if ptr.is_null() && count > 0 {
        return Err("Null input pointer with non-zero count");
    }
    let mut map = BTreeMap::new();
    if count > 0 {
        for entry in std::slice::from_raw_parts(ptr, count) {
            let addr = PlatformAddress::try_from(entry.address)?;
            if map.contains_key(&addr) {
                return Err("Duplicate input address");
            }
            map.insert(addr, entry.balance);
        }
    }
    Ok(map)
}

/// Parse explicit inputs with nonces into a BTreeMap.
///
/// # Safety
/// `ptr` must point to `count` valid elements.
pub unsafe fn parse_explicit_inputs_with_nonces(
    ptr: *const ExplicitInputWithNonceFFI,
    count: usize,
) -> Result<BTreeMap<PlatformAddress, (AddressNonce, Credits)>, &'static str> {
    if ptr.is_null() && count > 0 {
        return Err("Null input pointer with non-zero count");
    }
    let mut map = BTreeMap::new();
    if count > 0 {
        for entry in std::slice::from_raw_parts(ptr, count) {
            let addr = PlatformAddress::try_from(entry.address)?;
            if map.contains_key(&addr) {
                return Err("Duplicate input address");
            }
            map.insert(addr, (entry.nonce, entry.balance));
        }
    }
    Ok(map)
}

// ---------------------------------------------------------------------------
// Output types (address + balance, used for outputs and results)
// ---------------------------------------------------------------------------

/// Address with balance entry (used for outputs and balance queries).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AddressBalanceEntryFFI {
    pub address: PlatformAddressFFI,
    pub balance: u64,
    /// Address nonce used for anti-replay. Zero when unknown / unused.
    pub nonce: u32,
    /// DIP-17 account index for persisted platform-address state.
    pub account_index: u32,
    /// DIP-17 derivation index within the account.
    pub address_index: u32,
    /// Platform block height `balance` is current as of — the height pin
    /// (see `AddressFunds::as_of_height` in `dash-sdk`). Meaningful on the
    /// persistence round-trip (persist callback → host storage → load);
    /// pass 0 on request paths that only name outputs/amounts.
    pub as_of_height: u64,
}

/// Parse output entries into the DPP-canonical `BTreeMap`.
///
/// Outputs land on-chain in `AddressFundsTransferTransitionV0` as a
/// `BTreeMap<PlatformAddress, Credits>` keyed in lexicographic order;
/// matching that here keeps the FFI boundary aligned with the public
/// transfer API. Duplicate destination addresses are rejected with an
/// explicit error rather than relying on `BTreeMap`'s last-write-wins
/// behaviour, so Swift/Kotlin callers that send the same address twice
/// get a deterministic `Err`.
///
/// Accepts P2PKH destinations only (see [`PlatformAddressFFI`]), so from
/// protocol version 16 no destination it yields may be credited;
/// [`parse_destination_credits`] is the parser of the typed entry points.
///
/// # Safety
/// `ptr` must point to `count` valid elements.
pub unsafe fn parse_outputs(
    ptr: *const AddressBalanceEntryFFI,
    count: usize,
) -> Result<BTreeMap<PlatformAddress, Credits>, &'static str> {
    if ptr.is_null() && count > 0 {
        return Err("Null output pointer with non-zero count");
    }
    let mut map = BTreeMap::new();
    if count > 0 {
        for entry in std::slice::from_raw_parts(ptr, count) {
            let addr = PlatformAddress::try_from(entry.address)?;
            if map.contains_key(&addr) {
                return Err("Duplicate output address");
            }
            map.insert(addr, entry.balance);
        }
    }
    Ok(map)
}

// ---------------------------------------------------------------------------
// Typed destinations: a Platform address of any type to pay
// ---------------------------------------------------------------------------

/// A Platform address to pay, carried whole as its storage bytes: the type
/// byte followed by the hash, as `PlatformAddress::to_bytes` writes them.
/// That is 21 bytes for a P2PKH (`0x00`) or P2SH (`0x01`) address and 33 for
/// a P2PQKH (`0x02`) or P2PQSH (`0x03`) one. It is not the bech32m payload,
/// whose type bytes differ (`0xb0`, `0x80`, `0x00`, `0xd8`).
///
/// [`PlatformAddressFFI`] holds a 20-byte hash and so no post-quantum
/// address; this names an address of every type and is the destination of
/// the `*_typed` entry points. Rust decodes it with
/// `PlatformAddress::from_bytes_exact`, refusing a null pointer, a zero
/// length, an unknown type byte, and a length other than the one the type
/// byte names. Whether an address of the decoded type may be credited is
/// decided after that by the wallet and the protocol (from protocol version
/// 16 a P2PKH or P2SH address may not be), never by the caller.
///
/// The bytes are borrowed for the duration of the call only.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PlatformAddressDestinationFFI {
    /// The storage bytes, read for `len` bytes during the call.
    pub bytes: *const u8,
    /// How many bytes `bytes` points to.
    pub len: usize,
}

impl PlatformAddressDestinationFFI {
    /// The address these storage bytes name.
    ///
    /// # Safety
    /// `bytes` must be null or point to `len` readable bytes.
    pub unsafe fn to_platform_address(&self) -> Result<PlatformAddress, String> {
        decode_platform_address_destination(self.bytes, self.len)
    }
}

/// Decode a destination given as storage bytes at `bytes` for `len` bytes
/// (see [`PlatformAddressDestinationFFI`]). Shared by the destination struct
/// and the entry points that take one destination as a pointer and a length.
///
/// # Safety
/// `bytes` must be null or point to `len` readable bytes.
pub unsafe fn decode_platform_address_destination(
    bytes: *const u8,
    len: usize,
) -> Result<PlatformAddress, String> {
    if bytes.is_null() || len == 0 {
        return Err("platform address is missing (null pointer or zero length)".to_string());
    }
    PlatformAddress::from_bytes_exact(std::slice::from_raw_parts(bytes, len))
        .map_err(|e| format!("invalid platform address: {e}"))
}

/// `address` in the form a C struct carries a Platform address of any type
/// out in: its storage bytes, zero-padded to 33, and their length. Every
/// Platform address is 21 or 33 bytes.
pub(crate) fn platform_address_storage(address: &PlatformAddress) -> ([u8; 33], u8) {
    let bytes = address.to_bytes();
    let mut padded = [0u8; 33];
    padded[..bytes.len()].copy_from_slice(&bytes);
    (padded, bytes.len() as u8)
}

/// A typed destination and the credits paid to it: an output of a
/// platform-address transfer, a recipient of an identity's transfer to
/// addresses, or the change output of an address-funded identity
/// registration. `platform_address_wallet_transfer_typed_with_mnemonic_resolver`
/// also takes its explicit inputs in this shape: the address spent from and
/// the credits taken from it.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PlatformAddressDestinationCreditFFI {
    pub destination: PlatformAddressDestinationFFI,
    pub credits: u64,
}

/// A typed recipient of an asset-lock funding: explicit credits, or the
/// remainder of the lock. The `*_typed` sibling of
/// [`FundingAddressEntryFFI`]; the wallet requires exactly one remainder.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PlatformAddressDestinationFundingFFI {
    pub destination: PlatformAddressDestinationFFI,
    /// `false` marks the remainder recipient, which receives what is left
    /// after the explicit amounts and the fee; `credits` is then ignored.
    pub has_credits: bool,
    /// The credits paid to `destination` when `has_credits` is `true`.
    pub credits: u64,
}

/// Parse typed destinations with their credits into the DPP-canonical
/// `BTreeMap`, as [`parse_outputs`] does for [`AddressBalanceEntryFFI`]
/// rows: a duplicate destination is refused rather than collapsed. An empty
/// list may be passed as `(NULL, 0)`.
///
/// # Safety
/// `ptr` must point to `count` valid elements, or be null when `count` is 0,
/// and each element's destination must satisfy
/// [`PlatformAddressDestinationFFI::to_platform_address`].
pub unsafe fn parse_destination_credits(
    ptr: *const PlatformAddressDestinationCreditFFI,
    count: usize,
) -> Result<BTreeMap<PlatformAddress, Credits>, String> {
    parse_address_credits(ptr, count, "output")
}

/// Parse typed explicit inputs, the addresses to spend from and the credits
/// taken from each, as [`parse_destination_credits`] parses outputs.
///
/// # Safety
/// As [`parse_destination_credits`].
pub unsafe fn parse_typed_explicit_inputs(
    ptr: *const PlatformAddressDestinationCreditFFI,
    count: usize,
) -> Result<BTreeMap<PlatformAddress, Credits>, String> {
    parse_address_credits(ptr, count, "input")
}

/// Body of the typed parsers; `role` names the entries in an error.
///
/// # Safety
/// As [`parse_destination_credits`].
unsafe fn parse_address_credits(
    ptr: *const PlatformAddressDestinationCreditFFI,
    count: usize,
    role: &str,
) -> Result<BTreeMap<PlatformAddress, Credits>, String> {
    if count == 0 {
        return Ok(BTreeMap::new());
    }
    if ptr.is_null() {
        return Err(format!("Null {role} pointer with non-zero count"));
    }
    let mut map = BTreeMap::new();
    for (i, entry) in std::slice::from_raw_parts(ptr, count).iter().enumerate() {
        let address = entry
            .destination
            .to_platform_address()
            .map_err(|e| format!("{role} {i}: {e}"))?;
        if map.insert(address, entry.credits).is_some() {
            return Err(format!("Duplicate {role} address"));
        }
    }
    Ok(map)
}

/// Parse typed funding recipients into the
/// `BTreeMap<PlatformAddress, Option<Credits>>` an asset-lock funding takes
/// (`None` is the remainder). A duplicate recipient is refused rather than
/// collapsed; an empty list may be passed as `(NULL, 0)` and is refused by
/// the wallet's recipient pre-flight.
///
/// # Safety
/// `ptr` must point to `count` valid elements, or be null when `count` is 0,
/// and each element's destination must satisfy
/// [`PlatformAddressDestinationFFI::to_platform_address`].
pub unsafe fn parse_destination_fundings(
    ptr: *const PlatformAddressDestinationFundingFFI,
    count: usize,
) -> Result<BTreeMap<PlatformAddress, Option<Credits>>, String> {
    if count == 0 {
        return Ok(BTreeMap::new());
    }
    if ptr.is_null() {
        return Err("Null recipient pointer with non-zero count".to_string());
    }
    let mut map = BTreeMap::new();
    for (i, entry) in std::slice::from_raw_parts(ptr, count).iter().enumerate() {
        let address = entry
            .destination
            .to_platform_address()
            .map_err(|e| format!("recipient {i}: {e}"))?;
        let credits = entry.has_credits.then_some(entry.credits);
        if map.insert(address, credits).is_some() {
            return Err("duplicate platform address in funding request".to_string());
        }
    }
    Ok(map)
}

// ---------------------------------------------------------------------------
// Withdrawal preflight result
// ---------------------------------------------------------------------------

/// Result of `platform_address_wallet_preflight_withdrawal`: whether an AUTO
/// withdrawal of a platform-payment account can succeed, and — when it can —
/// the net credits that would be paid out plus the reserved transition fee.
///
/// This is a pure, in-memory projection of the Rust planner
/// ([`platform_wallet::wallet::platform_addresses::WithdrawalPlan`]): the SAME
/// planning phase the real withdraw path executes, so a UI gating its submit
/// button on `can_withdraw` can never enable a withdrawal the spend path then
/// rejects (or vice versa).
///
/// A genuine "can't fund" — every address is dust, or the largest input can't
/// retain the fee while clearing the per-input minimum, or the net falls below
/// `min_withdrawal_amount` — is reported as `can_withdraw = false` (a normal
/// result, **not** an FFI error), with `net_withdrawable` and `estimated_fee`
/// left at `0`. Only a structural failure (bad handle, missing account) is an
/// FFI error. The closing typed reason is surfaced via the
/// `PlatformWalletFFIResult` message on the `false` case so the caller can
/// explain *why* without mirroring protocol constants in Swift.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct WithdrawalPreflightFFI {
    /// `true` when the account can fund an AUTO withdrawal at the current
    /// platform version; `false` for any "can't fund" case (the fields below
    /// are then `0`).
    pub can_withdraw: bool,
    /// Net credits the chain would pay out (`Σ withdrawable inputs −
    /// estimated_fee`). Valid only when `can_withdraw == true`; `0` otherwise.
    pub net_withdrawable: u64,
    /// The address-credit-withdrawal transition fee reserved on the fee-source
    /// input, sized from the selected input count and the active fee schedule.
    /// Valid only when `can_withdraw == true`; `0` otherwise.
    pub estimated_fee: u64,
}

/// Result of a preflight for withdrawing a requested amount
/// (`platform_address_wallet_preflight_withdrawal_amount`).
///
/// Every figure is computed by the wallet's planner, the one the withdrawal
/// itself runs. When the amount is outside what the account can withdraw,
/// `can_withdraw` is `false` and `min_withdrawable` / `max_withdrawable` carry
/// the range that would work; for any other "can't fund" outcome all figures
/// are `0` and the result message carries the reason.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct WithdrawalAmountPreflightFFI {
    /// `true` when the account can withdraw exactly the requested amount.
    pub can_withdraw: bool,
    /// The credits that leave Platform: the requested amount. `0` unless
    /// `can_withdraw`.
    pub amount: u64,
    /// The transition fee, paid on top of `amount` from what stays on the
    /// largest chosen address. `0` unless `can_withdraw`.
    pub estimated_fee: u64,
    /// How many addresses the withdrawal draws from. `0` unless
    /// `can_withdraw`.
    pub input_count: u32,
    /// The smallest amount a withdrawal may carry at the chosen Core fee
    /// rate. `0` when unknown.
    pub min_withdrawable: u64,
    /// The largest amount the account can withdraw in one transition. `0`
    /// when unknown.
    pub max_withdrawable: u64,
}

/// Result of a preflight for a transfer whose inputs the wallet chooses
/// (`platform_address_wallet_preflight_transfer_with_p2pqkh`).
///
/// Every figure is the wallet's: the plan is the one the transfer itself
/// makes. When the account cannot fund the outputs as given, `can_transfer`
/// is `false`, the plan's figures are `0`, the result message carries the
/// reason, and `max_sendable` still says what could be sent.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TransferPreflightFFI {
    /// `true` when the account can fund the outputs as given.
    pub can_transfer: bool,
    /// The most the transfer can be charged, the archive fee included: what
    /// the row that pays the fee keeps for it. The limit a transfer is given
    /// is compared with this figure. `0` unless `can_transfer`.
    pub fee_reserve: u64,
    /// How many addresses the transfer draws from. `0` unless `can_transfer`.
    pub input_count: u32,
    /// How many of them are P2PQKH addresses. `0` unless `can_transfer`.
    pub p2pqkh_input_count: u32,
    /// The largest amount found that output 0 (the lowest address) can carry
    /// with the other outputs as given: with one output, the most that can be
    /// sent to it. `0` when the account can fund no transfer to these outputs
    /// or the balances could not be read.
    pub max_sendable: u64,
}

// ---------------------------------------------------------------------------
// Funding address entry (for top_up)
// ---------------------------------------------------------------------------

/// Address entry for asset lock funding. Exactly one must have `has_balance = false`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FundingAddressEntryFFI {
    pub address: PlatformAddressFFI,
    /// false = None (the funding recipient)
    pub has_balance: bool,
    /// Only valid if has_balance == true
    pub balance: u64,
}

// ---------------------------------------------------------------------------
// Sync config
// ---------------------------------------------------------------------------

/// C-compatible address sync configuration.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AddressSyncConfigFFI {
    pub min_privacy_count: u64,
    pub max_concurrent_requests: u32,
    pub max_iterations: u32,
    pub full_rescan_after_time_s: u64,
}

impl From<AddressSyncConfigFFI> for dash_sdk::platform::address_sync::AddressSyncConfig {
    fn from(c: AddressSyncConfigFFI) -> Self {
        Self {
            min_privacy_count: c.min_privacy_count,
            max_concurrent_requests: c.max_concurrent_requests as usize,
            max_iterations: c.max_iterations as usize,
            full_rescan_after_time_s: c.full_rescan_after_time_s,
            ..Default::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Sync result
// ---------------------------------------------------------------------------

/// Found address entry in sync result.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FoundAddressEntryFFI {
    pub index: u32,
    pub address: PlatformAddressFFI,
    pub nonce: u32,
    pub balance: u64,
}

/// Absent address entry in sync result.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AbsentAddressEntryFFI {
    pub index: u32,
    pub address: PlatformAddressFFI,
}

/// Sync metrics.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AddressSyncMetricsFFI {
    pub trunk_queries: u32,
    pub branch_queries: u32,
    pub total_elements_seen: u32,
    pub total_proof_bytes: u32,
    pub iterations: u32,
    pub compacted_queries: u32,
    pub recent_queries: u32,
    pub recent_entries_returned: u32,
    pub compacted_entries_returned: u32,
}

/// Single account sync result.
#[repr(C)]
pub struct AddressSyncResultFFI {
    pub found: *mut FoundAddressEntryFFI,
    pub found_count: usize,
    pub absent: *mut AbsentAddressEntryFFI,
    pub absent_count: usize,
    pub checkpoint_height: u64,
    pub new_sync_height: u64,
    pub new_sync_timestamp: u64,
    pub last_known_recent_block: u64,
    pub metrics: AddressSyncMetricsFFI,
}

/// Changeset output.
#[repr(C)]
pub struct PlatformAddressChangeSetFFI {
    pub updated: *mut AddressBalanceEntryFFI,
    pub updated_count: usize,
}

impl PlatformAddressChangeSetFFI {
    /// FFI-safe empty sentinel: a null pointer with a zero count.
    ///
    /// The changeset-producing FFI entry points (transfer / withdraw /
    /// fund-from-asset-lock) publish this into their `out_changeset`
    /// out-param *before* any fallible work, so that an error return leaves
    /// the out-param well-defined. `platform_address_wallet_free_changeset`
    /// reconstructs `Vec::from_raw_parts(updated, updated_count, ..)` whenever
    /// `updated` is non-null, so a caller running symmetric cleanup-on-error
    /// over an uninitialized changeset would otherwise feed stale stack bytes
    /// into a real `Vec::from_raw_parts` — a double-free. The `(null, 0)`
    /// sentinel is skipped by that free path.
    pub fn empty() -> Self {
        Self {
            updated: std::ptr::null_mut(),
            updated_count: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Conversion helpers
// ---------------------------------------------------------------------------

impl
    From<
        &dash_sdk::platform::address_sync::AddressSyncResult<
            platform_wallet::PlatformAddressTag,
            key_wallet::PlatformP2PKHAddress,
        >,
    > for AddressSyncResultFFI
{
    fn from(
        result: &dash_sdk::platform::address_sync::AddressSyncResult<
            platform_wallet::PlatformAddressTag,
            key_wallet::PlatformP2PKHAddress,
        >,
    ) -> Self {
        // FFI consumers only care about the derivation index from the
        // tag (the caller already knows which wallet/account is
        // syncing). Flatten the tuple by dropping wallet_id and
        // account_index here.
        let found: Vec<FoundAddressEntryFFI> = result
            .found
            .iter()
            .map(|(&((_, _, index), address), funds)| FoundAddressEntryFFI {
                index,
                address: address.into(),
                nonce: funds.nonce,
                balance: funds.balance,
            })
            .collect();

        let absent: Vec<AbsentAddressEntryFFI> = result
            .absent
            .iter()
            .map(|&((_, _, index), address)| AbsentAddressEntryFFI {
                index,
                address: address.into(),
            })
            .collect();

        let found_count = found.len();
        let absent_count = absent.len();

        let found_ptr = if found.is_empty() {
            std::ptr::null_mut()
        } else {
            Box::into_raw(found.into_boxed_slice()) as *mut FoundAddressEntryFFI
        };

        let absent_ptr = if absent.is_empty() {
            std::ptr::null_mut()
        } else {
            Box::into_raw(absent.into_boxed_slice()) as *mut AbsentAddressEntryFFI
        };

        let m = &result.metrics;
        Self {
            found: found_ptr,
            found_count,
            absent: absent_ptr,
            absent_count,
            checkpoint_height: result.checkpoint_height,
            new_sync_height: result.new_sync_height,
            new_sync_timestamp: result.new_sync_timestamp,
            last_known_recent_block: result.last_known_recent_block,
            metrics: AddressSyncMetricsFFI {
                trunk_queries: m.trunk_queries as u32,
                branch_queries: m.branch_queries as u32,
                total_elements_seen: m.total_elements_seen as u32,
                total_proof_bytes: m.total_proof_bytes as u32,
                iterations: m.iterations as u32,
                compacted_queries: m.compacted_queries as u32,
                recent_queries: m.recent_queries as u32,
                recent_entries_returned: m.recent_entries_returned as u32,
                compacted_entries_returned: m.compacted_entries_returned as u32,
            },
        }
    }
}

impl From<&platform_wallet::PlatformAddressChangeSet> for PlatformAddressChangeSetFFI {
    fn from(cs: &platform_wallet::PlatformAddressChangeSet) -> Self {
        let updated: Vec<AddressBalanceEntryFFI> = cs
            .addresses
            .iter()
            .map(|entry| AddressBalanceEntryFFI {
                address: entry.address.into(),
                balance: entry.funds.balance,
                nonce: entry.funds.nonce,
                account_index: entry.account_index,
                address_index: entry.address_index,
                as_of_height: entry.funds.as_of_height,
            })
            .collect();

        let updated_count = updated.len();
        let updated_ptr = if updated.is_empty() {
            std::ptr::null_mut()
        } else {
            Box::into_raw(updated.into_boxed_slice()) as *mut AddressBalanceEntryFFI
        };

        Self {
            updated: updated_ptr,
            updated_count,
        }
    }
}

// ---------------------------------------------------------------------------
// Balance change history
// ---------------------------------------------------------------------------

/// How one block changed a wallet address's balance.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressBalanceChangeKindFFI {
    /// The balance was set to `credits`.
    Set = 0,
    /// `credits` were added to the balance.
    Added = 1,
}

/// One recent-zone balance change of a wallet address, from
/// `platform_address_wallet_balance_history`.
///
/// `address_bech32m` is owned by the array it sits in and is freed by
/// `platform_address_wallet_free_balance_history`.
#[repr(C)]
#[derive(Debug)]
pub struct AddressBalanceChangeEntryFFI {
    pub block_height: u64,
    pub address: PlatformAddressFFI,
    /// NUL-terminated DIP-18 bech32m form of `address` on the wallet's
    /// network, encoded by Rust.
    pub address_bech32m: *mut c_char,
    pub kind: AddressBalanceChangeKindFFI,
    pub credits: u64,
}

impl AddressBalanceChangeEntryFFI {
    /// Marshal `entry`, handing ownership of `address_bech32m` to the
    /// returned value. Crate-internal so the only arrays of these that
    /// leave the crate are the ones
    /// `platform_address_wallet_free_balance_history` releases.
    /// `address` is `entry.address` already marshalled, which fails for a
    /// `P2pqkh` or `P2pqsh` address.
    pub(crate) fn from_entry(
        entry: AddressBalanceChangeEntry,
        address: PlatformAddressFFI,
        address_bech32m: CString,
    ) -> Self {
        let (kind, credits) = marshal_change(entry.change);
        Self {
            block_height: entry.block_height,
            address,
            address_bech32m: address_bech32m.into_raw(),
            kind,
            credits,
        }
    }

    /// Release what [`Self::from_entry`] handed over.
    ///
    /// # Safety
    /// `self` must come from [`Self::from_entry`] and be released once.
    pub(crate) unsafe fn release(&mut self) {
        free_history_string(&mut self.address_bech32m);
    }
}

/// How a compacted block range changed a wallet address's balance.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactedAddressBalanceChangeKindFFI {
    /// The range ended with the balance set to `credits`; no additions.
    SetFinal = 0,
    /// The range only added to the balance; `credits` is their total and
    /// `additions` lists each one.
    Additions = 1,
}

/// One addition inside a compacted range: the block and the credits it added.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct BlockCreditsFFI {
    pub block_height: u64,
    pub credits: u64,
}

/// One compacted balance change of a wallet address, from
/// `platform_address_wallet_balance_history`.
///
/// `address_bech32m` and `additions` are owned by the array they sit in and
/// are freed by `platform_address_wallet_free_balance_history`; `additions`
/// is null with `additions_count == 0` for `SetFinal`.
#[repr(C)]
#[derive(Debug)]
pub struct CompactedAddressBalanceChangeEntryFFI {
    pub start_block_height: u64,
    pub end_block_height: u64,
    pub address: PlatformAddressFFI,
    /// NUL-terminated DIP-18 bech32m form of `address` on the wallet's
    /// network, encoded by Rust.
    pub address_bech32m: *mut c_char,
    pub kind: CompactedAddressBalanceChangeKindFFI,
    /// The final value for `SetFinal`, the total of `additions` for
    /// `Additions` (computed by `platform-wallet`).
    pub credits: u64,
    /// Newest block first.
    pub additions: *mut BlockCreditsFFI,
    pub additions_count: usize,
}

impl CompactedAddressBalanceChangeEntryFFI {
    /// Marshal `entry`, handing ownership of `address_bech32m` and of a new
    /// `additions` buffer to the returned value. Crate-internal so the only
    /// arrays of these that leave the crate are the ones
    /// `platform_address_wallet_free_balance_history` releases.
    /// `address` is `entry.address` already marshalled, which fails for a
    /// `P2pqkh` or `P2pqsh` address.
    pub(crate) fn from_entry(
        entry: CompactedAddressBalanceChangeEntry,
        address: PlatformAddressFFI,
        address_bech32m: CString,
    ) -> Self {
        let credits = entry.change.credits();
        let (kind, additions, additions_count) = marshal_compacted_change(entry.change);
        Self {
            start_block_height: entry.start_block_height,
            end_block_height: entry.end_block_height,
            address,
            address_bech32m: address_bech32m.into_raw(),
            kind,
            credits,
            additions,
            additions_count,
        }
    }

    /// Release what [`Self::from_entry`] handed over.
    ///
    /// # Safety
    /// `self` must come from [`Self::from_entry`] and be released once.
    pub(crate) unsafe fn release(&mut self) {
        free_history_string(&mut self.address_bech32m);
        free_history_additions(&mut self.additions, &mut self.additions_count);
    }
}

/// One recent-zone balance change of a wallet address of any type, from
/// `platform_address_wallet_balance_history_typed`.
///
/// `address_bech32m` is owned by the array it sits in and is freed by
/// `platform_address_wallet_free_balance_history_typed`.
#[repr(C)]
#[derive(Debug)]
pub struct TypedAddressBalanceChangeEntryFFI {
    pub block_height: u64,
    /// The Platform address in its storage form, in the first `address_len`
    /// bytes: the type byte (0 = P2PKH, 1 = P2SH, 2 = P2PQKH, 3 = P2PQSH),
    /// then the hash, 20 bytes for P2PKH and P2SH and 32 for P2PQKH and
    /// P2PQSH. The bytes after `address_len` are zero.
    pub address: [u8; 33],
    /// The length of the address in `address`: 21 or 33.
    pub address_len: u8,
    /// NUL-terminated DIP-18 bech32m form of `address` on the wallet's
    /// network, encoded by Rust.
    pub address_bech32m: *mut c_char,
    pub kind: AddressBalanceChangeKindFFI,
    pub credits: u64,
}

impl TypedAddressBalanceChangeEntryFFI {
    /// Marshal `entry`, handing ownership of `address_bech32m` to the
    /// returned value. Crate-internal so the only arrays of these that
    /// leave the crate are the ones
    /// `platform_address_wallet_free_balance_history_typed` releases.
    /// `address` is `entry.address` in its [`platform_address_storage`] form.
    pub(crate) fn from_entry(
        entry: AddressBalanceChangeEntry,
        (address, address_len): ([u8; 33], u8),
        address_bech32m: CString,
    ) -> Self {
        let (kind, credits) = marshal_change(entry.change);
        Self {
            block_height: entry.block_height,
            address,
            address_len,
            address_bech32m: address_bech32m.into_raw(),
            kind,
            credits,
        }
    }

    /// Release what [`Self::from_entry`] handed over.
    ///
    /// # Safety
    /// `self` must come from [`Self::from_entry`] and be released once.
    pub(crate) unsafe fn release(&mut self) {
        free_history_string(&mut self.address_bech32m);
    }
}

/// One compacted balance change of a wallet address of any type, from
/// `platform_address_wallet_balance_history_typed`.
///
/// `address_bech32m` and `additions` are owned by the array they sit in and
/// are freed by `platform_address_wallet_free_balance_history_typed`;
/// `additions` is null with `additions_count == 0` for `SetFinal`.
#[repr(C)]
#[derive(Debug)]
pub struct TypedCompactedAddressBalanceChangeEntryFFI {
    pub start_block_height: u64,
    pub end_block_height: u64,
    /// The Platform address in its storage form, in the first `address_len`
    /// bytes: the type byte (0 = P2PKH, 1 = P2SH, 2 = P2PQKH, 3 = P2PQSH),
    /// then the hash, 20 bytes for P2PKH and P2SH and 32 for P2PQKH and
    /// P2PQSH. The bytes after `address_len` are zero.
    pub address: [u8; 33],
    /// The length of the address in `address`: 21 or 33.
    pub address_len: u8,
    /// NUL-terminated DIP-18 bech32m form of `address` on the wallet's
    /// network, encoded by Rust.
    pub address_bech32m: *mut c_char,
    pub kind: CompactedAddressBalanceChangeKindFFI,
    /// The final value for `SetFinal`, the total of `additions` for
    /// `Additions` (computed by `platform-wallet`).
    pub credits: u64,
    /// Newest block first.
    pub additions: *mut BlockCreditsFFI,
    pub additions_count: usize,
}

impl TypedCompactedAddressBalanceChangeEntryFFI {
    /// Marshal `entry`, handing ownership of `address_bech32m` and of a new
    /// `additions` buffer to the returned value. Crate-internal so the only
    /// arrays of these that leave the crate are the ones
    /// `platform_address_wallet_free_balance_history_typed` releases.
    /// `address` is `entry.address` in its [`platform_address_storage`] form.
    pub(crate) fn from_entry(
        entry: CompactedAddressBalanceChangeEntry,
        (address, address_len): ([u8; 33], u8),
        address_bech32m: CString,
    ) -> Self {
        let credits = entry.change.credits();
        let (kind, additions, additions_count) = marshal_compacted_change(entry.change);
        Self {
            start_block_height: entry.start_block_height,
            end_block_height: entry.end_block_height,
            address,
            address_len,
            address_bech32m: address_bech32m.into_raw(),
            kind,
            credits,
            additions,
            additions_count,
        }
    }

    /// Release what [`Self::from_entry`] handed over.
    ///
    /// # Safety
    /// `self` must come from [`Self::from_entry`] and be released once.
    pub(crate) unsafe fn release(&mut self) {
        free_history_string(&mut self.address_bech32m);
        free_history_additions(&mut self.additions, &mut self.additions_count);
    }
}

/// The kind and credits of a recent-zone change.
fn marshal_change(change: AddressBalanceChange) -> (AddressBalanceChangeKindFFI, Credits) {
    match change {
        AddressBalanceChange::Set(credits) => (AddressBalanceChangeKindFFI::Set, credits),
        AddressBalanceChange::Added(credits) => (AddressBalanceChangeKindFFI::Added, credits),
    }
}

/// The kind of a compacted change with its additions as a heap array the
/// caller owns (null with 0 when there are none), released by
/// [`free_history_additions`].
fn marshal_compacted_change(
    change: CompactedAddressBalanceChange,
) -> (
    CompactedAddressBalanceChangeKindFFI,
    *mut BlockCreditsFFI,
    usize,
) {
    let (kind, additions) = match change {
        CompactedAddressBalanceChange::SetFinal(_) => {
            (CompactedAddressBalanceChangeKindFFI::SetFinal, Vec::new())
        }
        CompactedAddressBalanceChange::Additions(additions) => (
            CompactedAddressBalanceChangeKindFFI::Additions,
            additions
                .into_iter()
                .map(|(block_height, credits)| BlockCreditsFFI {
                    block_height,
                    credits,
                })
                .collect::<Vec<_>>(),
        ),
    };
    let count = additions.len();
    let additions = if additions.is_empty() {
        std::ptr::null_mut()
    } else {
        Box::into_raw(additions.into_boxed_slice()) as *mut BlockCreditsFFI
    };
    (kind, additions, count)
}

/// Free a history entry's address string and null it.
///
/// # Safety
/// `string` must be null or come from `CString::into_raw`.
unsafe fn free_history_string(string: &mut *mut c_char) {
    if !string.is_null() {
        drop(CString::from_raw(*string));
        *string = std::ptr::null_mut();
    }
}

/// Free a compacted entry's additions and null them.
///
/// # Safety
/// `additions` and `count` must come from [`marshal_compacted_change`].
unsafe fn free_history_additions(additions: &mut *mut BlockCreditsFFI, count: &mut usize) {
    if !additions.is_null() && *count > 0 {
        drop(Vec::from_raw_parts(*additions, *count, *count));
    }
    *additions = std::ptr::null_mut();
    *count = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CMT-003: `parse_outputs` must reject duplicate destination addresses
    /// instead of silently overwriting earlier entries. The diagnostic must
    /// name the offending address.
    #[test]
    fn parse_outputs_rejects_duplicate_destination_address() {
        let dup = PlatformAddressFFI {
            address_type: 0,
            hash: [0xAB; 20],
        };
        let entries = [
            AddressBalanceEntryFFI {
                address: dup,
                balance: 1_000_000,
                nonce: 0,
                account_index: 0,
                address_index: 0,
                as_of_height: 0,
            },
            AddressBalanceEntryFFI {
                address: dup,
                balance: 2_000_000,
                nonce: 0,
                account_index: 0,
                address_index: 0,
                as_of_height: 0,
            },
        ];

        let err = unsafe { parse_outputs(entries.as_ptr(), entries.len()) }
            .expect_err("duplicate output address must be rejected");
        assert_eq!(err, "Duplicate output address");
    }

    /// CMT-003: `parse_explicit_inputs` must reject duplicate input addresses
    /// instead of silently overwriting earlier entries. The diagnostic must
    /// name the offending address.
    #[test]
    fn parse_explicit_inputs_rejects_duplicate_input_address() {
        let dup = PlatformAddressFFI {
            address_type: 0,
            hash: [0xCD; 20],
        };
        let entries = [
            ExplicitInputFFI {
                address: dup,
                balance: 1_000_000,
            },
            ExplicitInputFFI {
                address: dup,
                balance: 2_000_000,
            },
        ];

        let err = unsafe { parse_explicit_inputs(entries.as_ptr(), entries.len()) }
            .expect_err("duplicate input address must be rejected");
        assert_eq!(err, "Duplicate input address");
    }

    /// CMT-003: `parse_explicit_inputs_with_nonces` must reject duplicate
    /// input addresses. Same precondition as `parse_explicit_inputs`; the
    /// nonce field doesn't excuse a collision on the address key.
    #[test]
    fn parse_explicit_inputs_with_nonces_rejects_duplicate_input_address() {
        let dup = PlatformAddressFFI {
            address_type: 0,
            hash: [0xEF; 20],
        };
        let entries = [
            ExplicitInputWithNonceFFI {
                address: dup,
                nonce: 1,
                balance: 1_000_000,
            },
            ExplicitInputWithNonceFFI {
                address: dup,
                nonce: 2,
                balance: 2_000_000,
            },
        ];

        let err = unsafe { parse_explicit_inputs_with_nonces(entries.as_ptr(), entries.len()) }
            .expect_err("duplicate input address must be rejected");
        assert_eq!(err, "Duplicate input address");
    }

    /// The platform-address transfer/withdraw surface accepts P2PKH
    /// (`address_type = 0`) only. P2SH (`address_type = 1`) must be
    /// rejected by the shared `TryFrom` with a P2SH-specific message, and
    /// any other discriminant with the generic invalid-type message —
    /// across all three parse entry points (outputs + both input shapes).
    /// The `TryFrom<PlatformAddress>` direction still emits `1` for P2SH, so
    /// the asymmetry is intentional and pinned here.
    #[test]
    fn try_from_accepts_p2pkh_and_rejects_p2sh_and_unknown() {
        const P2SH_MSG: &str = "platform-address transfers/withdrawals support P2PKH \
                                (address_type 0) only; P2SH (address_type 1) cannot be \
                                signed or spent on this surface";
        const UNKNOWN_MSG: &str = "invalid address_type (platform-address transfers/withdrawals \
                                   accept P2PKH, address_type 0, only)";

        // 0 → P2pkh round-trips.
        let p2pkh = PlatformAddressFFI {
            address_type: 0,
            hash: [0x11; 20],
        };
        assert_eq!(
            PlatformAddress::try_from(p2pkh).expect("address_type 0 must be accepted"),
            PlatformAddress::P2pkh([0x11; 20]),
        );

        // 1 → rejected with the P2SH-specific message.
        let p2sh = PlatformAddressFFI {
            address_type: 1,
            hash: [0x22; 20],
        };
        assert_eq!(
            PlatformAddress::try_from(p2sh).expect_err("address_type 1 (P2SH) must be rejected"),
            P2SH_MSG,
        );

        // Anything else → generic invalid-type message.
        let unknown = PlatformAddressFFI {
            address_type: 2,
            hash: [0x33; 20],
        };
        assert_eq!(
            PlatformAddress::try_from(unknown).expect_err("unknown address_type must be rejected"),
            UNKNOWN_MSG,
        );

        // The `TryFrom<PlatformAddress>` direction still faithfully emits
        // the P2SH discriminant; only the reverse (transfer/withdraw input)
        // path is narrowed.
        assert_eq!(
            PlatformAddressFFI::try_from(PlatformAddress::P2sh([0x44; 20]))
                .expect("P2sh is representable")
                .address_type,
            1,
        );
    }

    #[test]
    fn should_refuse_to_marshal_a_post_quantum_address_and_round_trip_p2pkh_and_p2sh() {
        for address in [
            PlatformAddress::P2pqkh([0x55; 32]),
            PlatformAddress::P2pqsh([0x56; 32]),
        ] {
            assert_eq!(
                PlatformAddressFFI::try_from(address)
                    .expect_err("a 32-byte hash does not fit PlatformAddressFFI"),
                POST_QUANTUM_ADDRESS_NOT_REPRESENTABLE,
            );
        }

        let p2pkh = PlatformAddressFFI::try_from(PlatformAddress::P2pkh([0x66; 20]))
            .expect("P2pkh is representable");
        assert_eq!((p2pkh.address_type, p2pkh.hash), (0, [0x66; 20]));
        assert_eq!(
            PlatformAddress::try_from(p2pkh).expect("P2pkh converts back"),
            PlatformAddress::P2pkh([0x66; 20]),
        );

        let p2sh = PlatformAddressFFI::try_from(PlatformAddress::P2sh([0x77; 20]))
            .expect("P2sh is representable");
        assert_eq!((p2sh.address_type, p2sh.hash), (1, [0x77; 20]));
    }

    /// All three input/output parse helpers funnel through the same
    /// narrowed `TryFrom`, so a P2SH (`address_type = 1`) entry is rejected
    /// with the P2SH-specific diagnostic on every entry point.
    #[test]
    fn parse_helpers_reject_p2sh_address_type() {
        const P2SH_MSG: &str = "platform-address transfers/withdrawals support P2PKH \
                                (address_type 0) only; P2SH (address_type 1) cannot be \
                                signed or spent on this surface";

        let p2sh = PlatformAddressFFI {
            address_type: 1,
            hash: [0xAB; 20],
        };

        let out = [AddressBalanceEntryFFI {
            address: p2sh,
            balance: 1_000_000,
            nonce: 0,
            account_index: 0,
            address_index: 0,
            as_of_height: 0,
        }];
        assert_eq!(
            unsafe { parse_outputs(out.as_ptr(), out.len()) }
                .expect_err("parse_outputs must reject P2SH"),
            P2SH_MSG,
        );

        let inp = [ExplicitInputFFI {
            address: p2sh,
            balance: 1_000_000,
        }];
        assert_eq!(
            unsafe { parse_explicit_inputs(inp.as_ptr(), inp.len()) }
                .expect_err("parse_explicit_inputs must reject P2SH"),
            P2SH_MSG,
        );

        let inp_nonce = [ExplicitInputWithNonceFFI {
            address: p2sh,
            nonce: 1,
            balance: 1_000_000,
        }];
        assert_eq!(
            unsafe { parse_explicit_inputs_with_nonces(inp_nonce.as_ptr(), inp_nonce.len()) }
                .expect_err("parse_explicit_inputs_with_nonces must reject P2SH"),
            P2SH_MSG,
        );
    }

    /// The destination rows' C layout, which the Swift and JNI marshalling
    /// build against (the Swift tests pin the same sizes).
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn should_lay_the_destination_rows_out_for_c() {
        assert_eq!(std::mem::size_of::<PlatformAddressDestinationFFI>(), 16);
        assert_eq!(
            std::mem::size_of::<PlatformAddressDestinationCreditFFI>(),
            24
        );
        assert_eq!(
            std::mem::size_of::<PlatformAddressDestinationFundingFFI>(),
            32
        );
    }

    /// One address of each type, with the length of its storage form.
    fn one_of_each_type() -> [(PlatformAddress, usize); 4] {
        [
            (PlatformAddress::P2pkh([0x11; 20]), 21),
            (PlatformAddress::P2sh([0x22; 20]), 21),
            (PlatformAddress::P2pqkh([0x33; 32]), 33),
            (PlatformAddress::P2pqsh([0x44; 32]), 33),
        ]
    }

    fn destination(bytes: &[u8]) -> PlatformAddressDestinationFFI {
        PlatformAddressDestinationFFI {
            bytes: bytes.as_ptr(),
            len: bytes.len(),
        }
    }

    /// The 21-byte form of a P2PKH or P2SH address and the 33-byte form of a
    /// P2PQKH or P2PQSH address each decode to the address they name: the
    /// destination carries the type byte, so no type is lost or assumed.
    #[test]
    fn should_decode_the_21_and_33_byte_storage_forms_of_every_address_type() {
        for (address, len) in one_of_each_type() {
            let bytes = address.to_bytes();
            assert_eq!(bytes.len(), len, "{address}");
            let decoded = unsafe { destination(&bytes).to_platform_address() }
                .expect("the storage form of an address decodes");
            assert_eq!(decoded, address);
        }
    }

    /// A bech32m address of each type and the destination carry the same
    /// address: its storage form, which a host gets from the address it
    /// parsed, decodes back to it. The bech32m payload itself is not a
    /// destination: its type bytes (`0xb0`, `0x80`, `0x00`, `0xd8`) are not
    /// the storage type bytes, so handing it over by mistake is refused
    /// rather than read as another address. The P2PQKH payload does start
    /// with `0x00`, the P2PKH storage type byte, but it is 33 bytes long, and
    /// the exact decode refuses a P2PKH address of that length.
    #[test]
    fn should_carry_a_bech32m_address_of_every_type_as_its_storage_form() {
        for network in [dashcore::Network::Mainnet, dashcore::Network::Testnet] {
            for (address, _) in one_of_each_type() {
                let text = address.to_bech32m_string(network);
                let parsed = PlatformAddress::from_bech32m_string(&text).expect("bech32m parses");
                let storage = parsed.to_bytes();
                assert_eq!(
                    unsafe { destination(&storage).to_platform_address() },
                    Ok(address),
                    "{text}"
                );
            }
        }

        for (address, _) in one_of_each_type() {
            let payload_type = match address {
                PlatformAddress::P2pkh(_) => PlatformAddress::P2PKH_TYPE,
                PlatformAddress::P2sh(_) => PlatformAddress::P2SH_TYPE,
                PlatformAddress::P2pqkh(_) => PlatformAddress::P2PQKH_TYPE,
                PlatformAddress::P2pqsh(_) => PlatformAddress::P2PQSH_TYPE,
            };
            let mut payload = vec![payload_type];
            payload.extend_from_slice(address.hash());
            let decoded = unsafe { destination(&payload).to_platform_address() };
            assert!(
                decoded.is_err(),
                "the bech32m payload of {address} must not decode as a destination, got {decoded:?}"
            );
        }
    }

    #[test]
    fn should_refuse_a_malformed_destination() {
        let missing = [
            PlatformAddressDestinationFFI {
                bytes: std::ptr::null(),
                len: 21,
            },
            PlatformAddressDestinationFFI {
                bytes: [0u8; 21].as_ptr(),
                len: 0,
            },
        ];
        for d in missing {
            let error = unsafe { d.to_platform_address() }.expect_err("no bytes, no address");
            assert!(error.contains("missing"), "{error}");
        }

        let p2pkh = PlatformAddress::P2pkh([0x11; 20]).to_bytes();
        let p2pqkh = PlatformAddress::P2pqkh([0x33; 32]).to_bytes();
        let mut p2pkh_with_trailing_byte = p2pkh.clone();
        p2pkh_with_trailing_byte.push(0);
        let mut p2pqkh_with_trailing_byte = p2pqkh.clone();
        p2pqkh_with_trailing_byte.push(0);
        let mut p2pkh_type_with_32_byte_hash = vec![0x00];
        p2pkh_type_with_32_byte_hash.extend_from_slice(&[0x11; 32]);
        let mut p2pqkh_type_with_20_byte_hash = vec![0x02];
        p2pqkh_type_with_20_byte_hash.extend_from_slice(&[0x33; 20]);
        let mut unknown_type = vec![0x04];
        unknown_type.extend_from_slice(&[0x55; 32]);

        for (case, bytes) in [
            ("a short P2PKH", &p2pkh[..20]),
            ("a short P2PQKH", &p2pqkh[..32]),
            (
                "a P2PKH with a trailing byte",
                &p2pkh_with_trailing_byte[..],
            ),
            (
                "a P2PQKH with a trailing byte",
                &p2pqkh_with_trailing_byte[..],
            ),
            (
                "the P2PKH type with a 32-byte hash",
                &p2pkh_type_with_32_byte_hash[..],
            ),
            (
                "the P2PQKH type with a 20-byte hash",
                &p2pqkh_type_with_20_byte_hash[..],
            ),
            ("an unknown type byte", &unknown_type[..]),
            ("a lone type byte", &p2pqkh[..1]),
        ] {
            let error = unsafe { destination(bytes).to_platform_address() }
                .expect_err(&format!("{case} must be refused"));
            assert!(
                error.starts_with("invalid platform address"),
                "{case}: {error}"
            );
        }
    }

    /// Typed outputs of mixed lengths parse into the canonical map, a
    /// malformed one is refused with its index, and a duplicate is refused
    /// instead of collapsed, as `parse_outputs` does.
    #[test]
    fn should_parse_typed_credit_destinations_into_the_canonical_map() {
        let storage: Vec<(PlatformAddress, Vec<u8>)> = one_of_each_type()
            .iter()
            .map(|(address, _)| (*address, address.to_bytes()))
            .collect();
        // Listed in reverse, so the map must order them itself.
        let entries: Vec<PlatformAddressDestinationCreditFFI> = storage
            .iter()
            .rev()
            .enumerate()
            .map(|(i, (_, bytes))| PlatformAddressDestinationCreditFFI {
                destination: destination(bytes),
                credits: 100 + i as u64,
            })
            .collect();
        let map =
            unsafe { parse_destination_credits(entries.as_ptr(), entries.len()) }.expect("parse");
        assert_eq!(
            map.keys().copied().collect::<Vec<_>>(),
            storage
                .iter()
                .map(|(address, _)| *address)
                .collect::<Vec<_>>()
        );
        assert_eq!(map[&PlatformAddress::P2pqsh([0x44; 32])], 100);

        let bad = [0x02u8; 21];
        let with_bad = [
            entries[0],
            PlatformAddressDestinationCreditFFI {
                destination: destination(&bad),
                credits: 1,
            },
        ];
        let error = unsafe { parse_destination_credits(with_bad.as_ptr(), with_bad.len()) }
            .expect_err("the second output is malformed");
        assert!(
            error.starts_with("output 1: invalid platform address"),
            "{error}"
        );

        let duplicate = [entries[0], entries[0]];
        assert_eq!(
            unsafe { parse_destination_credits(duplicate.as_ptr(), duplicate.len()) },
            Err("Duplicate output address".to_string())
        );

        assert_eq!(
            unsafe { parse_destination_credits(std::ptr::null(), 1) },
            Err("Null output pointer with non-zero count".to_string())
        );
        assert_eq!(
            unsafe { parse_destination_credits(std::ptr::null(), 0) },
            Ok(BTreeMap::new())
        );
    }

    #[test]
    fn should_parse_typed_funding_destinations_with_the_remainder_as_none() {
        let remainder = PlatformAddress::P2pqkh([0x33; 32]).to_bytes();
        let payee = PlatformAddress::P2pkh([0x11; 20]).to_bytes();
        let entries = [
            PlatformAddressDestinationFundingFFI {
                destination: destination(&remainder),
                has_credits: false,
                // Ignored for the remainder.
                credits: 9,
            },
            PlatformAddressDestinationFundingFFI {
                destination: destination(&payee),
                has_credits: true,
                credits: 700,
            },
        ];
        let map =
            unsafe { parse_destination_fundings(entries.as_ptr(), entries.len()) }.expect("parse");
        assert_eq!(map[&PlatformAddress::P2pqkh([0x33; 32])], None);
        assert_eq!(map[&PlatformAddress::P2pkh([0x11; 20])], Some(700));

        let duplicate = [entries[0], entries[0]];
        assert_eq!(
            unsafe { parse_destination_fundings(duplicate.as_ptr(), duplicate.len()) },
            Err("duplicate platform address in funding request".to_string())
        );
        let short = &remainder[..32];
        let malformed = [PlatformAddressDestinationFundingFFI {
            destination: destination(short),
            has_credits: false,
            credits: 0,
        }];
        let error = unsafe { parse_destination_fundings(malformed.as_ptr(), malformed.len()) }
            .expect_err("a short P2PQKH");
        assert!(
            error.starts_with("recipient 0: invalid platform address"),
            "{error}"
        );
    }

    /// Distinct addresses are accepted and the keys end up in DPP-canonical
    /// (lexicographic) order regardless of the caller's array order.
    #[test]
    fn parse_outputs_yields_lex_order_for_distinct_addresses() {
        // Caller-supplied order is intentionally non-lex (0x22 then 0x11);
        // the BTreeMap return type must canonicalize on the way out.
        let entries = [
            AddressBalanceEntryFFI {
                address: PlatformAddressFFI {
                    address_type: 0,
                    hash: [0x22; 20],
                },
                balance: 2,
                nonce: 0,
                account_index: 0,
                address_index: 0,
                as_of_height: 0,
            },
            AddressBalanceEntryFFI {
                address: PlatformAddressFFI {
                    address_type: 0,
                    hash: [0x11; 20],
                },
                balance: 1,
                nonce: 0,
                account_index: 0,
                address_index: 0,
                as_of_height: 0,
            },
        ];

        let map = unsafe { parse_outputs(entries.as_ptr(), entries.len()) }.expect("parse");
        assert_eq!(map.len(), 2);
        let keys: Vec<_> = map.keys().copied().collect();
        assert_eq!(keys[0], PlatformAddress::P2pkh([0x11; 20]));
        assert_eq!(keys[1], PlatformAddress::P2pkh([0x22; 20]));
    }
}
