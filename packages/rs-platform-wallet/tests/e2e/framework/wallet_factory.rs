//! Test-wallet factory plus the [`SetupGuard`] returned by
//! [`super::setup`]. Every wallet is registered in the persistent
//! registry BEFORE returning to the test body, so a panic between
//! `setup` and `teardown` leaves a recoverable trail for the next
//! startup's sweep.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::harness_persister::HarnessPersister;
use super::platform_pool;
use dpp::address_funds::{AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, Purpose, SecurityLevel};
use dpp::prelude::{AddressNonce, Identifier};
use dpp::version::PlatformVersion;
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::initialization::{
    PlatformPaymentAccountSpec, WalletAccountCreationOptions,
};
use key_wallet::Network;
use platform_wallet::wallet::platform_addresses::InputSelection;
use platform_wallet::{
    PlatformAddressChangeSet, PlatformWallet, PlatformWalletError, PlatformWalletManager,
};
use rand::rngs::OsRng;
use rand::RngCore;

use simple_signer::signer::SimpleSigner;

use super::harness::E2eContext;
use super::registry::{EntryStatus, PersistentTestWalletRegistry, RegistryEntry, WalletSeedHash};
use super::signer::{fresh_identity_keys, FreshIdentityKeys, SeedBackedIdentitySigner};
use super::wait::wait_for_identity_balance;
use super::wait_hub::WaitEventHub;
use super::{make_platform_signer, FrameworkError, FrameworkResult};

/// DIP-17 default PlatformPayment account spec — pinned to
/// `PlatformPaymentAccountSpec` field defaults so a struct-shape change
/// upstream fails to compile here.
const DEFAULT_PLATFORM_PAYMENT_ACCOUNT_SPEC: PlatformPaymentAccountSpec =
    PlatformPaymentAccountSpec {
        account: ChildIndex::ZERO,
        key_class: ChildIndex::ZERO,
    };

pub(super) const DEFAULT_ACCOUNT_INDEX_PUB: u32 =
    DEFAULT_PLATFORM_PAYMENT_ACCOUNT_SPEC.account.get();
pub(super) const DEFAULT_KEY_CLASS_PUB: u32 = DEFAULT_PLATFORM_PAYMENT_ACCOUNT_SPEC.key_class.get();

/// `PlatformPaymentAccountKey` for the default DIP-17 account, derived
/// from the canonical [`PlatformPaymentAccountSpec`] in `key_wallet`.
pub(crate) fn default_platform_payment_account_key() -> PlatformPaymentAccountKey {
    let PlatformPaymentAccountSpec { account, key_class } = PlatformPaymentAccountSpec::default();
    PlatformPaymentAccountKey { account, key_class }
}

/// Per-test wallet handle. Exposes the high-level operations test
/// cases reach for (`next_unused_address`, `transfer`, `balances`,
/// `sync_balances`) without leaking the underlying `PlatformWallet`
/// surface.
pub struct TestWallet {
    seed_bytes: [u8; 64],
    pub(crate) wallet: Arc<PlatformWallet>,
    signer: SimpleSigner,
    /// Cloned from the [`E2eContext`]; backs
    /// [`super::wait::wait_for_balance`].
    wait_hub: Arc<WaitEventHub>,
}

impl std::fmt::Debug for TestWallet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestWallet")
            .field("wallet_id", &hex::encode(self.wallet.wallet_id()))
            .finish_non_exhaustive()
    }
}

impl TestWallet {
    /// Create a fresh-seeded test wallet, register with the
    /// manager, and eagerly initialise its platform-address
    /// provider so `next_unused_address` / `transfer` work
    /// immediately on return.
    ///
    /// The caller passes `seed_bytes` (typically via `OsRng`) so the
    /// registry can persist them BEFORE the wallet is returned —
    /// a crashed test still has a recoverable record.
    pub async fn create(
        manager: &Arc<PlatformWalletManager<HarnessPersister>>,
        seed_bytes: [u8; 64],
        network: Network,
        wait_hub: Arc<WaitEventHub>,
    ) -> FrameworkResult<Self> {
        let wallet = manager
            .create_wallet_from_seed_bytes(
                network,
                &seed_bytes,
                WalletAccountCreationOptions::Default,
                None,
            )
            .await
            .map_err(wallet_err)?;
        // Force the lazy platform-address init now so test code
        // doesn't see a surprise first-use latency hit.
        wallet.platform().initialize().await;
        // QA-002: pre-consume the slot-0 receive address on the
        // default DIP-17 (account=0, key_class=0) account so the test
        // wallet's first `next_unused_address()` returns index 1
        // instead of index 0. The bank pins
        // `BankWallet::primary_receive_address` to slot-0 of the same
        // account/key_class via `derive_platform_address_at_index`,
        // and (when the test seed shares derivation parameters with
        // the bank seed) both wallets resolve that slot to the same
        // P2PKH. When a prior-test cleanup sweep + the current test's
        // `bank.fund_address` both target that hash in the same
        // block, drive-abci's recent-zone feed correctly merges them
        // via `AddToCredits + AddToCredits = saturating_add` —
        // inflating the BLAST sync surface relative to the value the
        // registration call attributes to its own input.
        consume_platform_address_index_zero(&wallet).await?;
        let signer = make_platform_signer(&seed_bytes, network)?;
        Ok(Self {
            seed_bytes,
            wallet,
            signer,
            wait_hub,
        })
    }

    /// Stable wallet id used as the registry key.
    pub fn id(&self) -> WalletSeedHash {
        self.wallet.wallet_id()
    }

    /// 64-byte seed used to derive this wallet (persisted in the
    /// registry so a sweep can reconstruct the wallet).
    pub fn seed_bytes(&self) -> [u8; 64] {
        self.seed_bytes
    }

    /// Underlying `PlatformWallet` — for tests that reach into
    /// identity / token / core APIs.
    pub fn platform_wallet(&self) -> &Arc<PlatformWallet> {
        &self.wallet
    }

    /// Seed-backed address signer used by `transfer`; tests that
    /// broadcast transitions via the SDK directly can pass it in.
    /// Implements `Signer<PlatformAddress>` directly.
    pub fn address_signer(&self) -> &SimpleSigner {
        &self.signer
    }

    /// Process-shared event hub — backs
    /// [`super::wait::wait_for_balance`].
    pub fn wait_hub(&self) -> &Arc<WaitEventHub> {
        &self.wait_hub
    }

    /// Next unused receive address on the wallet's default
    /// platform-payment account. The harness reserves each hand-out (see
    /// [`reserve_next_unused_address`]), so consecutive calls return
    /// distinct addresses; a later sync promotes a funded one to used.
    /// A freshly returned address has balance `0` until funded.
    pub async fn next_unused_address(&self) -> FrameworkResult<PlatformAddress> {
        reserve_next_unused_address(&self.wallet).await
    }

