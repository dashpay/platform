// CreateIdentityView.swift
// SwiftExampleApp
//
// Stepped UI for spinning up a new Dash Platform identity. The
// workflow chooses a funding source in two passes:
//
//   1. Source Wallet — one of the local PersistentWallet rows, or
//      "Create without Wallet" for the advanced path where the caller
//      supplies a raw asset-lock proof.
//   2. When a wallet is chosen: either a PersistentAccount on that
//      wallet (any type — Core pools and Platform Payment both work),
//      "Fund from unused Asset Lock", or "Shielded Balance" (Type 20
//      IdentityCreateFromShieldedPool — funds the identity directly
//      from the wallet's bound Orchard pool).
//
// Funding paths wired in `submit()`: Platform Payment
// (`registerIdentityFromAccountAddresses`), Core / CoinJoin
// (`registerIdentityWithFunding`), unused asset-lock resume
// (`resumeIdentityWithAssetLock`), and Shielded Balance
// (`shieldedIdentityCreateFromPool`). The walletless raw-proof path
// is still a stub pending its FFI entry point.
//
// The Shielded Balance pass differs from the others: it spends a FIXED
// protocol denomination (not a free-form amount) from the bound
// shielded (Orchard) pool, takes tens of seconds for the Halo 2 proof,
// and so routes through the RegistrationCoordinator-hosted controller
// (survives sheet dismissal, visible under Pending Registrations).

import SwiftUI
import SwiftDashSDK
import SwiftData

/// Minimum surface of a tracked asset-lock row needed by the
/// cross-wallet anti-join behind the Identities-tab "Resumable
/// Registrations" section. Exists so the pure filter
/// `IdentitiesContentView.crossWalletResumableLocks(in:usedSlots:)`
/// can be unit-tested with lightweight structs instead of forcing
/// tests to spin up a SwiftData `ModelContainer` just to construct
/// `PersistentAssetLock` `@Model` instances. `PersistentAssetLock`
/// conforms automatically because it already exposes all four
/// properties on its public surface.
///
/// `fundingTypeRaw` is the `AssetLockFundingType` discriminator
/// (0 IdentityRegistration, 1 IdentityTopUp, 2 IdentityTopUpNotBound,
/// 3 IdentityInvitation, 4 AssetLockAddressTopUp,
/// 5 AssetLockShieldedAddressTopUp). Generic identity Resume accepts
/// only 0...2. IdentityInvitation (3) is a bearer voucher consumed
/// only by the invitation reclaim flow with
/// `consumeInvitationVoucher: true`; 4 and 5 belong to the platform-
/// address and shielded-address trackers. The filter rejects every
/// other discriminator fail-closed.
protocol AssetLockResumeRow {
    var walletId: Data { get }
    var statusRaw: Int { get }
    var identityIndexRaw: Int32 { get }
    var fundingTypeRaw: Int { get }
}

extension PersistentAssetLock: AssetLockResumeRow {}