    /// Run a BLAST sync pass and refresh balances for every
    /// tracked address.
    pub async fn sync_balances(&self) -> FrameworkResult<()> {
        self.wallet
            .platform()
            .sync_balances(None)
            .await
            .map(|_| ())
            .map_err(wallet_err)
    }

    /// Snapshot of cached balances per tracked address. Reflects
    /// the last `sync_balances` — call it first if you need a fresh
    /// view.
    pub async fn balances(&self) -> BTreeMap<PlatformAddress, Credits> {
        self.wallet
            .platform()
            .addresses_with_balances()
            .await
            .into_iter()
            .collect()
    }

    /// Total credits across every tracked address.
    pub async fn total_credits(&self) -> Credits {
        self.wallet.platform().total_credits().await
    }

    /// Lock-free Core (Layer-1) confirmed balance in duffs, sourced
    /// from the atomic updated by SPV. Test helper — not
    /// transactionally consistent with the wallet's UTXO set.
    pub fn core_balance_confirmed(&self) -> u64 {
        self.wallet.balance().confirmed()
    }

    /// Sweep `amount` Core duffs from this wallet's BIP-44 account 0
    /// to `target`. Thin wrapper over [`super::bank::core_send`] —
    /// builds, signs, and broadcasts via [`SpvBroadcaster`]. Returns
    /// the broadcast `Txid`.
    ///
    /// Test-only helper: the framework's
    /// [`super::cleanup::teardown_one`] / `sweep_orphans` paths
    /// already drain Core funds through the same `core_send` free
    /// function, so individual tests rarely need this directly. Add
    /// it for cases that explicitly want to broadcast a Core send
    /// from a test wallet without going through teardown.
    pub async fn sweep_core_to(
        &self,
        target: &dashcore::Address,
        amount: u64,
    ) -> FrameworkResult<dashcore::Txid> {
        super::bank::core_send(
            &self.wallet,
            &self.seed_bytes,
            StandardAccountType::BIP44Account,
            target,
            amount,
        )
        .await
        .map(|tx| tx.txid())
    }

    /// Transfer credits to one or more outputs. Auto-selects inputs
    /// from the default account and uses [`default_fee_strategy`]
    /// (reduce output #0). `outputs` maps each recipient address
    /// to its credit amount.
    pub async fn transfer(
        &self,
        outputs: BTreeMap<PlatformAddress, Credits>,
    ) -> FrameworkResult<PlatformAddressChangeSet> {
        self.wallet
            .platform()
            .transfer(
                DEFAULT_ACCOUNT_INDEX_PUB,
                InputSelection::Auto,
                outputs.into_iter().collect(),
                default_fee_strategy(),
                None,
                &self.signer,
            )
            .await
            .map_err(wallet_err)
    }

    /// Like [`Self::transfer`] but with `[DeductFromInput(0)]` — the fee is
    /// drawn from the fee target's *remaining* input balance, so the recipient
    /// receives the exact output amount. PA-3040 drives it to prove the
    /// harness-funded remainder clears Drive's chain-time fee (#3040).
    pub async fn transfer_deduct_from_input(
        &self,
        outputs: BTreeMap<PlatformAddress, Credits>,
    ) -> FrameworkResult<PlatformAddressChangeSet> {
        self.wallet
            .platform()
            .transfer(
                DEFAULT_ACCOUNT_INDEX_PUB,
                InputSelection::Auto,
                outputs.into_iter().collect(),
                bank_fee_strategy(),
                None,
                &self.signer,
            )
            .await
            .map_err(wallet_err)
    }

    /// Like [`Self::transfer`] but with an explicit input list
    /// (`InputSelection::Explicit`). Used by tests that need to
    /// drive the SDK's address-funds path without the wallet's
    /// `auto_select_inputs` step — typically the negative variants
    /// of PA-002 that probe insufficient-funds behaviour on a
    /// caller-chosen input set.
    pub async fn transfer_with_inputs(
        &self,
        outputs: BTreeMap<PlatformAddress, Credits>,
        inputs: BTreeMap<PlatformAddress, Credits>,
    ) -> FrameworkResult<PlatformAddressChangeSet> {
        self.wallet
            .platform()
            .transfer(
                DEFAULT_ACCOUNT_INDEX_PUB,
                InputSelection::Explicit(inputs),
                outputs.into_iter().collect(),
                default_fee_strategy(),
                None,
                &self.signer,
            )
            .await
            .map_err(wallet_err)
    }

    /// Like [`Self::transfer_with_inputs`] but additionally returns
    /// the canonical bytes of an `AddressFundsTransferTransition`
    /// built with the same inputs / outputs / fee strategy.
    ///
    /// Used by replay-safety tests (PA-006): re-submit the captured
    /// bytes via `sdk.broadcast_state_transition` and assert the
    /// platform rejects the duplicate. The captured bytes are taken
    /// from a sibling build (separate nonce fetch, separate signing
    /// pass) — they are NOT byte-equal to the broadcast transition
    /// because ECDSA signing is non-deterministic (no RFC 6979 enforced
    /// here). Both transitions share identical address nonces: the
    /// sibling capture never broadcasts, so on-chain state between the
    /// two builds is unchanged. For PA-006 this means re-broadcast is
    /// rejected on nonce-duplicate detection (not content-hash duplicate
    /// detection); assertions should target the nonce-duplicate
    /// rejection reason, or capture bytes from the production submission
    /// so the replayed transition shares both nonce and signature.
    ///
    /// The caller's `inputs` map supplies the **set of input addresses**;
    /// per-address amounts are recomputed by [`balance_explicit_inputs`]
    /// so that `Σ inputs == Σ outputs` (the protocol's strict balance
    /// check on `AddressFundsTransferTransition`). With
    /// `[ReduceOutput(0)]`, the chain-time fee is taken from output 0
    /// at execution; the encoded transition itself must still balance
    /// pre-fee. Callers may pass `address.balance` as a placeholder —
    /// it is only used as a relative weight when distributing across
    /// multiple input addresses.
    pub async fn transfer_capturing_st_bytes(
        &self,
        outputs: BTreeMap<PlatformAddress, Credits>,
        inputs: BTreeMap<PlatformAddress, Credits>,
    ) -> FrameworkResult<(PlatformAddressChangeSet, Vec<u8>)> {
        use dash_sdk::platform::transition::fetch_inputs_with_nonce;
        use dpp::serialization::PlatformSerializable;
        use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
        use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;

        let platform_version = self.wallet.sdk().version();
        let balanced_inputs = balance_explicit_inputs(&inputs, &outputs, platform_version)?;

        // Sibling build for byte capture. Fetches on-chain nonces and
        // bumps them, then signs + serializes. The transition is NEVER
        // broadcast — `transfer_with_inputs` below does its own nonce
        // fetch + sign + broadcast.
        let inputs_with_nonce = fetch_inputs_with_nonce(self.wallet.sdk(), &balanced_inputs)
            .await
            .map_err(|err| FrameworkError::Wallet(format!("nonce fetch: {err}")))?;
        let inputs_with_nonce = bump_input_nonces(inputs_with_nonce);

        let st = AddressFundsTransferTransition::try_from_inputs_with_signer(
            inputs_with_nonce,
            outputs.clone(),
            default_fee_strategy(),
            &self.signer,
            Default::default(),
            platform_version,
        )
        .await
        .map_err(|err| FrameworkError::Wallet(format!("st build: {err}")))?;
        let bytes = PlatformSerializable::serialize_to_bytes(&st)
            .map_err(|err| FrameworkError::Wallet(format!("st serialize: {err}")))?;

        // Production transfer with the same explicit inputs. Wallet
        // caches + chain state advance per the canonical path.
        let cs = self.transfer_with_inputs(outputs, balanced_inputs).await?;
        Ok((cs, bytes))
    }