struct CreateIdentityView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.modelContext) private var modelContext
    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var platformState: AppState

    // A new identity's slot and keys are the wallet's: `submit()` asks it to
    // provision one (`provisionNewIdentity(withClassicalDashPayKeys:)`),
    // which picks and holds the identity index, decides the keys from the
    // network's protocol version (how many, each key's type, purpose,
    // security level and bounds), adds the classical DashPay pair where the
    // user chose it and the network takes it, and stores each private key.
    // This view registers the rows at the slot it gets back, unchanged. The
    // screen asks Rust whether the network takes the pair only to show the
    // toggle (`newIdentityTakesClassicalDashPayKeys()`). A resume registers
    // at its tracked lock's own slot
    // (`prePersistIdentityKeysForRegistration(identityIndex:)`), with no pair.

    /// Credits per DASH (1e11) — the divisor used for Platform-side
    /// credit amounts. Duplicated from `PersistentPlatformAddress`
    /// docstring; kept here so the conversion logic stays local.
    private static let creditsPerDash: UInt64 = 100_000_000_000

    /// Protocol version at which the shielded exit-denomination set was
    /// revised: 0.03 and 0.25 DASH added, 0.3 DASH retired.
    private static let shieldedDenominationRevisionVersion: UInt32 = 13

    /// Versioned fixed exit denominations (in CREDITS) a Type-20
    /// IdentityCreateFromShieldedPool transition may spend from the
    /// shielded pool. Source of truth:
    /// `shielded_identity_create_denominations` in
    /// `packages/rs-platform-version/src/version/drive_abci_versions/`
    /// `drive_abci_validation_versions/` (`v8.rs` pre-v13, `v9.rs`
    /// from v13). There is no FFI getter for this set, so it's
    /// mirrored here. If the versioned set changes on the Rust side,
    /// update these constants
    /// to match (a submitted denomination not in the on-chain set is
    /// rejected at validation).
    private static let shieldedDenominationsPreV13: [UInt64] = [
        10_000_000_000,   // 0.1 DASH
        30_000_000_000,   // 0.3 DASH
        50_000_000_000,   // 0.5 DASH
        100_000_000_000,  // 1.0 DASH
    ]

    /// The revised set active from protocol version 13 (see
    /// `shieldedDenominationsPreV13` for sourcing).
    private static let shieldedDenominationsV13: [UInt64] = [
        3_000_000_000,    // 0.03 DASH
        10_000_000_000,   // 0.1 DASH
        25_000_000_000,   // 0.25 DASH
        50_000_000_000,   // 0.5 DASH
        100_000_000_000,  // 1.0 DASH
    ]

    /// The denomination set to offer, gated on the network's reported
    /// protocol version (`AppState.platformProtocolVersion`, learned
    /// via the proven refresh on app start / network switch). Until
    /// v13 activates the network only accepts the pre-v13 set, and
    /// after activation 0.3 DASH is rejected — so the picker must
    /// track the live version. An unknown version (refresh pending or
    /// failed) falls back to the pre-v13 set, matching every currently
    /// deployed network.
    private var shieldedIdentityCreateDenominations: [UInt64] {
        if let version = platformState.platformProtocolVersion,
           version >= Self.shieldedDenominationRevisionVersion {
            return Self.shieldedDenominationsV13
        }
        return Self.shieldedDenominationsPreV13
    }

    /// Duffs per DASH (1e8) — Core-side scale, used by the Core-funded
    /// identity path.
    private static let duffsPerDash: UInt64 = 100_000_000

    /// Whether the user chose the classical DashPay pair for the active
    /// submission: the toggle applies (`dashpayKeysSection`'s visibility
    /// predicate; a resume registers no pair and a walletless creation
    /// derives no keys, so an `@State` `addDashPayKeys = true` value would
    /// still be true in those flows) and is on. Rust decides whether the
    /// pair is added at all.
    private var userChoseDashPayKeys: Bool {
        guard case .wallet = walletSelection else { return false }
        guard fundingSelection != .unusedAssetLock else { return false }
        return addDashPayKeys
    }

    /// Whether the classical DashPay pair applies to the active submission
    /// as the screen shows it: the user chose it, and Rust has not answered
    /// that the network does not take it. Drives the funding-minimum request;
    /// at submit the wallet's provisioning decides whether the pair is added.
    private var shouldRegisterDashPayKeys: Bool {
        if case .answered(_, takesIt: false) = classicalDashPayKeysNow {
            return false
        }
        return userChoseDashPayKeys
    }

    /// What Rust's answer on the classical DashPay pair is asked for: the
    /// selected wallet and the app's network. `nil` without a wallet. A
    /// change starts a new request.
    private var classicalDashPayKeysRequest: ClassicalDashPayKeysRequest? {
        guard case .wallet(let walletId) = walletSelection else { return nil }
        return ClassicalDashPayKeysRequest(walletId: walletId, network: platformState.currentNetwork)
    }

    /// Rust's answer on the classical DashPay pair for the current request:
    /// `classicalDashPayKeys` when it is for this request, `.loading` while
    /// the answer for an earlier one is still held.
    private var classicalDashPayKeysNow: ClassicalDashPayKeysState {
        guard let request = classicalDashPayKeysRequest else { return .notAsked }
        switch classicalDashPayKeys {
        case .loading(request), .answered(request, _), .failed(request, _):
            return classicalDashPayKeys
        default:
            return .loading(request)
        }
    }

    /// What the Core-funded amount's minimum is asked for: the wallet, whether
    /// the DashPay pair is registered, and the network. `nil` unless a Core
    /// account funds the submission. A change starts a new request.
    private var fundingMinimumRequest: FundingMinimumRequest? {
        guard case .wallet(let walletId) = walletSelection, selectedCoreAccount != nil else {
            return nil
        }
        return FundingMinimumRequest(
            walletId: walletId,
            includeDashPayKeys: shouldRegisterDashPayKeys,
            network: platformState.currentNetwork
        )
    }

    /// All locally-persisted wallets. Drives the Source Wallet
    /// picker along with the synthetic "no wallet" sentinel.
    @Query(sort: \PersistentWallet.createdAt) private var wallets: [PersistentWallet]

    /// All persisted accounts across wallets. Filtered per-selection
    /// inside `accountOptions(for:)` so switching wallets doesn't
    /// re-fire a SwiftData query.
    @Query private var allAccounts: [PersistentAccount]

    /// All tracked asset locks across wallets. Used here only to
    /// resolve `selectedAssetLockId` (the resume-flow init seed
    /// from Path B) back to a concrete row so the submit gate can
    /// hand its outpoint to the FFI. The cross-wallet anti-join
    /// that drives the Identities-tab Resumable Registrations
    /// section lives in `IdentitiesContentView` and runs against
    /// its own `@Query`.
    @Query(sort: [SortDescriptor(\PersistentAssetLock.updatedAt, order: .reverse)])
    private var allAssetLocks: [PersistentAssetLock]

    // MARK: - Selection state

    /// The source wallet selection. `nil` encodes "pick nothing yet";
    /// `.walletless` encodes the explicit "Create without Wallet"
    /// choice that switches step 2 to the raw asset-lock path.
    @State private var walletSelection: WalletSelection? = nil

    /// Chosen funding source when a wallet is selected.
    @State private var fundingSelection: FundingSelection? = nil

    /// Register the optional pair of DashPay encryption/decryption
    /// keys (ENCRYPTION then DECRYPTION, at the two key ids after the
    /// new identity's own keys, both MEDIUM
    /// security, both ECDSA-secp256k1, both bound to the DashPay
    /// system contract's `contactRequest` document type) at
    /// identity-creation time. Passed to the wallet's provisioning, which
    /// adds the pair only where the network takes it
    /// (`classicalDashPayKeysNow` shows that answer). Default-on because the rest of the
    /// app's DashPay flow (contact requests, payments, profile)
    /// needs these keys present before it'll work — without them
    /// the user would have to come back to "Add Identity Key" and
    /// register them as a follow-up step. The two extra keys raise the
    /// asset-lock minimum; Rust's figure for the amount includes them.
    @State private var addDashPayKeys: Bool = true

    /// Raw asset-lock proof text, used only in the walletless path.
    /// Accepted encoding is base64 or lowercase hex — the submit
    /// logic (future) will detect + decode.
    @State private var walletlessProof: String = ""

    /// Persistent-id of the asset-lock row the user picked under
    /// `.unusedAssetLock`. Nil until they tap one. Identifying via
    /// `PersistentIdentifier` (not `outPointHex`) keeps the picker
    /// resilient if the underlying row updates its status mid-pick.
    @State private var selectedAssetLockId: PersistentIdentifier? = nil

    /// Amount (in DASH) to fund the new identity with. Populated
    /// automatically from the selected account's balance; the user
    /// can lower it but not exceed the available balance.
    @State private var amountDash: String = ""

    /// The text this screen last filled into `amountDash` from Rust's
    /// minimum, so a new minimum replaces the amount only while the user has
    /// not typed over it.
    @State private var prefilledAmountDash: String? = nil

    /// Rust's minimum for the Core-funded amount, for `fundingMinimumRequest`.
    @State private var fundingMinimum: FundingMinimumState = .notAsked

    /// Rust's answer on whether a new identity takes the classical DashPay
    /// pair, for `classicalDashPayKeysRequest`; read through
    /// `classicalDashPayKeysNow`.
    @State private var classicalDashPayKeys: ClassicalDashPayKeysState = .notAsked

    /// Chosen fixed exit denomination (in credits) for the
    /// `.shieldedBalance` funding path. `nil` until the user picks one
    /// in the denomination picker. Reset on any wallet / funding-source
    /// change (same reset paths as `amountDash`). Only ever one of
    /// `shieldedIdentityCreateDenominations`.
    @State private var selectedDenomination: UInt64? = nil

    // MARK: - Submit state

    /// True while the FFI `registerIdentityFromAccountAddresses` call is in
    /// flight. Used to swap the submit button for a progress
    /// indicator and block input.
    @State private var isCreating: Bool = false

    /// User-facing error surfaced via the `.alert` modifier.
    @State private var submitError: SubmitError? = nil

    /// The last Platform-payment registration's failure. While it holds its
    /// slot (the identity may exist, or no class) no registration starts
    /// from this form (`PaymentFailure.permitsFreshPayment`). It clears on a
    /// success, a later `.notSent` failure or the user's confirmed release.
    @State private var platformPaymentFailure: PaymentFailure? = nil

    /// Why the last submission started nothing: an earlier registration holds
    /// its identity slot (`RegistrationCoordinator.holdAgainst`). It keeps
    /// Create Identity off until its release or another selection.
    @State private var registrationHold: RegistrationHold? = nil

    /// The selected wallet's P2PQKH address records as Rust last held them,
    /// for the Platform Payment accounts' balances.
    @State private var postQuantumRecords: [ManagedPlatformAddressWallet.P2pqkhAddressRecord] = []

    /// Success payload, set as soon as the registration succeeds: the form
    /// gives way to the success section, so it cannot be submitted again.
    @State private var createdIdentityId: Data? = nil

    /// The identity index the created identity registered at, the slot the
    /// wallet picked for it, shown in the success section.
    @State private var createdIdentityIndex: UInt32? = nil

    /// Active registration controller for the Core-funded path.
    /// Stored only so `submitCoreFunded` has a local reference
    /// after spawning it; the canonical lifetime owner is
    /// `walletManager.registrationCoordinator`, which keeps the
    /// controller available to the "Pending Registrations" row
    /// on the Identities tab after this sheet dismisses.
    @State private var activeController: IdentityRegistrationController? = nil

    /// Optional pre-pick wired up by the Identities-tab "Resumable
    /// Registrations" section. When non-nil, the three selection
    /// `@State`s below are seeded in `init` so the form opens
    /// already-configured for the resume path — same final state
    /// the user would land on by hand-picking the wallet, choosing
    /// "Fund from unused Asset Lock", and tapping the lock in the
    /// picker. Seeding in `init` (via `_state = State(initialValue:
    /// …)`) — rather than mutating in `.onAppear` / `.task` —
    /// matters because the form's `.onChange(of: walletSelection)`
    /// handler resets `fundingSelection` on any
    /// runtime mutation; treating the preselect as the *initial*
    /// state instead never trips that reset cascade.
    /// Default `nil` keeps the original "Identities tab → + →
    /// Create Identity" entry point unchanged.
    let preselectedAssetLock: PersistentAssetLock?

    init(preselectedAssetLock: PersistentAssetLock? = nil) {
        self.preselectedAssetLock = preselectedAssetLock
        if let lock = preselectedAssetLock {
            // Explicit `Optional(…)` wraps so the `@State` initial
            // values match the underlying Optional types — Swift
            // can't infer a `T?` from a bare `.wallet(...)` literal
            // here because the inferred type lands on `T`.
            _walletSelection = State(
                initialValue: Optional(WalletSelection.wallet(id: lock.walletId))
            )
            _fundingSelection = State(
                initialValue: Optional(FundingSelection.unusedAssetLock)
            )
            _selectedAssetLockId = State(
                initialValue: Optional(lock.persistentModelID)
            )
        }
    }

    var body: some View {
        NavigationStack {
            Form {
                if let controller = activeController {
                    // While registration is in flight (or has just
                    // reached a terminal phase), swap the entire
                    // form for the 5-step progress section + the
                    // terminal banner (success "Done" / failure
                    // error). The form's input sections would be
                    // noise at this point — the user has already
                    // committed; the controller lives on
                    // `walletManager.registrationCoordinator` and
                    // continues to run if this sheet is dismissed.
                    identitySlotSection(controller.identityIndex)
                    RegistrationProgressSection(controller: controller)
                    terminalSection(for: controller)
                } else if let createdIdentityId {
                    createdSection(createdIdentityId, identityIndex: createdIdentityIndex)
                } else if let lock = preselectedAssetLock {
                    // Path B (Resumable Registrations → Resume):
                    // wallet + lock + slot are all pinned by the
                    // tapped row, so the form collapses to a
                    // read-only summary and a single submit button.
                    // The picker UI is intentionally absent — the
                    // user already chose the lock on the Identities
                    // tab; re-prompting would be noise.
                    resumeSummarySection(for: lock)
                    platformPaymentHoldSection
                    registrationHoldSection
                    if canSubmit {
                        submitSection
                    }
                } else {
                    sourceWalletSection
                    fundingSection
                    amountSection
                    dashpayKeysSection
                    platformPaymentHoldSection
                    registrationHoldSection
                    if canSubmit {
                        submitSection
                    }
                }
            }
            .navigationTitle("Create Identity")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }
                        .disabled(isCreating)
                }
            }
            .alert(item: $submitError) { err in
                Alert(
                    title: Text(err.title),
                    message: Text(err.message),
                    dismissButton: .default(Text("OK"))
                )
            }
            // Restarted (the previous run cancelled) whenever the wallet, the
            // DashPay toggle, the network or the Core-account choice changes.
            .task(id: fundingMinimumRequest) {
                await loadFundingMinimum(for: fundingMinimumRequest)
            }
            // Asked once per wallet and network, for the DashPay section.
            .task(id: classicalDashPayKeysRequest) {
                await loadClassicalDashPayKeys(for: classicalDashPayKeysRequest)
            }
            .task(id: selectedWalletId) { loadPostQuantumRecords() }
            .onChange(of: selectedAssetLockId) { registrationHold = nil }
            .onReceive(walletManager.$lastPlatformAddressSyncEvent) { event in
                // A sync may have brought credits to a post-quantum address.
                guard let walletId = selectedWalletId,
                      event?.result(for: walletId)?.success == true
                else { return }
                loadPostQuantumRecords()
            }
        }
    }

    /// Asks Rust whether a new identity of `request`'s wallet takes the
    /// classical DashPay pair, for the DashPay section. A request that is no
    /// longer current when the answer comes changes nothing.
    private func loadClassicalDashPayKeys(for request: ClassicalDashPayKeysRequest?) async {
        guard let request else {
            classicalDashPayKeys = .notAsked
            return
        }
        guard let managedWallet = walletManager.wallet(for: request.walletId) else {
            classicalDashPayKeys = .failed(request, message: "The selected wallet isn't loaded.")
            return
        }
        classicalDashPayKeys = .loading(request)
        let outcome: Result<Bool, Error>
        do {
            outcome = .success(try await managedWallet.newIdentityTakesClassicalDashPayKeys())
        } catch {
            outcome = .failure(error)
        }
        guard !Task.isCancelled, classicalDashPayKeysRequest == request else { return }
        switch outcome {
        case .success(let takesIt):
            classicalDashPayKeys = .answered(request, takesIt: takesIt)
        case .failure(let error):
            classicalDashPayKeys = .failed(request, message: error.localizedDescription)
        }
    }

    /// Asks Rust for the minimum of `request` and, once it answers, fills the
    /// amount in with `IdentityRegistrationFunding.prefillDuffs` unless the
    /// user typed over the last amount filled in. A failure is shown, fills
    /// nothing in and clears an amount this screen filled in for an earlier
    /// request. A request that is no longer current when the answer comes
    /// changes nothing.
    private func loadFundingMinimum(for request: FundingMinimumRequest?) async {
        guard let request else {
            fundingMinimum = .notAsked
            return
        }
        guard let managedWallet = walletManager.wallet(for: request.walletId) else {
            fundingMinimum = .failed(request, message: "The selected wallet isn't loaded.")
            return
        }
        fundingMinimum = .loading(request)
        let outcome: Result<UInt64, Error>
        do {
            outcome = .success(try await managedWallet.newIdentityFundingMinimumCredits(
                includeDashPayKeys: request.includeDashPayKeys
            ))
        } catch {
            outcome = .failure(error)
        }
        guard !Task.isCancelled, fundingMinimumRequest == request else { return }
        switch outcome {
        case .success(let credits):
            let minimumDuffs = IdentityRegistrationFunding.duffs(roundingUpCredits: credits)
            fundingMinimum = .loaded(request, minimumDuffs: minimumDuffs, minimumCredits: credits)
            if amountDash.isEmpty || amountDash == prefilledAmountDash {
                let prefill = IdentityRegistrationFunding.dashText(
                    duffs: IdentityRegistrationFunding.prefillDuffs(minimumDuffs: minimumDuffs)
                )
                amountDash = prefill
                prefilledAmountDash = prefill
            }
        case .failure(let error):
            fundingMinimum = .failed(request, message: error.localizedDescription)
            // An amount filled in for an earlier request (the other DashPay
            // choice) is not this one's minimum: it goes, the user's stays.
            if !amountDash.isEmpty, amountDash == prefilledAmountDash {
                amountDash = ""
                prefilledAmountDash = ""
            }
        }
    }

    /// Inline terminal banner that appears under the progress
    /// section once the controller has reached `.completed` or
    /// `.failed`. On success, shows the new identity id + a
    /// "Done" button that dismisses the sheet (the new identity
    /// appears in the Identities tab's `@Query` automatically).
    /// On failure, shows the error message inline.
    @ViewBuilder
    private func terminalSection(for controller: IdentityRegistrationController) -> some View {
        switch controller.phase {
        case .completed(let identityId):
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    Label("Identity created", systemImage: "checkmark.seal.fill")
                        .foregroundColor(.green)
                        .font(.headline)
                    Text(identityId.toBase58String())
                        .font(.system(.caption, design: .monospaced))
                        .foregroundColor(.secondary)
                        .textSelection(.enabled)
                    Button {
                        // User acknowledged success — drop the
                        // controller from the coordinator's map so
                        // the "Pending Registrations" row on the
                        // Identities tab clears immediately
                        // (otherwise it lingers ~30 s until the
                        // post-completion retention sweep runs).
                        walletManager.registrationCoordinator.dismiss(
                            walletId: controller.walletId,
                            identityIndex: controller.identityIndex
                        )
                        dismiss()
                    } label: {
                        Text("Done")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .padding(.top, 4)
                }
            }
        case .failed(let failure):
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    Label(failure.title, systemImage: "xmark.octagon.fill")
                        .foregroundColor(.red)
                        .font(.headline)
                    Text(failure.message)
                        .font(.callout)
                        .foregroundColor(.primary)
                        .textSelection(.enabled)
                }
            }
        case .unconfirmed(let identityId, let message):
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    Label(
                        "Result not confirmed",
                        systemImage: "exclamationmark.triangle.fill"
                    )
                    .foregroundColor(.orange)
                    .font(.headline)
                    Text(identityId.toBase58String())
                        .font(.system(.caption, design: .monospaced))
                        .foregroundColor(.secondary)
                        .textSelection(.enabled)
                    Text(message)
                        .font(.callout)
                        .foregroundColor(.primary)
                        .textSelection(.enabled)
                    Text(
                        "The transition may have reached the network, but its "
                        + "result couldn't be confirmed. If it went through, the "
                        + "identity will appear in the Identities tab after a "
                        + "later sync. Do NOT re-register these keys: the slot "
                        + "is held to prevent burning funds."
                    )
                    .font(.caption)
                    .foregroundColor(.secondary)
                    // Plain sheet dismiss only — leave the controller on the
                    // coordinator so the entry stays in Pending Registrations
                    // until the identity row appears via sync and the user
                    // dismisses it there.
                    Button {
                        dismiss()
                    } label: {
                        Text("Close")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.bordered)
                    .padding(.top, 4)
                }
            }
        default:
            EmptyView()
        }
    }

    // MARK: - Sections

    private var sourceWalletSection: some View {
        Section {
            Picker("Source Wallet", selection: $walletSelection) {
                Text("Select…")
                    .tag(Optional<WalletSelection>.none)
                    .accessibilityIdentifier("createIdentity.sourceWallet.none")
                ForEach(wallets) { wallet in
                    Text(walletLabel(for: wallet))
                        .tag(Optional(WalletSelection.wallet(id: wallet.walletId)))
                        .accessibilityIdentifier("createIdentity.sourceWallet.wallet.\(wallet.walletId.toHexString())")
                }
                Divider()
                Text("Create without Wallet")
                    .tag(Optional(WalletSelection.walletless))
                    .accessibilityIdentifier("createIdentity.sourceWallet.walletless")
            }
            .accessibleFormPicker("createIdentity.sourceWalletPicker")
            .onChange(of: walletSelection) { _, _ in
                registrationHold = nil
                // Reset downstream selection whenever the wallet
                // changes so a stale account / proof / denomination
                // can't leak through.
                fundingSelection = nil
                walletlessProof = ""
                selectedDenomination = nil
            }
        } header: {
            Text("Source Wallet")
        } footer: {
            Text(
                "Pick a wallet to fund the identity from one of its accounts, "
                + "or Create without Wallet to supply a raw asset-lock proof."
            )
        }
    }

    @ViewBuilder
    private var fundingSection: some View {
        switch walletSelection {
        case .none:
            EmptyView()
        case .walletless:
            walletlessSection
        case .wallet(let walletId):
            walletAccountSection(for: walletId)
        }
    }

    /// Read-only summary shown in place of the source-wallet /
    /// funding-source / amount / DashPay sections when the
    /// caller pre-pinned an asset lock via `init(preselectedAssetLock:)`
    /// (Path B — Identities tab → "Resumable Registrations" → Resume).
    /// The choices are already made; this view confirms them so the
    /// user can sanity-check before tapping Create Identity.
    @ViewBuilder
    private func resumeSummarySection(for lock: PersistentAssetLock) -> some View {
        let walletLabel = wallets
            .first(where: { $0.walletId == lock.walletId })?
            .label ?? "Wallet"
        Section {
            summaryRow("Wallet", value: walletLabel)
            summaryRow(
                "Asset Lock",
                value: lock.shortOutPointDisplay,
                monospaced: true
            )
            summaryRow(
                "Amount",
                value: Self.formatDash(
                    raw: UInt64(bitPattern: Int64(lock.amountDuffs)),
                    divisor: Double(Self.duffsPerDash)
                )
            )
            summaryRow(
                "Status",
                value: lock.statusLabel
            )
            summaryRow(
                "Identity Slot",
                value: "#\(UInt32(bitPattern: lock.identityIndexRaw))"
            )
        } header: {
            Text("Resuming Registration")
        } footer: {
            Text(
                "Tap Create Identity to complete this in-flight "
                + "registration. The wallet, slot, and asset lock are "
                + "fixed by the original registration."
            )
        }
    }

    /// One key/value row used by `resumeSummarySection`. Plain
    /// `HStack` rather than `LabeledContent` because the value should
    /// flow with the row's content style (so the txid prefix can be
    /// monospaced) and `LabeledContent` resists styling overrides
    /// on its value slot.
    @ViewBuilder
    private func summaryRow(
        _ label: String,
        value: String,
        monospaced: Bool = false
    ) -> some View {
        HStack {
            Text(label)
            Spacer()
            let valueText = Text(value)
                .foregroundColor(.secondary)
            if monospaced {
                valueText.font(.system(.body, design: .monospaced))
            } else {
                valueText
            }
        }
    }


    @ViewBuilder
    private func walletAccountSection(for walletId: Data) -> some View {
        let options = accountOptions(for: walletId)
        // Whether to surface the shielded-pool funding row. Computed
        // once so the picker body and the footer text stay in lockstep.
        let showShielded = shieldedOptionAvailable(for: walletId)
        let shieldedPending = shieldedBalancePending(for: walletId)
        Section {
            Picker("Funding Source", selection: $fundingSelection) {
                Text("Select…")
                    .tag(Optional<FundingSelection>.none)
                    .accessibilityIdentifier("createIdentity.fundingSource.none")
                ForEach(options) { option in
                    Text("\(option.label) — \(option.balanceText)")
                        .tag(Optional(FundingSelection.account(id: option.persistentId)))
                        .accessibilityIdentifier("createIdentity.fundingSource.account.\(option.accountType).\(option.accountIndex)")
                }
                if showShielded {
                    let shieldedText = Self.formatDash(
                        raw: shieldedPoolBalance(for: walletId),
                        divisor: Double(Self.creditsPerDash)
                    )
                    Text("Shielded Balance — \(shieldedText)")
                        .tag(Optional(FundingSelection.shieldedBalance))
                        .accessibilityIdentifier("createIdentity.fundingSource.shielded")
                }
            }
            .accessibleFormPicker("createIdentity.fundingSourcePicker")
            .onChange(of: fundingSelection) { _, newValue in
                registrationHold = nil
                // A Platform Payment account's amount starts empty. A Core
                // account's amount comes from Rust's minimum, filled in
                // once it is known. The shielded path uses a fixed
                // denomination, not this free-form field, so clear both
                // the amount and the denomination on every
                // funding-source change.
                let amount = defaultAmountString(for: newValue)
                amountDash = amount
                prefilledAmountDash = amount
                selectedDenomination = nil
            }
            if shieldedPending {
                // The option appears once the wallet's shielded balance
                // is known and positive.
                Text("Shielded Balance: waiting for this wallet's shielded balance.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("createIdentity.fundingSource.shieldedPending")
            }
        } header: {
            Text("Funding Source")
        } footer: {
            Text(Self.fundingSourceFooterText(showShielded: showShielded))
        }
    }

    /// Footer copy for the funding-source section. Built out-of-line —
    /// inlining the concatenation chain (with a conditional in the
    /// middle) blows the SwiftUI type-checker's time budget.
    private static func fundingSourceFooterText(showShielded: Bool) -> String {
        var text = "Any account on the selected wallet with a balance can fund "
            + "the identity — Core or Platform Payment. Empty accounts are hidden. "
        if showShielded {
            text += "Shielded Balance funds the identity directly from this "
                + "wallet's shielded (Orchard) pool by spending a fixed denomination. "
        }
        text += "To resume a prior in-flight registration, "
            + "use the Resumable Registrations section on the Identities tab."
        return text
    }

    /// Amount (in DASH) to fund the new identity with. Shown for
    /// Platform Payment and Core / CoinJoin funding sources. For the
    /// `.shieldedBalance` path the free-form amount is replaced by a
    /// fixed-denomination picker (`shieldedDenominationSection`).
    @ViewBuilder
    private var amountSection: some View {
        if fundingSelection == .shieldedBalance {
            shieldedDenominationSection
        } else if let account = selectedPlatformAccount {
            Section {
                HStack {
                    TextField("Amount", text: $amountDash)
                        .keyboardType(.decimalPad)
                        .textFieldStyle(.roundedBorder)
                        .disabled(isCreating)
                    Text("DASH")
                        .foregroundColor(.secondary)
                }
            } header: {
                Text("Amount")
            } footer: {
                let available = PlatformAccountFundsText.balance(accountFunds(account))
                Text("Available: \(available). The new identity starts with this amount. The wallet picks this account's addresses to fund it and pays the registration fee from them on top of the amount. Post-quantum (dash1q) addresses count too.")
            }
        } else if let account = selectedCoreAccount {
            Section {
                HStack {
                    TextField("Amount", text: $amountDash)
                        .keyboardType(.decimalPad)
                        .textFieldStyle(.roundedBorder)
                        .disabled(isCreating)
                    Text("DASH")
                        .foregroundColor(.secondary)
                }
                if case .failed(_, let message) = fundingMinimum {
                    Text("The minimum could not be worked out: \(message)")
                        .font(.caption)
                        .foregroundColor(.red)
                        .accessibilityIdentifier("createIdentity.fundingMinimum.error")
                }
            } header: {
                Text("Amount")
            } footer: {
                let available = Self.formatDash(
                    raw: coreAccountBalanceDuffs(account),
                    divisor: Double(Self.duffsPerDash)
                )
                Text("Available: \(available). \(fundingMinimumNote) Rust builds an asset-lock transaction from your Core UTXOs and the locked funds become the new identity's initial credit balance.")
            }
        }
    }

    /// The Core-funded amount's minimum as Rust gave it for the keys the new
    /// identity registers at the network's protocol version, or why there is
    /// none to show.
    private var fundingMinimumNote: String {
        let refusal = "Rust refuses a smaller amount before any funds move."
        switch fundingMinimum {
        case .loaded(_, let minimumDuffs, _):
            let minimum = Self.formatDash(raw: minimumDuffs, divisor: Double(Self.duffsPerDash))
            return "Minimum: \(minimum) for the keys the new identity registers at the network's protocol version. \(refusal)"
        case .loading, .notAsked:
            return "Minimum: asking the network for its protocol version. \(refusal)"
        case .failed:
            return "No minimum to show. \(refusal)"
        }
    }

    /// Fixed-denomination picker for the `.shieldedBalance` funding
    /// path. The Type-20 transition spends one of the versioned
    /// denominations (`shieldedIdentityCreateDenominations`), not
    /// a free-form amount — so this replaces the amount field. Only
    /// denominations the selected wallet's shielded pool can actually
    /// cover (`<= shieldedPoolBalance(for:)`) are offered.
    @ViewBuilder
    private var shieldedDenominationSection: some View {
        // Per-wallet pool balance for the selected source wallet. This
        // section only renders when `fundingSelection == .shieldedBalance`,
        // which requires a wallet selection, so `selectedWalletId` is
        // non-nil here; the `?? 0` is a defensive fallback that yields an
        // empty `affordable` list rather than a crash.
        let knownPoolBalance = selectedWalletId.flatMap { knownShieldedPoolBalance(for: $0) }
        let poolBalance = knownPoolBalance ?? 0
        // Denominations the pool can cover. Computed off the live
        // per-wallet pool balance so the list shrinks as the pool
        // drains (e.g. after a prior shielded spend this session).
        let affordable = shieldedIdentityCreateDenominations
            .filter { $0 <= poolBalance }
        Section {
            if knownPoolBalance == nil {
                // The balance went out of the cache after the option was
                // picked (for example a failed bind): say so
                // rather than advising to shield more on an assumed zero.
                Text("The shielded balance is not known yet.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            } else if affordable.isEmpty {
                // Defensive: the option is gated on `shieldedBalance > 0`,
                // but the smallest denomination can still exceed a
                // small positive balance. Surface why no denomination
                // is selectable rather than showing an empty picker.
                Text(
                    "The shielded balance is below the smallest "
                    + "denomination (\(Self.formatDash(raw: shieldedIdentityCreateDenominations.first ?? 0, divisor: Double(Self.creditsPerDash)))). "
                    + "Shield more funds first."
                )
                .font(.caption)
                .foregroundColor(.secondary)
            } else {
                Picker("Denomination", selection: $selectedDenomination) {
                    Text("Select…")
                        .tag(Optional<UInt64>.none)
                        .accessibilityIdentifier("createIdentity.denomination.none")
                    ForEach(affordable, id: \.self) { denom in
                        Text(Self.formatDash(
                            raw: denom,
                            divisor: Double(Self.creditsPerDash)
                        ))
                        .tag(Optional(denom))
                        .accessibilityIdentifier("createIdentity.denomination.\(denom)")
                    }
                }
                .accessibleFormPicker("createIdentity.denominationPicker")
                .disabled(isCreating)
            }
        } header: {
            Text("Denomination")
        } footer: {
            // A figure only for a known balance; a known zero still shows 0.
            let available: String = knownPoolBalance.map {
                Self.formatDash(raw: $0, divisor: Double(Self.creditsPerDash))
            } ?? "not known yet"
            Text(
                "Available shielded: \(available). The whole denomination "
                + "leaves the pool; the metered fee is taken FROM it (the new "
                + "identity starts at denomination − fee), and any excess "
                + "spent value returns to the pool as change. The Halo 2 proof "
                + "takes tens of seconds — registration continues under "
                + "Pending Registrations if you dismiss this sheet."
            )
        }
    }

    private var walletlessSection: some View {
        Section {
            PlainTextEditor(text: $walletlessProof, textStyle: .footnote)
                .frame(minHeight: 120)
        } header: {
            Text("Asset Lock Proof")
        } footer: {
            Text("Paste the raw proof as base64 or hex.")
        }
    }

    /// What the two extra keys cost, by funding source. A Core-funded
    /// identity's minimum, which Rust gives under Amount, includes them; a
    /// Platform-address one pays them in its registration fee; the shielded
    /// path spends a FIXED denomination and meters the fee FROM it.
    private var dashpayKeysCostNote: String {
        if fundingSelection == .shieldedBalance {
            return "The two extra keys add their per-key creation cost to the metered fee taken from the chosen denomination."
        }
        if selectedCoreAccount != nil {
            return "They raise the asset-lock minimum; the minimum under Amount includes them."
        }
        return "Their creation cost is part of the registration fee."
    }

    /// Toggle for the optional DashPay encryption/decryption key
    /// pair, shown where Rust says the network takes it
    /// (`classicalDashPayKeysNow`). Default-on because DashPay is a
    /// first-class feature in this app and registering the keys
    /// after-the-fact requires another state transition (Add Identity
    /// Key). Where the network does not take the pair (protocol version
    /// 16 on) there is no toggle, only a note; while Rust has not
    /// answered, a progress row; when it could not answer, the toggle
    /// with the error, and the wallet decides at Create.
    @ViewBuilder
    private var dashpayKeysSection: some View {
        // Only meaningful for a new identity of a wallet: a resume
        // registers no pair and a walletless creation derives no keys.
        if case .wallet = walletSelection,
           fundingSelection != .unusedAssetLock {
            Section {
                switch classicalDashPayKeysNow {
                case .answered(_, takesIt: true):
                    Toggle("Register DashPay keys", isOn: $addDashPayKeys)
                case .answered(_, takesIt: false):
                    Text(
                        "On this network a new identity registers the keys Rust gives it for key exchanges "
                            + "instead of the classical DashPay encryption and decryption keys, so there is "
                            + "nothing to choose."
                    )
                    .font(.footnote)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("createIdentity.dashpayKeys.notTaken")
                case .notAsked, .loading:
                    HStack(spacing: 8) {
                        ProgressView()
                        Text("Checking whether this network takes the DashPay keys")
                            .font(.footnote)
                            .foregroundColor(.secondary)
                    }
                    .accessibilityIdentifier("createIdentity.dashpayKeys.checking")
                case .failed(_, let message):
                    Toggle("Register DashPay keys", isOn: $addDashPayKeys)
                    Text(message)
                        .font(.footnote)
                        .foregroundColor(.red)
                        .accessibilityIdentifier("createIdentity.dashpayKeys.error")
                    Text("The keys Rust derives at Create decide whether the pair is added.")
                        .font(.footnote)
                        .foregroundColor(.secondary)
                }
            } header: {
                Text("DashPay Support")
            } footer: {
                if showsDashPayKeysToggle {
                    Text(
                        addDashPayKeys
                        ? "Registers 2 additional keys at registration: one Encryption + one Decryption (both MEDIUM security, ECDSA secp256k1, bound to the DashPay system contract's `contactRequest` document type). Required for sending and accepting friend requests, sending payments to contacts, and DashPay profile flows. \(dashpayKeysCostNote)"
                        : "The identity will register only its own keys, the set the network's protocol version gives a new identity. You can add DashPay encryption/decryption keys later via Add Identity Key on the identity detail screen, but flows like Add Friend won't work until those keys exist."
                    )
                }
            }
        }
    }

    /// Whether `dashpayKeysSection` shows the toggle: Rust answered that the
    /// network takes the pair, or could not answer.
    private var showsDashPayKeysToggle: Bool {
        switch classicalDashPayKeysNow {
        case .answered(_, takesIt: true), .failed:
            return true
        case .answered(_, takesIt: false), .notAsked, .loading:
            return false
        }
    }

    /// A completed registration with no controller (Platform payment).
    private func createdSection(_ identityId: Data, identityIndex: UInt32?) -> some View {
        Section {
            Label("Identity created", systemImage: "checkmark.seal.fill")
                .foregroundColor(.green)
                .font(.headline)
            Text(identityId.toBase58String())
                .font(.system(.caption, design: .monospaced))
                .foregroundColor(.secondary)
                .textSelection(.enabled)
            if let identityIndex {
                identitySlotRow(identityIndex)
            }
            Button("Done") { dismiss() }
        }
    }

    /// The slot a registration in progress registers at: the one the wallet
    /// picked for a new identity, or a resumed lock's own.
    private func identitySlotSection(_ identityIndex: UInt32) -> some View {
        Section {
            identitySlotRow(identityIndex)
        }
    }

    private func identitySlotRow(_ identityIndex: UInt32) -> some View {
        summaryRow("Identity Slot", value: "#\(identityIndex)")
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("createIdentity.identitySlot")
    }

    /// A held Platform-payment failure: what it says, and the confirmed
    /// release when it has no lock to resume.
    @ViewBuilder
    private var platformPaymentHoldSection: some View {
        if let failure = platformPaymentFailure, failure.holdsSlot {
            Section("Registration on hold") {
                Text(failure.title)
                    .font(.headline)
                Text(failure.message)
                    .font(.caption)
                    .foregroundColor(.secondary)
                ReleasePaymentHoldButton(failure: failure) {
                    platformPaymentFailure = nil
                }
            }
        }
    }

    /// An earlier registration that holds the slot this submission asked
    /// for: why nothing started, and its confirmed release when it has no
    /// lock to resume.
    @ViewBuilder
    private var registrationHoldSection: some View {
        if let hold = registrationHold, let walletId = selectedWalletId {
            Section("Registration on hold") {
                Text(hold.failure.title)
                    .font(.headline)
                Text(hold.message)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("createIdentity.hold")
                ReleasePaymentHoldButton(failure: hold.failure) {
                    walletManager.registrationCoordinator.release(
                        walletId: walletId,
                        identityIndex: hold.identityIndex
                    )
                    registrationHold = nil
                }
            }
        }
    }

    private var submitSection: some View {
        // The active progress / success / error UI lives on the
        // pushed `RegistrationProgressView` destination, NOT
        // inline. Once `submit()` spawns a controller and flips
        // `showProgressDestination` to true, the user is navigated
        // there and this form steps off-screen.
        Section {
            Button {
                submit()
            } label: {
                HStack {
                    if isCreating {
                        ProgressView()
                            .controlSize(.small)
                            .tint(.white)
                        Text("Creating Identity…")
                    } else {
                        Text("Create Identity")
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .disabled(
                !canSubmit || isCreating
                    || registrationHold != nil
                    || !PaymentFailure.permitsFreshPayment(after: platformPaymentFailure)
            )
        }
    }

    // `successSection` was removed when the dedicated
    // `RegistrationProgressView` destination took ownership of the
    // success / failure terminal UI (including the "View Identity"
    // navigation). The form here is input-only; submission pushes
    // to the progress destination, which renders the post-
    // registration state.

    // MARK: - Derived state

    /// Whether the current selection is complete enough that the
    /// submit button should light up. Non-empty hex / base64 content
    /// in the walletless path, or a concrete account + funding choice
    /// on the wallet path (the wallet picks a new identity's slot at
    /// Create). For the Platform-payment path we additionally require a
    /// positive amount that doesn't exceed the account balance.
    private var canSubmit: Bool {
        switch (walletSelection, fundingSelection) {
        case (.walletless, _):
            return !walletlessProof
                .trimmingCharacters(in: .whitespacesAndNewlines)
                .isEmpty
        case (.wallet(let walletId), .some):
            // The resume path is bound to the lock's original
            // identity-index slot. Resume specifically needs the slot to
            // NOT have a `PersistentIdentity`: the cross-wallet
            // anti-join in `IdentitiesContentView` already filtered
            // for that on the row the user tapped Resume on, so
            // we trust the lock's slot.
            if fundingSelection == .unusedAssetLock {
                // Resolve the id to a live row before enabling
                // submit — the row could have been deleted between
                // Path B's init-seed and now (e.g. another flow
                // consumed the same outpoint, or SwiftData pruning
                // collapsed it). Submitting with a stale id would
                // fall into the dispatch's "not yet supported"
                // branch and show a confusing error.
                return selectedAssetLock != nil
            }
            if let account = selectedPlatformAccount {
                guard let credits = parsedAmountCredits else { return false }
                return credits > 0 && credits <= accountBalance(account)
            }
            if let account = selectedCoreAccount {
                guard let duffs = parsedAmountDuffs, duffs <= coreAccountBalanceDuffs(account) else {
                    return false
                }
                // Rust refuses an amount below the keys' minimum before any
                // asset lock is built (code 100). Below the minimum it gave,
                // the button is off so no key is derived for that refusal;
                // while the minimum is unknown, Rust's refusal is the check.
                // Within a Core balance the amount in credits cannot overflow.
                guard case .loaded(_, _, let minimumCredits) = fundingMinimum else { return true }
                return duffs * IdentityRegistrationFunding.creditsPerDuff >= minimumCredits
            }
            if fundingSelection == .shieldedBalance {
                // Re-check availability (the bound wallet / balance could
                // have changed since the option was rendered), require a
                // chosen denomination still in the live version-gated set
                // (a protocol-version refresh can retire the picked value
                // mid-session), and that the pool still covers it.
                guard shieldedOptionAvailable(for: walletId) else { return false }
                guard let denomination = selectedDenomination,
                      shieldedIdentityCreateDenominations.contains(denomination)
                else { return false }
                return denomination <= shieldedPoolBalance(for: walletId)
            }
            return false
        default:
            return false
        }
    }

    // MARK: - Submit

    /// Dispatches identity registration to the correct funding path.
    /// Platform-Payment funding uses `registerIdentityFromAccountAddresses`;
    /// Core / CoinJoin funding uses `registerIdentityWithFunding`
    /// (asset-lock proof built Rust-side from wallet UTXOs); unused
    /// asset-lock resume uses `resumeIdentityWithAssetLock`; and the
    /// Shielded Balance path uses `shieldedIdentityCreateFromPool`
    /// (Type-20, spends a fixed denomination from the Orchard pool).
    /// The walletless raw-proof branch stays disabled via `canSubmit`
    /// until its FFI entry point lands.
    private func submit() {
        Keyboard.close()
        // A held Platform-payment failure refuses every new registration
        // from this form, checked before any key is persisted.
        if let failure = platformPaymentFailure,
           !PaymentFailure.permitsFreshPayment(after: failure) {
            submitError = .init(title: failure.title, message: failure.message)
            return
        }
        // A rebuild counts every in-flight registration, whatever funds it,
        // before it stops SPV, so none may start once the rebuild has
        // reserved its slot. Checked before any key is persisted.
        if let refusal = AppState.fundingRefusal(isRebuildingSdk: platformState.isRebuildingSdk) {
            submitError = .init(message: refusal)
            return
        }
        guard case .wallet(let walletId) = walletSelection else {
            submitError = .init(message: "Selection is incomplete.")
            return
        }
        // The Rust manager holds every loaded wallet — route by id
        // rather than assuming a single active wallet. If the
        // selected wallet isn't loaded (create flow never ran /
        // restore failed) we surface a concrete error.
        guard let managedWallet = walletManager.wallet(for: walletId) else {
            submitError = .init(message: "The selected wallet isn't loaded. Try restoring it from the wallets list first.")
            return
        }
        // Identity registration goes through the Swift `KeychainSigner`
        // now: every state-transition signature crosses the FFI via
        // the signer's vtable, so the BIP-39 mnemonic stays in
        // Keychain (not handed across the FFI).
        //
        // We pre-persist ONLY the identity-key private keys, looked
        // up by pubkey bytes (the identity-key dispatch). Identity keys
        // ARE meant to live in the Keychain as primary storage —
        // they are not seed-derived afresh per request, but read
        // back from the Keychain by the trampoline.
        //
        // Platform-address private keys (the `key_type == 0xFF`
        // dispatch) are NOT pre-persisted. The trampoline derives
        // them on demand per signing call from `(mnemonic, path)`
        // via `dash_sdk_sign_with_mnemonic_and_path` and zeroes the
        // buffers immediately. The mnemonic stays in Keychain; the
        // derivation path lives on `PersistentPlatformAddress`.
        let signer = KeychainSigner(modelContainer: modelContext.container, network: platformState.currentNetwork)
        // What this submission was started with. The pickers stay live
        // while the keys are derived, and keys derived for one selection
        // are never submitted with another.
        let submittedWallet = walletSelection
        let submittedFunding = fundingSelection
        let submittedDenomination = selectedDenomination
        // The user's DashPay choice, passed to the wallet, which adds the
        // classical pair only where the network takes it. A change of it
        // voids the keys.
        let choseDashPayKeys = userChoseDashPayKeys
        let network: Network = platformState.currentNetwork

        // Deriving the keys asks the network for its protocol version, so
        // it runs off the main actor (both wallet calls below are async);
        // the button shows progress meanwhile.
        isCreating = true
        Task { @MainActor in
            // Every check that does not need the keys runs first, before the
            // wallet provisions a slot, so its refusal leaves no slot held. The
            // amount the user approved is read once, before anything is awaited:
            // a minimum Rust gives while the keys are derived can fill a new
            // amount in (`loadFundingMinimum`), and this submission funds only
            // what the user saw.
            guard let plan = await submissionPlan(walletId: walletId, managedWallet: managedWallet) else {
                isCreating = false
                return
            }

            let identityIndex: UInt32
            let identityPubkeys: [ManagedPlatformWallet.IdentityPubkey]
            // The slot the wallet provisioned for this submission, given
            // back when nothing is registered there; `nil` for a resume,
            // whose slot is its lock's.
            let provisionedSlot: UInt32?
            do {
                if case .resumed(let lockSlot, _, _) = plan {
                    // Resume: the tracked lock fixes the slot, and the keys
                    // are the new identity's own at it, with no DashPay pair.
                    identityIndex = lockSlot
                    identityPubkeys = try await managedWallet.prePersistIdentityKeysForRegistration(
                        identityIndex: lockSlot
                    ).keys
                    provisionedSlot = nil
                } else {
                    // A new identity: one wallet call picks and holds the
                    // slot, decides the keys from the network's protocol
                    // version (the classical DashPay pair among them where
                    // the user chose it and the network takes it), stores
                    // each private key in the Keychain through the persister
                    // callback, and returns the slot with the rows, which
                    // are registered unchanged.
                    let provisioned = try await managedWallet.provisionNewIdentity(
                        withClassicalDashPayKeys: choseDashPayKeys
                    )
                    identityIndex = provisioned.identityIndex
                    identityPubkeys = provisioned.keys
                    provisionedSlot = provisioned.identityIndex
                }
            } catch {
                isCreating = false
                submitError = .init(
                    message: "Could not pre-derive identity keys: \(error.localizedDescription)"
                )
                return
            }

            // Until a registration is asked for, each refusal below gives
            // the wallet back the slot it provisioned (`abandonSubmission`),
            // so the next Create may take it again.
            //
            // The rebuild gate checked above is checked again: a rebuild
            // (a network switch among them) may have reserved its slot
            // while the keys were derived, and no registration starts
            // after that.
            if let refusal = AppState.fundingRefusal(isRebuildingSdk: platformState.isRebuildingSdk) {
                await abandonSubmission(
                    message: refusal,
                    provisionedSlot: provisionedSlot,
                    managedWallet: managedWallet
                )
                return
            }
            guard
                platformState.currentNetwork == network,
                walletSelection == submittedWallet,
                walletManager.wallet(for: walletId) === managedWallet,
                fundingSelection == submittedFunding,
                selectedDenomination == submittedDenomination,
                userChoseDashPayKeys == choseDashPayKeys
            else {
                await abandonSubmission(
                    message: "The selection or the wallet changed while the identity keys were "
                        + "derived. Check it and tap Create Identity again.",
                    provisionedSlot: provisionedSlot,
                    managedWallet: managedWallet
                )
                return
            }
            if case .coreFunded(_, let amountDuffs) = plan,
               let refusal = lateFundingMinimumRefusal(amountDuffs: amountDuffs) {
                await abandonSubmission(
                    message: refusal,
                    provisionedSlot: provisionedSlot,
                    managedWallet: managedWallet
                )
                return
            }

            // Each dispatch sets `isCreating` again once its registration
            // starts.
            isCreating = false

            // An attempt may have failed on this slot while the keys were
            // derived. A slot provisioned here is not given back, so the
            // next Create takes another one.
            registrationHold = walletManager.registrationCoordinator.holdAgainst(
                walletId: walletId,
                identityIndex: identityIndex,
                resuming: plan.resuming
            )
            guard registrationHold == nil else { return }

            // Dispatch by funding source.
            switch plan {
            case .platformPayment(let accountIndex, let amountCredits):
                submitPlatformPayment(
                    accountIndex: accountIndex,
                    amountCredits: amountCredits,
                    identityIndex: identityIndex,
                    identityPubkeys: identityPubkeys,
                    signer: signer,
                    managedWallet: managedWallet,
                    network: network
                )
            case .coreFunded(let accountIndex, let amountDuffs):
                submitCoreFunded(
                    accountIndex: accountIndex,
                    amountDuffs: amountDuffs,
                    walletId: walletId,
                    identityIndex: identityIndex,
                    identityPubkeys: identityPubkeys,
                    signer: signer,
                    managedWallet: managedWallet,
                    network: network
                )
            case .resumed(_, let txid, let vout):
                submitResumed(
                    txid: txid,
                    vout: vout,
                    walletId: walletId,
                    identityIndex: identityIndex,
                    identityPubkeys: identityPubkeys,
                    signer: signer,
                    managedWallet: managedWallet,
                    network: network
                )
            case .shieldedPool(let denomination, let fallbackAddressBytes):
                submitShieldedFunded(
                    denomination: denomination,
                    fallbackAddressBytes: fallbackAddressBytes,
                    walletId: walletId,
                    identityIndex: identityIndex,
                    identityPubkeys: identityPubkeys,
                    signer: signer,
                    network: network
                )
            }
        }
    }

    /// What this submission registers with, read from the form before any
    /// key is derived, or `nil` with `submitError` set when the form cannot
    /// be submitted as it is. Every check that does not need the keys runs
    /// here, so its refusal leaves no slot provisioned. The form is read
    /// before the one suspension, Rust's answer on the shielded pool's
    /// fallback address.
    private func submissionPlan(
        walletId: Data,
        managedWallet: ManagedPlatformWallet
    ) async -> SubmissionPlan? {
        if let account = selectedPlatformAccount {
            guard let amountCredits = parsedAmountCredits, amountCredits > 0 else {
                submitError = .init(message: "Enter a positive amount.")
                return nil
            }
            // The index, not the (mutable) `PersistentAccount` row, so the
            // async body captures a stable value.
            return .platformPayment(accountIndex: account.accountIndex, amountCredits: amountCredits)
        }
        if let account = selectedCoreAccount {
            guard let amountDuffs = parsedAmountDuffs, amountDuffs > 0 else {
                submitError = .init(message: "Enter a positive amount.")
                return nil
            }
            return .coreFunded(accountIndex: account.accountIndex, amountDuffs: amountDuffs)
        }
        if fundingSelection == .unusedAssetLock {
            guard let lock = selectedAssetLock else {
                submitError = .init(message: "The tracked asset lock is no longer available.")
                return nil
            }
            guard let outPoint = Self.parseOutPointHex(lock.outPointHex) else {
                submitError = .init(
                    message: "Tracked asset lock has a malformed outpoint and can't be resumed: \(lock.outPointHex)"
                )
                return nil
            }
            let plan = SubmissionPlan.resumed(
                identityIndex: UInt32(bitPattern: lock.identityIndexRaw),
                txid: outPoint.0,
                vout: outPoint.1
            )
            // The lock fixes the slot, so one an earlier registration holds
            // is refused here, before any key is derived.
            registrationHold = walletManager.registrationCoordinator.holdAgainst(
                walletId: walletId,
                identityIndex: UInt32(bitPattern: lock.identityIndexRaw),
                resuming: plan.resuming
            )
            return registrationHold == nil ? plan : nil
        }
        if fundingSelection == .shieldedBalance {
            guard let denomination = selectedDenomination else {
                submitError = .init(message: "Pick a shielded denomination first.")
                return nil
            }
            // The fallback failure address is REQUIRED for Type-20, and Rust
            // decides its type, so it is asked before any key is derived: a
            // refusal provisions nothing.
            switch await shieldedFallbackAddress(for: walletId, managedWallet: managedWallet) {
            case .refuse(let message):
                submitError = .init(message: message)
                return nil
            case .use(let fallbackAddressBytes):
                return .shieldedPool(denomination: denomination, fallbackAddressBytes: fallbackAddressBytes)
            }
        }
        submitError = .init(message: "Selected funding source is not yet supported.")
        return nil
    }

    /// Why the Core-funded amount the user approved is not sent: Rust's
    /// minimum for this selection arrived while the keys were derived (the
    /// DashPay choice's figure, late) and is above it. The user reviews the
    /// amount, which that answer filled in again unless they had typed over
    /// it, instead of this registration funding a different amount or being
    /// refused. `nil` when the amount may be sent.
    ///
    /// An amount below what the keys this registration carries need (Rust's
    /// set plus any DashPay pair) is otherwise refused by Rust before any
    /// asset lock is built (`PlatformWalletError.identityFundingBelowMinimum`,
    /// with its minimum), and shows as this registration's failure.
    private func lateFundingMinimumRefusal(amountDuffs: UInt64) -> String? {
        let (approvedCredits, overflowed) = amountDuffs.multipliedReportingOverflow(
            by: IdentityRegistrationFunding.creditsPerDuff
        )
        guard !overflowed,
              case .loaded(let request, _, let minimumCredits) = fundingMinimum,
              request == fundingMinimumRequest,
              approvedCredits < minimumCredits
        else { return nil }
        return "The minimum for these keys arrived while they were derived and is "
            + "above the amount you approved. Check the amount and tap Create Identity again."
    }

    /// Ends a submission that registers nothing, showing `message`. The slot
    /// the wallet provisioned for it (`provisionedSlot`) is given back first
    /// (`releaseProvisionedIdentitySlot`), so the next Create may take it
    /// again; a resume has none, as its slot is its lock's. Called only
    /// before any registration at the slot was asked for.
    private func abandonSubmission(
        message: String,
        provisionedSlot: UInt32?,
        managedWallet: ManagedPlatformWallet
    ) async {
        if let provisionedSlot {
            do {
                try await managedWallet.releaseProvisionedIdentitySlot(provisionedSlot)
            } catch {
                // A wallet removed meanwhile holds no slot any more.
                print("⚠️ could not give back identity slot \(provisionedSlot): \(error.localizedDescription)")
            }
        }
        isCreating = false
        submitError = .init(message: message)
    }

    /// Resume registration against an existing tracked asset lock.
    /// Same shape as `submitCoreFunded` — the only differences are
    /// (a) the body closure invokes
    /// `resumeIdentityWithAssetLock(...)` instead of
    /// `registerIdentityWithFunding(amountDuffs:...)`, and (b) the
    /// outpoint, which `submissionPlan` decoded from the lock row's
    /// display-order `outPointHex` to the raw 32-byte txid + u32 vout
    /// the FFI wants.
    private func submitResumed(
        txid txidRaw: Data,
        vout: UInt32,
        walletId: Data,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner,
        managedWallet: ManagedPlatformWallet,
        network: Network
    ) {
        isCreating = true

        let coordinator = walletManager.registrationCoordinator
        let controller = coordinator.startRegistration(
            walletId: walletId,
            identityIndex: identityIndex,
            // Names the lock this body resumes, so a slot whose failure
            // holds that lock may restart through it (and only it).
            resuming: .resuming(txid: txidRaw, vout: vout),
            body: {
                let (identityId, _) = try await managedWallet.resumeIdentityWithAssetLock(
                    outPointTxid: txidRaw,
                    outPointVout: vout,
                    identityIndex: identityIndex,
                    identityPubkeys: identityPubkeys,
                    signer: signer
                )
                return identityId
            }
        )

        self.activeController = controller
        observeController(
            controller,
            identityIndex: identityIndex,
            network: network
        )
    }

    /// Shielded-pool funded registration (Type-20
    /// IdentityCreateFromShieldedPool). Spends a fixed denomination from
    /// the wallet's bound Orchard pool to fund a brand-new identity.
    ///
    /// Same coordinator-hosted shape as `submitCoreFunded` /
    /// `submitResumed`: the body closure runs
    /// `walletManager.shieldedIdentityCreateFromPool` (returns the new
    /// identity id directly) and `observeController` drives the shared
    /// `persistCreatedIdentity` side-effect.
    /// The coordinator host matters MORE here than the other paths — the
    /// Halo 2 proof takes tens of seconds, so a controller that survives
    /// sheet dismissal (and shows under Pending Registrations) is the
    /// right shape.
    ///
    /// Uses ZIP-32 account 0 (the app's shielded flows are account-0
    /// default). The Rust wrapper registers the proof-verified identity
    /// at `identityIndex` on success, so the `PersistentIdentity` row is
    /// created by the persister callbacks before `persistCreatedIdentity`
    /// patches its UI-only fields — same as the address-funded path.
    ///
    /// `denomination` and `fallbackAddressBytes` (the REQUIRED Type-20
    /// creation-failure fallback, whose type Rust decided) are what
    /// `submissionPlan` read before any key was derived.
    private func submitShieldedFunded(
        denomination: UInt64,
        fallbackAddressBytes: Data,
        walletId: Data,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner,
        network: Network
    ) {
        isCreating = true

        let coordinator = walletManager.registrationCoordinator
        // Captured locally so the escaping body holds its own reference
        // rather than re-reading the view's `walletManager` property from
        // another isolation domain (mirrors how the other submit paths
        // capture `managedWallet`).
        let manager = walletManager
        let controller = coordinator.startRegistration(
            walletId: walletId,
            identityIndex: identityIndex,
            fundingKind: .shieldedPool,
            body: {
                // `shieldedIdentityCreateFromPool` lives on the manager
                // (it's wallet-id-routed, unlike the per-wallet
                // `ManagedPlatformWallet` registration methods) and
                // returns the new identity id directly. Account 0 = the
                // app's shielded default.
                let identityId = try await manager.shieldedIdentityCreateFromPool(
                    walletId: walletId,
                    resolver: MnemonicResolver(),
                    account: 0,
                    identityIndex: identityIndex,
                    identityPubkeys: identityPubkeys,
                    denomination: denomination,
                    sendToAddressOnCreationFailure: fallbackAddressBytes,
                    identitySigner: signer
                )
                return identityId
            }
        )

        self.activeController = controller
        observeController(
            controller,
            identityIndex: identityIndex,
            network: network
        )
    }

    /// Platform-Payment funded registration. The wallet selects the
    /// selected account's addresses, post-quantum ones included, that
    /// give the new identity the amount and keep the registration fee on the address that pays it.
    /// `amountCredits` is the positive amount `submissionPlan` read before
    /// anything was awaited.
    private func submitPlatformPayment(
        accountIndex: UInt32,
        amountCredits targetCredits: UInt64,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner,
        managedWallet: ManagedPlatformWallet,
        network: Network
    ) {
        isCreating = true

        Task {
            do {
                // Rust selects the inputs among the account's P2PKH and
                // P2PQKH addresses.
                let created = try await managedWallet.registerIdentityFromAccountAddresses(
                    accountIndex: accountIndex,
                    amountCredits: targetCredits,
                    identityIndex: identityIndex,
                    identityPubkeys: identityPubkeys,
                    identitySigner: signer,
                    addressSigner: signer
                )

                await MainActor.run {
                    self.platformPaymentFailure = nil
                    recordCreatedIdentity(
                        identityId: created.identityId,
                        identityIndex: identityIndex,
                        network: network
                    )
                    self.isCreating = false
                }
            } catch {
                // A failed registration reads by Rust's payment class and
                // is kept, so a holding one refuses the next submit; an
                // error that is not an SDK error shows as its own message
                // and keeps any hold.
                let failure = PaymentFailure.ofPayment(error)
                await MainActor.run {
                    self.platformPaymentFailure = PaymentFailure.keptAfter(
                        self.platformPaymentFailure,
                        error: error
                    )
                    self.submitError = failure.map { SubmitError(title: $0.title, message: $0.message) }
                        ?? SubmitError(message: error.localizedDescription)
                    self.isCreating = false
                }
            }
        }
    }

    /// Core BIP44-standard funded registration. Rust builds an
    /// asset-lock transaction from the *selected* BIP44 standard
    /// account's UTXOs (the picker is restricted to BIP44 standard
    /// only — see `isFundingAccount` for the predicate), broadcasts
    /// it, waits for the instant-send lock, and submits the
    /// IdentityCreate state transition.
    ///
    /// Iter 3 swap (the previous iter-1 path was a single in-flight
    /// spinner inside this view): the FFI call moves to a
    /// `RegistrationCoordinator`-hosted `IdentityRegistrationController`
    /// hung off the `PlatformWalletManager`. The view binds the
    /// "Registering…" indicator to the controller's `phase` so
    /// dismissing the sheet doesn't abort the registration —
    /// `RegistrationProgressView` can be opened from the home /
    /// identities tab to follow the same controller through.
    ///
    /// `amountDuffs` is the positive amount `submissionPlan` read before
    /// anything was awaited, and the only one this funds: the field may have
    /// been filled in again since (`lateFundingMinimumRefusal`).
    private func submitCoreFunded(
        accountIndex: UInt32,
        amountDuffs: UInt64,
        walletId: Data,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner,
        managedWallet: ManagedPlatformWallet,
        network: Network
    ) {
        isCreating = true

        // Reuse an existing controller for this slot if one is in
        // flight (the coordinator's single-flight gate makes the
        // re-submit a no-op at the controller layer), otherwise
        // spawn a fresh one. The persistence side-effect
        // (`persistCreatedIdentity`) lives
        // here in the view so we still have access to
        // `modelContext` / `platformState`; the controller's body
        // is responsible only for the FFI call + the success
        // identifier.
        let coordinator = walletManager.registrationCoordinator
        let controller = coordinator.startRegistration(
            walletId: walletId,
            identityIndex: identityIndex,
            body: {
                let (identityId, _) = try await managedWallet.registerIdentityWithFunding(
                    amountDuffs: amountDuffs,
                    accountIndex: accountIndex,
                    identityIndex: identityIndex,
                    identityPubkeys: identityPubkeys,
                    signer: signer
                )
                return identityId
            }
        )

        // Stash the controller; setting it flips the body to the
        // inline progress + terminal section in place of the
        // form. The controller's canonical lifetime owner is
        // `walletManager.registrationCoordinator` — if the user
        // dismisses the sheet mid-flight, the same controller is
        // reachable via the "Pending Registrations" row on the
        // Identities tab.
        self.activeController = controller

        // Observe phase transitions to mirror onto this view's
        // local success / error state. The controller stays in the
        // coordinator independently of this view's lifetime, so
        // the same flow remains reachable from
        // `RegistrationProgressView` after dismissal.
        observeController(
            controller,
            identityIndex: identityIndex,
            network: network
        )
    }

    /// Bridge a controller's phase transitions to this view's
    /// `createdIdentityId` / `submitError` / `isCreating` state.
    /// The observer task auto-cancels when this view deallocates
    /// (Swift task lifecycle on the captured `self`), but the
    /// controller itself outlives the view.
    private func observeController(
        _ controller: IdentityRegistrationController,
        identityIndex: UInt32,
        network: Network
    ) {
        Task {
            for await phase in phaseStream(controller: controller) {
                switch phase {
                case .completed(let identityId):
                    recordCreatedIdentity(
                        identityId: identityId,
                        identityIndex: identityIndex,
                        network: network
                    )
                    self.isCreating = false
                    // Do NOT clear `activeController` here — the
                    // pushed `RegistrationProgressView` destination
                    // is bound to `if let controller = activeController`,
                    // so nilling it tears the destination down and
                    // SwiftUI pops back to the form before the user
                    // sees the success state. The controller lives
                    // on `walletManager.registrationCoordinator`
                    // anyway and is purged by the coordinator's
                    // ~30 s post-completion retention.
                    return
                case .failed(let failure):
                    self.submitError = .init(title: failure.title, message: failure.message)
                    self.isCreating = false
                    // Same rationale as `.completed`: keep the
                    // controller so the destination can render
                    // the inline failure state.
                    return
                case .unconfirmed:
                    // The transition may have reached a node; its result is not
                    // proved, and the identity may already be live on chain. The
                    // wallet keeps the slot held for this run (a failure that
                    // may have sent something ends no hold), and after a
                    // restart skips it once Platform has the identity; the
                    // live `.unconfirmed` controller and the dismissibility
                    // gate in `PendingRegistrationsList` keep it on screen. We do NOT
                    // persist a `PersistentIdentity` row here: the
                    // proof-verified identity wasn't returned; the next sync
                    // writes the row once the identity is confirmed on chain.
                    self.isCreating = false
                    return
                default:
                    continue
                }
            }
        }
    }

    /// Poll the controller's `phase` until it reaches a terminal
    /// state (`.completed` / `.failed`) and yield each transition.
    /// Combine's `$phase.values` would be more idiomatic, but
    /// `AnyCancellable` isn't `Sendable` and the @Sendable closure
    /// of `AsyncStream`'s builder rejects it. A small polling loop
    /// avoids the bridge entirely.
    private func phaseStream(
        controller: IdentityRegistrationController
    ) -> AsyncStream<IdentityRegistrationController.Phase> {
        AsyncStream { continuation in
            Task { @MainActor in
                var lastEmitted: IdentityRegistrationController.Phase? = nil
                while !Task.isCancelled {
                    let phase = controller.phase
                    if phase != lastEmitted {
                        continuation.yield(phase)
                        lastEmitted = phase
                    }
                    switch phase {
                    case .completed, .failed, .unconfirmed:
                        continuation.finish()
                        return
                    default:
                        break
                    }
                    try? await Task.sleep(nanoseconds: 100_000_000)
                }
                continuation.finish()
            }
        }
    }

    /// Patch the UI-only fields on the newly-registered identity's
    /// `PersistentIdentity` row.
    ///
    /// `IdentityManager::add_identity` on the Rust side already
    /// emitted an `IdentityChangeSet` + `IdentityKeysChangeSet`
    /// during `registerIdentityFromAddresses`, so by the time we
    /// land here the `PersistentIdentity` + `PersistentPublicKey`
    /// rows already exist (written by the
    /// `on_persist_identities_fn` / `on_persist_identity_keys_fn`
    /// persister callbacks — see
    /// `PlatformWalletPersistenceHandler.persistIdentities` /
    /// `persistIdentityKeys`). What the Rust callback can't know:
    ///
    /// - `network` — the persister is wallet-id-keyed; the wallet's
    ///   network isn't threaded through the callback today, so the
    ///   row inherits whatever default the persister wrote. We stamp
    ///   the caller-supplied value here.
    /// - `identityType` — fresh identities from
    ///   `register_from_addresses` are always user identities, but
    ///   the Rust-side type system doesn't carry the enum; stamp
    ///   `.user` here explicitly.
    ///
    /// This replaces the prior full-insert path that also wrote
    /// balance/revision/keys. Those fields are now Rust-authoritative
    /// (the SDK returns the post-transition balance, which Rust
    /// persists — the old `initialCreditBalance` parameter was a
    /// stale pre-submit estimate).
    ///
    /// Private-key material stays out of the Keychain here. The
    /// authentication keys are seed-derived at DIP-9 paths, so the
    /// Rust persister emits them as `AtWalletDerivationPath`
    /// variants that flow through the callback as namespaced
    /// `"derived:<path>"` identifiers — no Keychain write needed.
    private func persistCreatedIdentity(
        identityId: Data,
        network: Network
    ) throws {
        let descriptor = FetchDescriptor<PersistentIdentity>(
            predicate: #Predicate { $0.identityId == identityId }
        )
        guard let row = try modelContext.fetch(descriptor).first else {
            // Row hasn't landed yet — shouldn't happen in
            // production (Rust emits the changeset before the
            // registration FFI returns), but if the persister
            // callback isn't wired the UI-side fields stay unset
            // until a subsequent refresh. Log + fall through so the
            // registration doesn't fail.
            print("⚠️ persistCreatedIdentity: no PersistentIdentity row for \(identityId.toHexString()) — persister callback likely not wired")
            return
        }
        row.network = network
        row.identityType = SwiftDashSDK.IdentityType.user.rawValue
        row.lastUpdated = Date()
    }

    /// Records a registration that succeeded. A local save that fails is
    /// reported as that, never as a failed registration, and the form stays
    /// closed (`createdIdentityId`): the payment went through.
    private func recordCreatedIdentity(
        identityId: Data,
        identityIndex: UInt32,
        network: Network
    ) {
        createdIdentityId = identityId
        createdIdentityIndex = identityIndex
        do {
            try persistCreatedIdentity(identityId: identityId, network: network)
            try modelContext.save()
        } catch {
            submitError = .init(
                title: "Identity created",
                message: "The identity was registered, but this device could not save its details: "
                    + error.localizedDescription
            )
        }
    }

    /// The currently-selected Platform Payment account, if any.
    /// Everything downstream (amount section, inputs builder, submit
    /// gate) keys off this.
    private var selectedPlatformAccount: PersistentAccount? {
        guard
            case .account(let persistentId) = fundingSelection,
            let account = allAccounts.first(where: {
                $0.persistentModelID == persistentId
            }),
            account.accountType == 14
        else {
            return nil
        }
        return account
    }

    /// The tracked asset lock the user picked in the resume flow.
    /// Looked up via `persistentModelID` so it stays valid even if
    /// the row's mutable fields (status, updatedAt) tick after
    /// selection.
    private var selectedAssetLock: PersistentAssetLock? {
        guard let id = selectedAssetLockId else { return nil }
        return allAssetLocks.first { $0.persistentModelID == id }
    }

    /// The currently-selected Core BIP44 standard account, if any.
    /// Used for the Core-funded identity-creation path.
    ///
    /// Restricted to BIP44 standard accounts (`accountType == 0` AND
    /// `standardTag == 0`) — the Rust side
    /// (`create_funded_asset_lock_proof`) only supports BIP44 standard
    /// today, so CoinJoin (`accountType == 1`) and BIP32
    /// (`standardTag == 1`) are intentionally excluded as funding
    /// sources for new-identity registration.
    private var selectedCoreAccount: PersistentAccount? {
        guard
            case .account(let persistentId) = fundingSelection,
            let account = allAccounts.first(where: {
                $0.persistentModelID == persistentId
            }),
            account.accountType == 0,
            account.standardTag == 0
        else {
            return nil
        }
        return account
    }

    /// Raw credit balance across all addresses in a PlatformPayment
    /// account, P2PKH and P2PQKH.
    private func accountBalance(_ account: PersistentAccount) -> UInt64 {
        accountFunds(account).total
    }

    private func accountFunds(_ account: PersistentAccount) -> PlatformAccountFunds {
        platformFunds(for: account.wallet.walletId)[account.accountIndex]
            ?? PlatformAccountFunds(accountIndex: account.accountIndex, classical: 0, postQuantum: 0)
    }

    /// Credits of the wallet's Platform Payment accounts over both address
    /// types, by account index: P2PKH from the SwiftData rows, P2PQKH from
    /// the records Rust last held.
    private func platformFunds(for walletId: Data) -> [UInt32: PlatformAccountFunds] {
        let classical: [OwnPlatformFunds.Entry] = allAccounts
            .filter { $0.wallet.walletId == walletId && $0.accountType == 14 }
            .flatMap { account in
                account.platformAddresses.map {
                    (accountIndex: account.accountIndex, credits: $0.balance)
                }
            }
        return OwnPlatformFunds.byAccount(
            classical: classical,
            postQuantum: OwnPlatformFunds.postQuantumEntries(postQuantumRecords)
        )
    }

    /// Reads the P2PQKH records Rust holds now for the selected wallet. No
    /// network call.
    private func loadPostQuantumRecords() {
        guard let walletId = selectedWalletId else {
            postQuantumRecords = []
            return
        }
        postQuantumRecords = OwnPlatformFunds.postQuantumRecords(
            walletManager: walletManager,
            walletId: walletId
        )
    }

    /// REQUIRED Type-20 fallback failure address for `walletId`, as raw
    /// `PlatformAddress` storage bytes. If identity creation fails a
    /// stateful check (a pubkey hash already registered to another
    /// identity) the spend is still finalized and the value lands at this
    /// address minus a penalty — it's bound into the transition sighash,
    /// so it can't be redirected after signing.
    ///
    /// Rust decides the address type: it is asked for the wallet's P2PQKH
    /// receive address, which it offers from protocol version 16 (the
    /// protocol then refuses a P2PKH fallback). Only when it says the
    /// network has no such addresses is a P2PKH row used. No address means
    /// the submit is refused with the reason.
    private func shieldedFallbackAddress(
        for walletId: Data,
        managedWallet: ManagedPlatformWallet
    ) async -> ShieldedCreationFallbackAddress {
        let account = allAccounts.first(where: {
            $0.wallet.walletId == walletId && $0.accountType == 14
        })
        let classicalBytes = classicalFallbackAddressBytes(of: account)
        let accountIndex = account?.accountIndex
            ?? ManagedPlatformAddressWallet.defaultP2pqkhAccountIndex
        let offer: Result<ManagedPlatformAddressWallet.P2pqkhAddress, Error>
        var addressesToDerive: UInt64?
        do {
            offer = .success(
                try await managedWallet.platformAddressWallet()
                    .p2pqkhReceiveAddress(accountIndex: accountIndex))
        } catch {
            offer = .failure(error)
        }
        if case .unavailable = OwnFundingRecipient.resolved(offer: offer, addressesToDerive: nil) {
            addressesToDerive = try? await managedWallet.platformAddressWallet()
                .p2pqkhAddressesToDerive()
        }
        return ShieldedCreationFallbackAddress.decide(
            recipient: OwnFundingRecipient.resolved(
                offer: offer, addressesToDerive: addressesToDerive),
            postQuantumBytes: { $0.destination.storageBytes },
            classicalBytes: classicalBytes
        )
    }

    /// The account's lowest-`addressIndex` P2PKH row as
    /// `Data([row.addressType]) + row.addressHash`, the `(addressType,
    /// hash)` pairing the row stores, so the encoding matches
    /// `PlatformAddress.toBytes()`. `nil` when there is none.
    private func classicalFallbackAddressBytes(of account: PersistentAccount?) -> Data? {
        guard let row = account?.platformAddresses
            .min(by: { $0.addressIndex < $1.addressIndex })
        else {
            return nil
        }
        return Data([row.addressType]) + row.addressHash
    }

    /// Whether the `.shieldedBalance` funding option should be offered
    /// for `walletId`. Requires ALL of:
    ///   - the wallet is engine-bound (its default Orchard address
    ///     resolves), so ANY loaded+bound wallet qualifies — not just
    ///     the single UI mirror (`boundWalletId`),
    ///   - this wallet's own unspent pool balance > 0.
    /// The Type-20 fallback platform address is asked of Rust at submit
    /// (`shieldedFallbackAddress`), which refuses without one.
    private func shieldedOptionAvailable(for walletId: Data) -> Bool {
        // Engine-bound (address resolves) + this wallet's own unspent
        // pool balance > 0.
        // No longer gated on the single UI mirror (`boundWalletId`), so
        // ANY loaded+bound wallet can fund from its own pool.
        shieldedFundingEligible(for: walletId)
            && shieldedPoolBalance(for: walletId) > 0
    }

    /// Whether the wallet meets every shielded funding condition except the
    /// balance: engine-bound (its default Orchard address resolves).
    private func shieldedFundingEligible(for walletId: Data) -> Bool {
        (try? walletManager.shieldedDefaultAddress(
            walletId: walletId,
            account: 0
        )) != nil
    }

    /// Whether the shielded option is missing only because the wallet's
    /// shielded balance is not known yet, so the section can say so.
    private func shieldedBalancePending(for walletId: Data) -> Bool {
        knownShieldedPoolBalance(for: walletId) == nil && shieldedFundingEligible(for: walletId)
    }

    /// Per-wallet shielded funding balance: account 0's spendable credits
    /// as Rust pushes them, because shielded identity funding spends from
    /// account 0. Read per wallet from `walletManager.shieldedBalances`
    /// (rather than the single-mirror `shieldedService.shieldedBalance`),
    /// so it is correct for ANY loaded wallet, not just the mirror's
    /// `firstWallet`. Not known yet counts as 0, so the shielded option is
    /// not offered.
    private func shieldedPoolBalance(for walletId: Data) -> UInt64 {
        knownShieldedPoolBalance(for: walletId) ?? 0
    }

    /// Account 0's spendable credits, or `nil` while not known yet.
    private func knownShieldedPoolBalance(for walletId: Data) -> UInt64? {
        walletManager.spendableShieldedCredits(walletId: walletId, account: 0)
    }

    /// The wallet id currently chosen in the source-wallet picker, or
    /// `nil` for the walletless / unselected states. Lets standalone
    /// funding sub-sections (`shieldedDenominationSection`) resolve the
    /// per-wallet shielded pool without each threading `walletId`
    /// through the `@ViewBuilder` call chain.
    private var selectedWalletId: Data? {
        if case .wallet(let walletId) = walletSelection { return walletId }
        return nil
    }

    /// Spendable balance (duffs) for a Core / CoinJoin account.
    /// Reads live FFI-backed balance from the platform-wallet manager
    /// (the SwiftData per-account `balanceConfirmed` scalar isn't
    /// maintained by the persister — `AccountDetailView.balanceCard`
    /// uses the same live source). Returns 0 if no match.
    private func coreAccountBalanceDuffs(_ account: PersistentAccount) -> UInt64 {
        let balances = walletManager.accountBalances(for: account.wallet.walletId)
        guard let match = balances.first(where: { b in
            UInt32(b.typeTag) == account.accountType
                && b.standardTag == account.standardTag
                && b.index == account.accountIndex
        }) else {
            return 0
        }
        return match.confirmed + match.unconfirmed
    }

    /// Default amount string (DASH) for the amount field.
    /// Platform Payment → empty: the user types an amount below the balance.
    /// Core → `IdentityRegistrationFunding.prefillDuffs` of Rust's minimum
    /// once it is known for the current request, empty until then
    /// (`loadFundingMinimum` fills it in when Rust answers).
    private func defaultAmountString(for funding: FundingSelection?) -> String {
        guard
            case .account(let persistentId) = funding,
            let account = allAccounts.first(where: {
                $0.persistentModelID == persistentId
            })
        else {
            return ""
        }
        switch account.accountType {
        case 14:
            // Nothing is filled in: the fee is paid on top of the amount,
            // so the whole balance is never an amount the wallet accepts.
            return ""
        case 0, 1:
            guard case .loaded(let request, let minimumDuffs, _) = fundingMinimum,
                  request == fundingMinimumRequest
            else { return "" }
            return IdentityRegistrationFunding.dashText(
                duffs: IdentityRegistrationFunding.prefillDuffs(minimumDuffs: minimumDuffs)
            )
        default:
            return ""
        }
    }

    /// Parse the amount text back into credits. Returns `nil` on
    /// invalid / negative / overflow input.
    private var parsedAmountCredits: UInt64? {
        let trimmed = amountDash.trimmingCharacters(in: .whitespaces)
        guard let dash = Double(trimmed), dash.isFinite, dash > 0 else {
            return nil
        }
        // Round to nearest credit to avoid floating-point dust.
        let credits = (dash * Double(Self.creditsPerDash)).rounded()
        guard credits >= 1, credits <= Double(UInt64.max) else { return nil }
        return UInt64(credits)
    }

    /// Parse the amount text into Core duffs (1e8 per DASH). Used for
    /// the Core-funded identity path.
    private var parsedAmountDuffs: UInt64? {
        let trimmed = amountDash.trimmingCharacters(in: .whitespaces)
        guard let dash = Double(trimmed), dash.isFinite, dash > 0 else {
            return nil
        }
        let duffs = (dash * Double(Self.duffsPerDash)).rounded()
        guard duffs >= 1, duffs <= Double(UInt64.max) else { return nil }
        return UInt64(duffs)
    }

    // MARK: - Helpers

    private func walletLabel(for wallet: PersistentWallet) -> String {
        let trimmed = wallet.label.trimmingCharacters(in: .whitespaces)
        let base = trimmed.isEmpty ? shortWalletId(wallet.walletId) : trimmed
        return "\(base) (\(wallet.network?.displayName ?? "Unknown"))"
    }

    private func shortWalletId(_ walletId: Data) -> String {
        let prefix = walletId.prefix(4).map { String(format: "%02x", $0) }.joined()
        return prefix.isEmpty ? "Wallet" : "Wallet \(prefix)…"
    }

    /// Turn a wallet's PersistentAccounts into the funding-picker
    /// rows. Restricted to accounts that actually hold spendable
    /// funds — Core Standard (BIP44 / BIP32), CoinJoin, and
    /// PlatformPayment — AND filtered to a non-zero balance.
    /// Identity / provider / asset-lock-topup accounts are
    /// intentionally excluded; they aren't sources of funds. Empty
    /// accounts are filtered out rather than greyed, because
    /// SwiftUI's menu-style Picker strips visual-dim modifiers on
    /// child rows. Ordering matches `AccountListView`: BIP44 →
    /// PlatformPayment → BIP32 → CoinJoin.
    private func accountOptions(for walletId: Data) -> [FundingAccountOption] {
        // Live balances from the Rust side. The persister doesn't
        // maintain `PersistentAccount.balanceConfirmed`, so we read
        // from the platform-wallet manager (same source as
        // `AccountDetailView.balanceCard`).
        let liveBalances = walletManager.accountBalances(for: walletId)
        // Platform Payment credits over both address types.
        let platformAccountFunds = platformFunds(for: walletId)
        return allAccounts
            .filter { account in
                guard account.wallet.walletId == walletId else { return false }
                guard CreateIdentityView.isFundingAccount(account) else { return false }
                return CreateIdentityView.hasBalance(
                    account: account,
                    liveBalances: liveBalances,
                    platformFunds: platformAccountFunds
                )
            }
            .sorted { lhs, rhs in
                let lhsKey = CreateIdentityView.sortKey(for: lhs)
                let rhsKey = CreateIdentityView.sortKey(for: rhs)
                return lhsKey < rhsKey
            }
            .map { account in
                let balanceText = Self.balanceText(
                    for: account,
                    liveBalances: liveBalances,
                    platformFunds: platformAccountFunds
                )
                return FundingAccountOption(
                    persistentId: account.persistentModelID,
                    accountType: account.accountType,
                    accountIndex: account.accountIndex,
                    label: Self.fundingLabel(for: account),
                    balanceText: balanceText
                )
            }
    }

    /// Whether an account has any spendable balance for the picker
    /// filter. Same data sources as `balanceText` (live FFI for Core /
    /// CoinJoin, `platformFunds` for PlatformPayment).
    private static func hasBalance(
        account: PersistentAccount,
        liveBalances: [PlatformWalletManager.AccountBalance],
        platformFunds: [UInt32: PlatformAccountFunds]
    ) -> Bool {
        switch account.accountType {
        case 14:
            return (platformFunds[account.accountIndex]?.total ?? 0) > 0
        default:
            let match = liveBalances.first { b in
                UInt32(b.typeTag) == account.accountType
                    && b.standardTag == account.standardTag
                    && b.index == account.accountIndex
            }
            return (match?.confirmed ?? 0) + (match?.unconfirmed ?? 0) > 0
        }
    }

    /// Picker-row balance text for an account. Core / CoinJoin reads
    /// from `liveBalances` (FFI snapshot); PlatformPayment shows
    /// `platformFunds`: its P2PKH rows and proven P2PQKH credits.
    private static func balanceText(
        for account: PersistentAccount,
        liveBalances: [PlatformWalletManager.AccountBalance],
        platformFunds: [UInt32: PlatformAccountFunds]
    ) -> String {
        switch account.accountType {
        case 14:
            guard let funds = platformFunds[account.accountIndex], funds.total > 0 else {
                return "empty"
            }
            return PlatformAccountFundsText.balance(funds)
        default:
            let match = liveBalances.first { b in
                UInt32(b.typeTag) == account.accountType
                    && b.standardTag == account.standardTag
                    && b.index == account.accountIndex
            }
            let duffs = (match?.confirmed ?? 0) + (match?.unconfirmed ?? 0)
            return duffs > 0 ? formatDash(raw: duffs, divisor: 100_000_000.0) : "empty"
        }
    }

    /// Accounts eligible to fund a new identity.
    ///
    /// Core funding restricted to **BIP44 standard** accounts only
    /// (`accountType == 0 && standardTag == 0`). CoinJoin
    /// (`accountType == 1`) and BIP32 standard accounts
    /// (`accountType == 0 && standardTag == 1`) are intentionally
    /// hidden — the Rust `create_funded_asset_lock_proof` path used
    /// by `registerIdentityWithFunding` only handles BIP44 standard
    /// today; surfacing the others would let the user pick a source
    /// that silently funds from BIP44 #0 instead.
    ///
    /// PlatformPayment (`accountType == 14`) stays eligible — it
    /// flows through `registerIdentityFromAccountAddresses`, a separate
    /// path that doesn't go through `create_funded_asset_lock_proof`.
    private static func isFundingAccount(_ account: PersistentAccount) -> Bool {
        switch account.accountType {
        case 0: return account.standardTag == 0
        case 14: return true
        default: return false
        }
    }

    /// Decode the display-order `outPointHex` (`<txid hex>:<vout>`)
    /// stored on `PersistentAssetLock` back into `(rawTxidBytes,
    /// vout)`. The rawTxidBytes are 32 bytes in wire / little-
    /// endian order — what the FFI's `OutPointFFI.txid` field
    /// expects. Reverse of `PersistentAssetLock.encodeOutPoint`.
    /// Returns `nil` on any parse failure.
    ///
    /// Internal (not private) so the unit test target can pin the
    /// round-trip with `encodeOutPoint`. Wrong endianness on either
    /// side would silently address a different outpoint and produce
    /// confusing Platform-side proof-verification failures, so the
    /// round-trip invariant is worth pinning explicitly.
    nonisolated static func parseOutPointHex(_ hex: String) -> (Data, UInt32)? {
        let parts = hex.split(
            separator: ":",
            maxSplits: 1,
            omittingEmptySubsequences: false
        )
        guard parts.count == 2 else { return nil }
        let txidHex = String(parts[0])
        guard let vout = UInt32(parts[1]) else { return nil }
        guard txidHex.count == 64 else { return nil }
        var txidDisplay = Data(capacity: 32)
        var idx = txidHex.startIndex
        for _ in 0..<32 {
            let end = txidHex.index(idx, offsetBy: 2)
            guard let byte = UInt8(txidHex[idx..<end], radix: 16) else {
                return nil
            }
            txidDisplay.append(byte)
            idx = end
        }
        // Reverse to raw wire-order to match OutPointFFI.txid.
        let txidRaw = Data(txidDisplay.reversed())
        return (txidRaw, vout)
    }

    /// `"0.01 DASH"` — stripped of trailing zeros, uses up to 8 decimals.
    private static func formatDash(raw: UInt64, divisor: Double) -> String {
        let dash = Double(raw) / divisor
        let fmt = NumberFormatter()
        fmt.minimumFractionDigits = 0
        fmt.maximumFractionDigits = 8
        fmt.numberStyle = .decimal
        fmt.groupingSeparator = ","
        fmt.decimalSeparator = "."
        return (fmt.string(from: NSNumber(value: dash)) ?? String(format: "%.8f", dash)) + " DASH"
    }

    private static func fundingLabel(for account: PersistentAccount) -> String {
        "\(account.accountTypeName) #\(account.accountIndex)"
    }

    private static func sortKey(
        for account: PersistentAccount
    ) -> (UInt8, UInt32, UInt8, UInt32) {
        let group: UInt8
        switch account.accountType {
        case 0: group = account.standardTag == 0 ? 0 : 2
        case 14: group = 1
        case 1: group = 3
        default: group = 4
        }
        return (group, account.accountType, account.standardTag, account.accountIndex)
    }
}

// MARK: - Selection types

private enum WalletSelection: Hashable {
    case wallet(id: Data)
    case walletless
}

private enum FundingSelection: Hashable {
    case account(id: PersistentIdentifier)
    case unusedAssetLock
    /// Fund the new identity from the wallet's bound shielded (Orchard)
    /// pool via the Type-20 IdentityCreateFromShieldedPool transition.
    /// Only offered when the wallet is the one currently bound to
    /// `ShieldedService` and that pool has a positive balance.
    case shieldedBalance
}

private struct FundingAccountOption: Identifiable {
    let persistentId: PersistentIdentifier
    /// HD account type tag (e.g. 0 = BIP44 standard, 14 = Platform
    /// Payment). Paired with `accountIndex` in the row's accessibility
    /// identifier because the index alone is NOT unique across account
    /// types — this picker lists both Core and Platform Payment
    /// accounts, so a bare `#0` would collide (BIP44 #0 vs Platform
    /// Payment #0).
    let accountType: UInt32
    /// HD account index, carried only so the accessibility identifier
    /// for this row can be stable across launches (the
    /// `PersistentIdentifier` opaque id is not).
    let accountIndex: UInt32
    let label: String
    /// Human-readable balance suffix (`"0.01 DASH"`). Zero-balance
    /// accounts are filtered out upstream so this is always a
    /// positive amount.
    let balanceText: String
    var id: PersistentIdentifier { persistentId }
}

/// What a submission registers with, read from the form before any key is
/// derived (`CreateIdentityView.submissionPlan`).
private enum SubmissionPlan {
    /// A Platform Payment account funds the new identity with this amount.
    case platformPayment(accountIndex: UInt32, amountCredits: UInt64)
    /// A BIP44 standard account funds an asset lock of this amount.
    case coreFunded(accountIndex: UInt32, amountDuffs: UInt64)
    /// A tracked asset lock is resumed at its own slot.
    case resumed(identityIndex: UInt32, txid: Data, vout: UInt32)
    /// The shielded pool spends this denomination, with the REQUIRED
    /// Type-20 creation-failure fallback address.
    case shieldedPool(denomination: UInt64, fallbackAddressBytes: Data)

    /// The lock this submission resumes, `nil` for a fresh registration.
    var resuming: AssetLockBuiltOutPoint? {
        guard case .resumed(_, let txid, let vout) = self else { return nil }
        return .resuming(txid: txid, vout: vout)
    }
}

/// What the Core-funded amount's minimum is asked for: the wallet whose
/// network decides the keys, whether the DashPay pair is registered with
/// them, and the app's network.
private struct FundingMinimumRequest: Equatable {
    let walletId: Data
    let includeDashPayKeys: Bool
    let network: Network
}

/// Rust's minimum for the Core-funded amount, for one request.
private enum FundingMinimumState: Equatable {
    /// No Core account funds the submission.
    case notAsked
    /// Rust has not answered yet.
    case loading(FundingMinimumRequest)
    /// Rust's minimum, in duffs (its credits rounded up) and in the credits
    /// it gave.
    case loaded(FundingMinimumRequest, minimumDuffs: UInt64, minimumCredits: UInt64)
    /// Rust could not give the minimum; `message` says why.
    case failed(FundingMinimumRequest, message: String)
}

/// What Rust's answer on the classical DashPay pair is asked for: the wallet
/// whose network decides it, and the app's network.
private struct ClassicalDashPayKeysRequest: Equatable {
    let walletId: Data
    let network: Network
}

/// Rust's answer on whether a new identity takes the classical DashPay pair,
/// for one request.
private enum ClassicalDashPayKeysState: Equatable {
    /// No wallet is selected.
    case notAsked
    /// Rust has not answered yet.
    case loading(ClassicalDashPayKeysRequest)
    /// Rust's answer: `true` where the network takes the pair, `false` where
    /// it does not (protocol version 16 on).
    case answered(ClassicalDashPayKeysRequest, takesIt: Bool)
    /// Rust could not answer; `message` says why.
    case failed(ClassicalDashPayKeysRequest, message: String)
}

/// Wrapper so SwiftUI's `.alert(item:)` can render a fresh alert each
/// time the error changes.
private struct SubmitError: Identifiable {
    let id = UUID()
    /// The failed payment's title (`PaymentFailure.title`), or the generic
    /// one for an error no payment raised.
    var title = "Could not create identity"
    let message: String
}