    /// Like [`Self::transfer_capturing_st_bytes`] but does NOT
    /// broadcast a parallel production transition. Returns just the
    /// canonical signed bytes of an `AddressFundsTransferTransition`
    /// built against the supplied inputs / outputs.
    ///
    /// Used by PA-006b (concurrent identical broadcasts): the
    /// captured bytes carry a fresh on-chain nonce (no prior
    /// production build has consumed it), so two `tokio::spawn`
    /// tasks each calling `state_transition.broadcast(sdk, None)`
    /// race for one slot.
    pub async fn build_transfer_st_bytes(
        &self,
        outputs: BTreeMap<PlatformAddress, Credits>,
        inputs: BTreeMap<PlatformAddress, Credits>,
    ) -> FrameworkResult<Vec<u8>> {
        use dash_sdk::platform::transition::fetch_inputs_with_nonce;
        use dpp::serialization::PlatformSerializable;
        use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
        use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;

        let platform_version = self.wallet.sdk().version();
        let balanced_inputs = balance_explicit_inputs(&inputs, &outputs, platform_version)?;

        let inputs_with_nonce = fetch_inputs_with_nonce(self.wallet.sdk(), &balanced_inputs)
            .await
            .map_err(|err| FrameworkError::Wallet(format!("nonce fetch: {err}")))?;
        let inputs_with_nonce = bump_input_nonces(inputs_with_nonce);

        let st = AddressFundsTransferTransition::try_from_inputs_with_signer(
            inputs_with_nonce,
            outputs,
            default_fee_strategy(),
            &self.signer,
            Default::default(),
            platform_version,
        )
        .await
        .map_err(|err| FrameworkError::Wallet(format!("st build: {err}")))?;
        PlatformSerializable::serialize_to_bytes(&st)
            .map_err(|err| FrameworkError::Wallet(format!("st serialize: {err}")))
    }

    /// Network the wallet operates against. Mirrors `wallet.sdk().network`.
    fn network(&self) -> Network {
        self.wallet.sdk().network
    }

    /// Price the registration of identity `identity_index` with `funding`
    /// before its funding address is funded: the keys the base wallet
    /// gives a new identity at the network's protocol version
    /// ([`fresh_identity_keys`]: classical below 16, post-quantum from
    /// 16) and the credits that also clear the create's fee, which the
    /// network charges to the address's residual
    /// ([`super::signer::FreshIdentityKeys::address_registration_fee`]).
    pub async fn prepare_identity_registration(
        &self,
        funding: Credits,
        identity_index: u32,
    ) -> FrameworkResult<IdentityRegistration> {
        let keys = fresh_identity_keys(self.wallet.sdk(), &self.seed_bytes, identity_index).await?;
        let credits = funding.saturating_add(keys.address_registration_fee()?);
        Ok(IdentityRegistration {
            identity_index,
            funding,
            keys,
            credits,
        })
    }

    /// Register a new identity, funded entirely from this wallet's
    /// platform-address balances.
    ///
    /// The helper:
    /// 1. Accepts a caller-provided `funding_address` (the caller is
    ///    responsible for funding it with `registration.credits` —
    ///    typically via `bank.fund_address` +
    ///    [`super::wait::wait_for_balance`] before this call). No
    ///    balance pre-check is performed; passing an under-funded
    ///    address surfaces as a registration failure downstream rather
    ///    than a clear error here.
    /// 2. Refuses the registration when the network's protocol version
    ///    is no longer the one `registration` was priced at, since its
    ///    keys and fee would no longer be the network's. Otherwise it
    ///    submits `registration.keys` and picks the four roles the
    ///    tests sign with by purpose and security level: MASTER, HIGH,
    ///    TRANSFER (DPP requires it for credit transfers; without it
    ///    id_003 / id_005 / id-sweep fail with "no transfer public key")
    ///    and CRITICAL auth (DPP's `TokenBaseTransition` accepts ONLY
    ///    `SecurityLevel::CRITICAL` for token-batch transitions).
    /// 3. Builds a placeholder [`Identity`] carrying every key of the
    ///    set.
    /// 4. Calls
    ///    [`IdentityWallet::register_from_addresses`](platform_wallet::wallet::identity::IdentityWallet::register_from_addresses)
    ///    with the funding map `{addr_1 → funding}`.
    /// 5. Waits up to [`DEFAULT_IDENTITY_VISIBILITY_TIMEOUT`] for
    ///    the on-chain balance to reach the post-registration
    ///    threshold.
    pub async fn register_identity_from_addresses(
        &self,
        funding_address: PlatformAddress,
        registration: &IdentityRegistration,
    ) -> FrameworkResult<RegisteredIdentity> {
        let IdentityRegistration {
            identity_index,
            funding,
            keys: ref fresh,
            ..
        } = *registration;
        let network_version = self
            .wallet
            .sdk()
            .network_protocol_version_now()
            .await
            .map_err(|err| {
                FrameworkError::Wallet(format!("the network's protocol version: {err}"))
            })?;
        if network_version != fresh.network_version {
            return Err(FrameworkError::Wallet(format!(
                "the network moved from protocol version {} to {network_version} after identity \
                 index {identity_index} was priced for registration: prepare and fund it again",
                fresh.network_version
            )));
        }
        let network = self.network();
        let identity_signer = Arc::new(SeedBackedIdentitySigner::new(
            &self.seed_bytes,
            network,
            identity_index,
        )?);

        let master_key = fresh.role(Purpose::AUTHENTICATION, SecurityLevel::MASTER)?;
        let high_key = fresh.role(Purpose::AUTHENTICATION, SecurityLevel::HIGH)?;
        let transfer_key = fresh.role(Purpose::TRANSFER, SecurityLevel::CRITICAL)?;
        let critical_key = fresh.role(Purpose::AUTHENTICATION, SecurityLevel::CRITICAL)?;

        // Build the placeholder identity. `id` is recomputed from
        // the input-address map by the SDK at submit time; we set
        // it to `Identifier::default()` per the wallet API contract.
        let placeholder = Identity::V0(IdentityV0 {
            id: Identifier::default(),
            public_keys: fresh.keys.clone(),
            balance: 0,
            revision: 0,
        });

        let inputs: BTreeMap<PlatformAddress, Credits> =
            std::iter::once((funding_address, funding)).collect();

        let (registered, _address_infos, _) = self
            .wallet
            .identity()
            .register_from_addresses(
                &placeholder,
                inputs,
                None,
                identity_index,
                identity_signer.as_ref(),
                &self.signer,
                None,
            )
            .await
            .map_err(wallet_err)?;

        // The chain takes the registration fee from the funding
        // address's residual, so the identity is credited `funding`;
        // `funding / 2` gives a deterministic "the identity exists and
        // has been credited" assertion without hard-coding a fee.
        wait_for_identity_balance(
            self.wallet.sdk(),
            registered.id(),
            funding / 2,
            DEFAULT_IDENTITY_VISIBILITY_TIMEOUT,
        )
        .await?;

        Ok(RegisteredIdentity {
            id: registered.id(),
            master_key,
            high_key,
            transfer_key,
            critical_key,
            signer: identity_signer,
            identity_index,
            funding,
        })
    }
}

/// Default fee strategy: reduce output #0 by the fee amount.
pub(crate) fn default_fee_strategy() -> AddressFundsFeeStrategy {
    vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]
}

/// Increment each fetched on-chain nonce by one before building a
/// transition. `fetch_inputs_with_nonce` returns the *current* nonces;
/// the SDK's own `nonce_inc` is crate-private, so the byte-capture
/// helpers apply the same +1 here.
fn bump_input_nonces(
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
) -> BTreeMap<PlatformAddress, (AddressNonce, Credits)> {
    inputs
        .into_iter()
        .map(|(address, (nonce, credits))| (address, (nonce + 1, credits)))
        .collect()
}

/// Bank-funding fee strategy: deduct fee from input #0 so the
/// recipient receives the **exact** requested amount.
///
/// Used by [`super::bank::BankWallet::fund_address`] so
/// downstream calls — e.g. `register_identity_from_addresses(
/// {addr: N}, ...)` — don't have to compensate for fee
/// deduction at the recipient.
///
/// Tests that need the alternative `ReduceOutput(0)` semantics
/// (e.g. PA-002b verifying `Σ outputs + fee == input balance`)
/// should call [`default_fee_strategy`] explicitly.
pub(crate) fn bank_fee_strategy() -> AddressFundsFeeStrategy {
    vec![AddressFundsFeeStrategyStep::DeductFromInput(0)]
}

/// Rebalance an explicit-input map so its sum equals `Σ outputs`.
///
/// `AddressFundsTransferTransition` validation rejects with
/// `InputOutputBalanceMismatchError` unless the encoded transition
/// satisfies `Σ inputs == Σ outputs`. With `[ReduceOutput(0)]` (the
/// harness default) the chain-time fee is taken from output 0 at
/// execution; the transition payload must still balance pre-fee.
///
/// Caller-supplied per-address values act as relative weights — a
/// single-input map is assigned the full output sum; multi-input
/// maps split the output sum proportionally with any rounding
/// remainder absorbed by the lex-smallest entry. Each share is held
/// at or above `min_input_amount` (the protocol's per-input floor) by
/// pulling the deficit from the donor with the largest share that
/// still has headroom.
fn balance_explicit_inputs(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    platform_version: &PlatformVersion,
) -> FrameworkResult<BTreeMap<PlatformAddress, Credits>> {
    if inputs.is_empty() {
        return Err(FrameworkError::Wallet(
            "transfer_capturing_st_bytes requires at least one input address".into(),
        ));
    }
    let total_output: Credits = outputs.values().copied().sum();
    let min_input = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;
    if total_output < min_input {
        return Err(FrameworkError::Wallet(format!(
            "Σ outputs {total_output} < min_input_amount {min_input}: cannot \
             build a balanced explicit-input map"
        )));
    }

    // Single input: assign the full output sum directly. This is the
    // PA-006 / PA-006b shape and the path that matters in practice.
    if inputs.len() == 1 {
        let addr = *inputs.keys().next().expect("len == 1");
        let mut out = BTreeMap::new();
        out.insert(addr, total_output);
        return Ok(out);
    }

    // Multi-input: weight by caller values. Zero-sum weights collapse
    // to equal share to avoid div-by-zero.
    let weight_total: u128 = inputs.values().map(|w| *w as u128).sum();
    let n = inputs.len() as u128;
    let mut shares: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    let mut assigned: u128 = 0;
    for (addr, weight) in inputs {
        let share = ((total_output as u128) * (*weight as u128))
            .checked_div(weight_total)
            .unwrap_or((total_output as u128) / n);
        shares.insert(*addr, share as Credits);
        assigned += share;
    }
    // Lex-smallest entry absorbs the rounding remainder so Σ matches.
    let remainder = (total_output as u128).saturating_sub(assigned) as Credits;
    if remainder > 0 {
        if let Some((_, slot)) = shares.iter_mut().next() {
            *slot = slot.saturating_add(remainder);
        }
    }

    // Lift any sub-floor share by pulling the deficit from the largest
    // peer that retains ≥ min_input after the donation.
    let needs_lift: Vec<(PlatformAddress, Credits)> = shares
        .iter()
        .filter(|(_, v)| **v < min_input)
        .map(|(a, v)| (*a, *v))
        .collect();
    for (addr, share) in needs_lift {
        let deficit = min_input - share;
        let donor = shares
            .iter()
            .filter(|(a, v)| **a != addr && **v >= min_input.saturating_add(deficit))
            .max_by_key(|(_, v)| **v)
            .map(|(a, _)| *a);
        let Some(donor) = donor else {
            return Err(FrameworkError::Wallet(format!(
                "cannot satisfy min_input_amount {min_input} on {n} inputs with \
                 Σ outputs {total_output}; no donor with sufficient headroom"
            )));
        };
        if let Some(slot) = shares.get_mut(&donor) {
            *slot -= deficit;
        }
        if let Some(slot) = shares.get_mut(&addr) {
            *slot += deficit;
        }
    }

    debug_assert_eq!(
        shares.values().copied().sum::<Credits>(),
        total_output,
        "balanced inputs must sum to Σ outputs"
    );
    Ok(shares)
}

/// Default timeout for [`TestWallet::register_identity_from_addresses`]
/// to observe the new identity on chain.
const DEFAULT_IDENTITY_VISIBILITY_TIMEOUT: Duration = Duration::from_secs(30);

/// Hard cap on the per-test [`SetupGuard::Drop`] sweep (QA-V28-402).
/// Prior to this, a `std::thread::spawn(...).join()` could block the
/// dropping (often panicking) test thread indefinitely when the freshly
/// built sweep runtime contended with the main test runtime for shared
/// async locks (funding mutex / SPV runtime). At `--test-threads=8`
/// every thread parked in `futex_wait_queue`, requiring SIGKILL. The
/// timeout fires inside the sweep's tokio runtime — tokio's mutexes and
/// the timer driver are futures-aware, so even when the sweep future is
/// pending on a contended lock the timer still resolves and surfaces
/// `Elapsed`. The dropped sweep registers as a best-effort failure;
/// next-run [`super::cleanup::sweep_orphans`] retries.
const DROP_SWEEP_TIMEOUT: Duration = Duration::from_secs(20);

/// An identity registration priced before its funding address is funded
/// ([`TestWallet::prepare_identity_registration`]).
#[derive(Clone, Debug)]
pub struct IdentityRegistration {
    /// The DIP-9 identity index the keys are derived at.
    pub identity_index: u32,
    /// Credits the identity is created with.
    pub funding: Credits,
    /// The keys the registration submits, picked at the network's
    /// protocol version when it was priced.
    pub keys: FreshIdentityKeys,
    /// Credits to fund the address with: `funding` plus the create's
    /// estimated fee for [`Self::keys`].
    pub credits: Credits,
}

/// A registered identity returned by
/// [`TestWallet::register_identity_from_addresses`].
///
/// Bundles the on-chain identifier with the four placeholder keys
/// (MASTER + HIGH + TRANSFER + CRITICAL auth) and the seed-backed
/// identity signer so callers can drive identity-side state
/// transitions (top-up, transfer, DPNS register, token mint/burn/...)
/// without re-deriving anything.
pub struct RegisteredIdentity {
    /// On-chain identity identifier.
    pub id: Identifier,
    /// MASTER auth key. Required for
    /// identity-mutation transitions (e.g. `IdentityUpdate`).
    pub master_key: IdentityPublicKey,
    /// HIGH auth key. Used for `DataContractCreate`
    /// (CRITICAL or HIGH accepted) and most credit-balance state
    /// transitions.
    pub high_key: IdentityPublicKey,
    /// TRANSFER + CRITICAL key. Required by DPP
    /// for `IdentityCreditTransferTransition` — see rs-dpp
    /// `identity_credit_transfer_transition/v0/v0_methods.rs:63-83`.
    pub transfer_key: IdentityPublicKey,
    /// AUTHENTICATION + CRITICAL key. Required for
    /// every token-batch state transition (mint, burn, transfer,
    /// freeze, unfreeze, destroy_frozen, pause, resume, set_price,
    /// purchase, update_config). DPP's `TokenBaseTransition`
    /// `security_level_requirement` returns only
    /// `SecurityLevel::CRITICAL`; signing with HIGH yields
    /// `InvalidSignaturePublicKeySecurityLevelError` at chain
    /// validation.
    pub critical_key: IdentityPublicKey,
    /// `Arc`-shared signer pre-derived for this identity's DIP-9 slot.
    /// `Arc` lets callers hand the same signer to multiple state-transition
    /// builders without re-creating the key cache.
    pub signer: Arc<SeedBackedIdentitySigner>,
    /// DIP-9 identity index used during registration.
    pub identity_index: u32,
    /// Pre-fee credits that funded the identity at `register_from_addresses`.
    pub funding: Credits,
}

impl std::fmt::Debug for RegisteredIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredIdentity")
            .field("id", &self.id)
            .field("identity_index", &self.identity_index)
            .field("funding", &self.funding)
            .finish_non_exhaustive()
    }
}

/// Generate a fresh 64-byte seed plus its hex encoding for the
/// registry. Single source so signer + registry stay in sync.
pub fn fresh_seed() -> ([u8; 64], String) {
    let mut seed = [0u8; 64];
    OsRng.fill_bytes(&mut seed);
    let hex = hex::encode(seed);
    (seed, hex)
}

/// Build a registry entry for a fresh seed. Insert it BEFORE
/// handing the wallet to the test body so a panic between insert
/// and teardown leaves a recoverable trail.
pub fn registry_entry_from_seed(seed: &[u8; 64], note: Option<String>) -> RegistryEntry {
    RegistryEntry {
        seed_hex: hex::encode(seed),
        created_at: SystemTime::now(),
        status: EntryStatus::Active,
        note,
        core_outstanding: Vec::new(),
    }
}

/// Guard returned by [`super::setup`].
///
/// Tests SHOULD call [`SetupGuard::teardown`] explicitly once
/// they're done. The [`Drop`] impl runs a best-effort async sweep
/// for guards that were dropped without an explicit teardown — fires
/// on test success, normal completion, AND panic-unwind (V27-004).
/// Process abort / SIGKILL is unrecoverable; bootstrap
/// [`super::cleanup::sweep_orphans`] covers that on the next run.
///
/// In addition, every drop atomically decrements
/// [`E2eContext::active_guards`] (regardless of teardown path); the
/// guard whose decrement observes a previous value of `1` fires an
/// end-of-suite [`super::cleanup::sweep_orphans`] pass so any dust /
/// retained-`Failed` entries surfaced by per-test sweeps get one final
/// retry without waiting for the next process startup.
pub struct SetupGuard {
    /// Process-shared context (`&'static` — `E2eContext::init`
    /// returns a singleton).
    pub ctx: &'static E2eContext,
    /// Fresh-seed test wallet, already registered for cleanup.
    pub test_wallet: TestWallet,
    /// Set to `true` by a successful [`SetupGuard::teardown`] so
    /// [`Drop`] skips the per-test sweep (the explicit call already
    /// did it). The end-of-suite counter decrement still fires.
    pub(crate) teardown_called: bool,
    /// Test label derived from the call site's source file at setup
    /// time (e.g. `"pa_008_concurrent_funding"`). Stored so that
    /// [`SetupGuard::teardown`] and the [`Drop`] sweep can attribute
    /// platform-credit recoveries to the originating test in the
    /// [`super::funding_ledger`] per-test table. Empty string when
    /// no label could be derived (framework-internal call).
    pub(crate) label: String,
}

impl SetupGuard {
    /// Construct a freshly-set-up guard and atomically register it
    /// with [`E2eContext::active_guards`].
    ///
    /// `label` is the per-test attribution label derived from the
    /// calling test's source file; pass an empty string when no label
    /// is available. It is stored for use in [`Self::teardown`] and
    /// the [`Drop`] sweep so recoveries are attributed to the correct
    /// test in the [`super::funding_ledger`] per-test table.
    ///
    /// Increment fires AFTER the struct is fully constructed so a
    /// panic earlier in `setup` (registry insert, wallet build,
    /// etc.) doesn't leak a counter slot — symmetric with the
    /// unconditional decrement in [`Drop`]. (V27-004)
    pub(crate) fn new(ctx: &'static E2eContext, test_wallet: TestWallet, label: String) -> Self {
        let guard = Self {
            ctx,
            test_wallet,
            teardown_called: false,
            label,
        };
        ctx.active_guards
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        guard
    }

    /// Sweep the test wallet's funds back to the bank and remove
    /// its registry entry.
    ///
    /// Best-effort: a transient sync / transfer failure retains the
    /// registry entry, so the next process startup retries via
    /// [`super::cleanup::sweep_orphans`].
    ///
    /// The sweep runs inside a [`super::funding_ledger::CURRENT_TEST_LABEL`]
    /// scope keyed to this guard's label so that recovered credits
    /// are attributed to the originating test in the per-test funding
    /// table.
    pub async fn teardown(mut self) -> FrameworkResult<super::cleanup::SweepReport> {
        let label = self.label.clone();
        let result = super::funding_ledger::maybe_with_test_label(
            Some(label).filter(|l| !l.is_empty()),
            super::cleanup::teardown_one(
                self.ctx.manager(),
                self.ctx.bank(),
                self.ctx.bank_identity(),
                self.ctx.registry(),
                &self.test_wallet,
            ),
        )
        .await;
        if result.is_ok() {
            self.teardown_called = true;
        }

        // Universal shielded-registry bound: drop this wallet from the
        // process-shared coordinator so its SubwalletIds don't linger and
        // tax every later case's per-batch trial-decrypt. Idempotent and a
        // no-op for non-shielded cases (the shared coordinator was never
        // built) and for cases that already swept-and-unregistered.
        #[cfg(feature = "shielded")]
        super::shielded::unregister_shared_coordinator(self.test_wallet.id()).await;

        // Post-sweep Core top-up: the sweep just returned this test's
        // funds to the bank, so this is the cheapest point to refill
        // Layer-1 for the next pass. Below-threshold-guarded inside the
        // helper — a no-op when the bank is already funded. Best-effort:
        // a teardown is never failed by a refill hiccup.
        match super::bank_rebalance::refill_core_from_platform_if_below_threshold(
            self.ctx.bank(),
            self.ctx.bank_identity(),
            self.ctx.config.core_refill_threshold_duff,
            self.ctx.config.core_refill_target_duff,
            self.ctx.config.min_bank_credits,
        )
        .await
        {
            Ok(0) => {}
            Ok(refilled_duff) => tracing::info!(
                target: "platform_wallet::e2e::wallet_factory",
                refilled_duff,
                "teardown: bank Core refill issued from Platform address pool"
            ),
            Err(err) => tracing::warn!(
                target: "platform_wallet::e2e::wallet_factory",
                error = %err,
                "teardown: bank Core refill failed; continuing"
            ),
        }

        result
    }
}

impl Drop for SetupGuard {
    fn drop(&mut self) {
        // Per-test sweep — only when the test body didn't run
        // [`SetupGuard::teardown`] itself (panic-unwind path, or a
        // test that simply forgot).
        //
        // The async sweep is driven by [`drop_sweep_one`], which
        // spawns a dedicated OS thread + fresh current-thread tokio
        // runtime. This sidesteps two problems at once: (a) many e2e
        // tests run under `tokio_shared_rt::test(shared)`'s default
        // current-thread flavor where `tokio::task::block_in_place`
        // panics, and (b) rust-lang/rust#100013 prevents the inferred
        // sweep future from satisfying `Send + 'static` even though
        // every captured type is `Sync`. See `drop_sweep_one`'s
        // module-level docs for the full reasoning.
        //
        // The bridge is wrapped in [`std::panic::catch_unwind`] with
        // [`AssertUnwindSafe`]: a panic inside the sweep WHILE we're
        // already unwinding (e.g. `Drop` fired by a panicking test)
        // would otherwise abort the process. `AssertUnwindSafe` is
        // correct here — sweep failures only log; the
        // partially-modified state (registry, manager) is already
        // designed to tolerate next-run retry.
        if !self.teardown_called {
            let wallet_id = self.test_wallet.id();
            let ctx: &'static E2eContext = self.ctx;
            let test_wallet_ptr: *const TestWallet = &self.test_wallet;
            let test_wallet_addr = test_wallet_ptr as usize;
            let label = self.label.clone();
            let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                drop_sweep_one(ctx, test_wallet_addr, label)
            }));
            match unwind {
                Ok(Ok(())) => tracing::debug!(
                    target: "platform_wallet::e2e::wallet_factory",
                    wallet_id = %hex::encode(wallet_id),
                    "SetupGuard::Drop: per-test sweep completed"
                ),
                Ok(Err(err)) => tracing::warn!(
                    target: "platform_wallet::e2e::wallet_factory",
                    wallet_id = %hex::encode(wallet_id),
                    error = %err,
                    "SetupGuard::Drop: per-test sweep returned error; registry \
                     entry retained for next-run sweep_orphans"
                ),
                Err(_) => tracing::error!(
                    target: "platform_wallet::e2e::wallet_factory",
                    wallet_id = %hex::encode(wallet_id),
                    "SetupGuard::Drop: per-test sweep panicked; suppressed via \
                     catch_unwind to avoid double-panic abort. Registry entry \
                     retained for next-run sweep_orphans"
                ),
            }
        }

        // Counter decrement runs unconditionally — including the
        // explicit-teardown path — so the last in-flight guard always
        // fires the end-of-suite sweep. `fetch_sub(AcqRel)` returns
        // the *previous* value atomically: exactly one thread observes
        // `prev == 1`, so the end-of-suite sweep fires exactly once.
        // Same `catch_unwind` wrapping as above — see that block's
        // rationale.
        let prev = self
            .ctx
            .active_guards
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        if prev == 1 {
            let ctx: &'static E2eContext = self.ctx;
            tracing::info!(
                target: "platform_wallet::e2e::wallet_factory",
                "last SetupGuard dropped — firing end-of-suite sweep_orphans"
            );
            let unwind =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop_sweep_orphans(ctx)));
            match unwind {
                Ok(Ok(n)) => tracing::info!(
                    target: "platform_wallet::e2e::wallet_factory",
                    swept = n,
                    "end-of-suite sweep_orphans completed"
                ),
                Ok(Err(err)) => tracing::warn!(
                    target: "platform_wallet::e2e::wallet_factory",
                    error = %err,
                    "end-of-suite sweep_orphans returned error"
                ),
                Err(_) => tracing::error!(
                    target: "platform_wallet::e2e::wallet_factory",
                    "end-of-suite sweep_orphans panicked; suppressed via \
                     catch_unwind to avoid double-panic abort"
                ),
            }

            // End-of-suite funding ledger report. Best-effort:
            // a panic inside print_report must not re-panic an
            // already-unwinding Drop.
            let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                super::funding_ledger::print_report,
            ));
            if unwind.is_err() {
                tracing::error!(
                    target: "platform_wallet::e2e::wallet_factory",
                    "funding ledger report panicked; suppressed via catch_unwind"
                );
            }

            // Now that the final sweep has landed, stop the
            // identity-state auto-sync gracefully so the run-loop's
            // cancellation branch fires and the "loop exiting" debug
            // log lands in the trace. Without this the JoinHandle is
            // dropped at process exit and the loop never observes its
            // own teardown — operators reading suite traces lose the
            // shutdown breadcrumb. (#353)
            let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                drop_shutdown_identity_sync(ctx)
            }));
            if let Err(_panic) = unwind {
                tracing::error!(
                    target: "platform_wallet::e2e::wallet_factory",
                    "end-of-suite identity-sync shutdown panicked; suppressed via \
                     catch_unwind to avoid double-panic abort"
                );
            }
        }
    }
}

/// `PlatformWalletError` → framework error envelope.
fn wallet_err(err: PlatformWalletError) -> FrameworkError {
    FrameworkError::Wallet(err.to_string())
}

/// Synchronous bridge for the [`SetupGuard::Drop`] per-test sweep.
///
/// Spawns a dedicated OS thread, builds a fresh current-thread tokio
/// runtime there, and `block_on`s [`super::cleanup::teardown_one`]
/// wrapped in [`tokio::time::timeout`] (cap [`DROP_SWEEP_TIMEOUT`]).
/// Joins the thread before returning so the dropping thread's stack
/// (which owns `*test_wallet`) outlives the sweep.
///
/// Why a hand-rolled thread instead of [`dash_async::block_on`]:
/// `block_on` requires the future to be `Send + 'static` (so it can
/// hand it to either `tokio::task::spawn` on a multi-thread runtime
/// or to a freshly-spawned worker thread). The future returned by
/// `teardown_one` borrows `&PlatformWalletManager`, `&SimpleSigner`,
/// etc. through a chain of accessors, and rust-lang/rust#100013
/// ("implementation of `Send` is not general enough") prevents the
/// auto-trait analysis from concluding `Send` even though every
/// underlying type is `Sync`. Driving the future from a fresh
/// current-thread runtime side-steps the `Send` requirement entirely
/// — the future never crosses a thread boundary; only the
/// inputs (a `&'static E2eContext` reference and a `usize` address)
/// do, and both are trivially `Send`.
///
/// Why the timeout (QA-V28-402): the fresh runtime contends with the
/// main test runtime for shared async locks (funding mutex, SPV
/// runtime, manager state). When the dropping thread is the panicking
/// one, the main runtime can't make forward progress on its in-flight
/// holders while it sits in `join()` — every test thread parks in
/// `futex_wait_queue`. The timeout aborts the sweep future deterministically
/// so `join()` always returns, and an unswept wallet falls through to
/// next-run [`super::cleanup::sweep_orphans`].
///
/// `test_wallet_addr` is `&self.test_wallet as *const TestWallet`
/// round-tripped through `usize` so it can cross the
/// `std::thread::spawn` `Send + 'static` boundary. Dereferenced
/// exactly once on the worker thread; the dropping thread is blocked
/// in `join()` for the duration so the wallet cannot move.
fn drop_sweep_one(
    ctx: &'static E2eContext,
    test_wallet_addr: usize,
    label: String,
) -> FrameworkResult<()> {
    let join = std::thread::spawn(move || -> FrameworkResult<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| FrameworkError::Cleanup(format!("drop sweep runtime: {e}")))?;
        rt.block_on(async move {
            // SAFETY: the dropping thread that called this helper is
            // blocked in `join()` for the entire body, so the
            // `TestWallet` at `test_wallet_addr` (owned by the
            // dropping `SetupGuard` on that thread's stack) is alive
            // and stationary throughout.
            let test_wallet: &TestWallet = unsafe { &*(test_wallet_addr as *const TestWallet) };
            let sweep = tokio::time::timeout(
                DROP_SWEEP_TIMEOUT,
                super::cleanup::teardown_one(
                    ctx.manager(),
                    ctx.bank(),
                    ctx.bank_identity(),
                    ctx.registry(),
                    test_wallet,
                ),
            );
            // Attribute the sweep recovery to the originating test so
            // the per-test funding table captures both sides
            // (requested on setup, recovered on teardown/drop).
            let label_opt = Some(label).filter(|l| !l.is_empty());
            match super::funding_ledger::maybe_with_test_label(label_opt, sweep).await {
                Ok(result) => result.map(|_| ()),
                Err(_) => Err(FrameworkError::Cleanup(format!(
                    "drop sweep timed out after {:?}; registry entry retained \
                     for next-run sweep_orphans",
                    DROP_SWEEP_TIMEOUT
                ))),
            }
        })
    });
    match join.join() {
        Ok(result) => result,
        Err(_) => Err(FrameworkError::Cleanup(
            "drop sweep worker thread panicked".into(),
        )),
    }
}

/// Synchronous bridge for the end-of-suite [`super::cleanup::sweep_orphans`]
/// pass. Same rationale as [`drop_sweep_one`] — fresh current-thread
/// runtime on a dedicated OS thread sidesteps rust-lang/rust#100013, and
/// [`DROP_SWEEP_TIMEOUT`] caps the in-runtime sweep so a contended lock
/// can never wedge `join()` (QA-V28-402).
fn drop_sweep_orphans(ctx: &'static E2eContext) -> FrameworkResult<usize> {
    let join = std::thread::spawn(move || -> FrameworkResult<usize> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| FrameworkError::Cleanup(format!("drop sweep_orphans runtime: {e}")))?;
        rt.block_on(async move {
            let network = ctx.bank().network();
            match tokio::time::timeout(
                DROP_SWEEP_TIMEOUT,
                super::cleanup::sweep_orphans(
                    ctx.manager(),
                    ctx.bank(),
                    ctx.bank_identity(),
                    ctx.registry(),
                    network,
                ),
            )
            .await
            {
                Ok(result) => result,
                Err(_) => Err(FrameworkError::Cleanup(format!(
                    "drop sweep_orphans timed out after {:?}; orphans deferred \
                     to next-run startup sweep",
                    DROP_SWEEP_TIMEOUT
                ))),
            }
        })
    });
    match join.join() {
        Ok(result) => result,
        Err(_) => Err(FrameworkError::Cleanup(
            "drop sweep_orphans worker thread panicked".into(),
        )),
    }
}

/// Synchronous bridge for [`E2eContext::shutdown_identity_sync`].
///
/// Same hand-rolled-thread pattern as [`drop_sweep_orphans`] — fresh
/// current-thread runtime sidesteps `rust-lang/rust#100013`, and the
/// outer `block_on` runs entirely on the worker thread so the dropping
/// thread is blocked in `join()` for the duration.
///
/// The shutdown itself is bounded by [`identity_sync::IdentitySync::stop`]'s
/// internal grace; we additionally cap the overall call here so a stuck
/// stop can't wedge end-of-suite drop. (#353)
fn drop_shutdown_identity_sync(ctx: &'static E2eContext) {
    let join = std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                tracing::warn!(
                    target: "platform_wallet::e2e::wallet_factory",
                    error = %e,
                    "identity-sync shutdown: runtime build failed; skipping"
                );
                return;
            }
        };
        rt.block_on(async move {
            ctx.shutdown_identity_sync().await;
        });
    });
    if join.join().is_err() {
        tracing::warn!(
            target: "platform_wallet::e2e::wallet_factory",
            "identity-sync shutdown worker thread panicked"
        );
    }
}

/// Hand out the default platform-payment account's next unused receive
/// address and reserve it in the pool. The wallet's hand-out is idempotent
/// until the address is used, so without the reservation the next call
/// would return the same address.
async fn reserve_next_unused_address(
    wallet: &Arc<PlatformWallet>,
) -> FrameworkResult<PlatformAddress> {
    let address = wallet
        .platform()
        .next_unused_receive_address(default_platform_payment_account_key())
        .await
        .map_err(wallet_err)?;
    if !platform_pool::reserve_address(wallet, DEFAULT_ACCOUNT_INDEX_PUB, &address)
        .await
        .map_err(wallet_err)?
    {
        return Err(FrameworkError::Wallet(format!(
            "handed-out receive address {address:?} could not be reserved in the pool"
        )));
    }
    Ok(address)
}

/// Hand out and reserve the DIP-17 slot-0 receive address of
/// (account=0, key_class=0), so the test wallet's first
/// `next_unused_address` returns slot-1. This keeps every test wallet's
/// "first usable address" off the slot reserved for
/// [`super::bank::BankWallet::primary_receive_address`] (QA-002).
async fn consume_platform_address_index_zero(wallet: &Arc<PlatformWallet>) -> FrameworkResult<()> {
    let slot_zero = reserve_next_unused_address(wallet).await?;
    let next = wallet
        .platform()
        .next_unused_receive_address(default_platform_payment_account_key())
        .await
        .map_err(wallet_err)?;
    if next == slot_zero {
        return Err(FrameworkError::Wallet(
            "slot-0 still handed out after its reservation".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A registration priced at one protocol version submits the keys and covers the fee of
    /// that version only: once the network moves on, registering it is refused before
    /// anything is signed or sent.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_refuse_a_registration_priced_before_the_network_moved() {
        use super::super::offline_core::offline_manager;
        use dpp::version::PlatformVersion;

        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::get(16).expect("a known version"))
            .build()
            .expect("a mock SDK");
        sdk.mock_verified_protocol_version(15)
            .expect("a mock network version");
        let manager = Arc::new(offline_manager(sdk.clone()));
        let test_wallet = TestWallet::create(
            &manager,
            [43u8; 64],
            Network::Testnet,
            Arc::new(WaitEventHub::new()),
        )
        .await
        .expect("an offline test wallet");
        let registration = test_wallet
            .prepare_identity_registration(100_000_000, 0)
            .await
            .expect("a registration priced at 15");
        assert_eq!(registration.keys.network_version, 15);

        sdk.mock_verified_protocol_version(16)
            .expect("the network moves to 16");
        let Err(refused) = test_wallet
            .register_identity_from_addresses(PlatformAddress::P2pkh([9; 20]), &registration)
            .await
        else {
            panic!("a registration priced at 15 is refused at 16");
        };
        assert!(
            refused
                .to_string()
                .contains("moved from protocol version 15 to 16"),
            "{refused}"
        );
        let shutdown = manager.shutdown().await;
        assert!(shutdown.all_clean(), "manager teardown: {shutdown:?}");
    }

    /// Drift guard: our pinned defaults must match `PlatformPaymentAccountSpec::default()`.
    /// If `key_wallet` ever changes its canonical defaults, this test fires.
    #[test]
    fn default_spec_matches_pinned_constants() {
        let canonical = PlatformPaymentAccountSpec::default();
        assert_eq!(canonical.account.get(), DEFAULT_ACCOUNT_INDEX_PUB);
        assert_eq!(canonical.key_class.get(), DEFAULT_KEY_CLASS_PUB);
        assert_eq!(canonical, DEFAULT_PLATFORM_PAYMENT_ACCOUNT_SPEC);
    }

    fn addr(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([byte; 20])
    }

    /// PA-006 / PA-006b shape: one input address, one output address.
    /// Caller passes the address's full balance as the input amount;
    /// the helper must rewrite it to `Σ outputs` so the protocol's
    /// `Σ in == Σ out` check passes.
    #[test]
    fn balance_explicit_inputs_single_address_matches_output_sum() {
        let pv = PlatformVersion::latest();
        let in_addr = addr(0x01);
        let out_addr = addr(0x02);
        let inputs: BTreeMap<_, _> = std::iter::once((in_addr, 90_755_960u64)).collect();
        let outputs: BTreeMap<_, _> = std::iter::once((out_addr, 50_000_000u64)).collect();

        let balanced = balance_explicit_inputs(&inputs, &outputs, pv).expect("balance");
        assert_eq!(balanced.len(), 1);
        assert_eq!(balanced.get(&in_addr).copied(), Some(50_000_000));
        let in_sum: Credits = balanced.values().copied().sum();
        let out_sum: Credits = outputs.values().copied().sum();
        assert_eq!(in_sum, out_sum, "Σ inputs must equal Σ outputs");
    }

    /// Multi-input shape: split `Σ outputs` proportionally to the
    /// caller-supplied weights; sum must match exactly.
    #[test]
    fn balance_explicit_inputs_multi_address_sum_matches() {
        let pv = PlatformVersion::latest();
        let a = addr(0x01);
        let b = addr(0x02);
        let out = addr(0x09);
        let inputs: BTreeMap<_, _> = [(a, 30_000_000u64), (b, 70_000_000u64)]
            .into_iter()
            .collect();
        let outputs: BTreeMap<_, _> = std::iter::once((out, 50_000_001u64)).collect();

        let balanced = balance_explicit_inputs(&inputs, &outputs, pv).expect("balance");
        assert_eq!(balanced.len(), 2);
        let in_sum: Credits = balanced.values().copied().sum();
        assert_eq!(in_sum, 50_000_001, "Σ inputs must equal Σ outputs exactly");

        let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;
        for (a, v) in &balanced {
            assert!(
                *v >= min_input,
                "share for {a:?} = {v} below min_input {min_input}"
            );
        }
    }

    /// Empty inputs are rejected up-front; the protocol requires ≥ 1
    /// input on every transfer transition.
    #[test]
    fn balance_explicit_inputs_rejects_empty() {
        let pv = PlatformVersion::latest();
        let outputs: BTreeMap<_, _> = std::iter::once((addr(0x09), 50_000_000u64)).collect();
        let err = balance_explicit_inputs(&BTreeMap::new(), &outputs, pv).unwrap_err();
        assert!(matches!(err, FrameworkError::Wallet(_)));
    }
}
