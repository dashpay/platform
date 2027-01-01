import SwiftDashSDK
import SwiftData
import SwiftUI

/// Form for adding a new public key to an existing identity.
///
/// The form constrains the user's choices to combinations Drive
/// actually accepts:
///
/// | Purpose         | Security level         | Contract bounds |
/// |-----------------|------------------------|-----------------|
/// | Authentication  | Critical / High / Medium | optional        |
/// | Encryption      | Critical / High / Medium | required        |
/// | Decryption      | Critical / High / Medium | required        |
/// | Transfer        | Critical (forced)        | none            |
///
/// Master / System / Voting / Owner aren't pickable here — the
/// first three are minted at registration time, and Owner keys
/// belong to masternode tooling.
///
/// The flow runs in three FFI-bridged steps
/// (`IdentityKeyAddition.prepareKeys` does the first two):
///   1. **Derive** the key of the chosen type at the next free `keyId`
///      slot via `wallet.deriveIdentityAuthKeyAtSlot(...)`.
///   2. **Pre-persist** the private key to the iOS Keychain so the
///      `KeychainSigner` trampoline can sign the resulting transition.
///   3. **Submit** `updateIdentity(addPublicKeys:)` with the new
///      `IdentityPubkey` — including its `ContractBounds` for
///      Encryption / Decryption keys and the optional expiry and total
///      budget. Rust checks the key, signs and broadcasts; the persister
///      callback writes the SwiftData row when the transition lands
///      on-chain. When Rust reports that nothing was sent, the private
///      key this attempt stored is removed again.
///
/// Which key the network takes is Rust's to say (from protocol version
/// 16 still a secp256k1 key, with or without limits, and an ECDSA
/// P-384 key above MEDIUM only as a temporary key): the form offers
/// the key types Rust reports for the chosen purpose and security level,
/// preselects the first, shows the bounds Rust reports and words Rust's
/// refusal. Per swift-sdk/CLAUDE.md, all derivation policy lives in
/// `rs-platform-wallet`; this view only marshals user choices into FFI
/// calls.
struct AddIdentityKeyView: View {
    let identity: PersistentIdentity

    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    /// Saved contracts on this device — feeds the Encryption /
    /// Decryption "contract bounds" picker. Filtering by network
    /// keeps a testnet identity from accidentally binding to a
    /// mainnet contract row.
    @Query(sort: \PersistentDataContract.lastAccessedAt, order: .reverse)
    private var allContracts: [PersistentDataContract]

    /// The bounds Rust reports for a temporary classical key.
    enum BoundsLoad: Equatable {
        case loading
        case loaded(ManagedPlatformWallet.TemporaryClassicalKeyBounds)
        case failed(String)
    }

    /// What the key type list is read for; a change reads it again.
    private struct KeyTypesRequest: Equatable {
        let purpose: KeyPurpose
        let securityLevel: SecurityLevel
        /// Grows with every "Try again".
        let attempt: Int
    }

    @State private var keyTypeChoice: KeyTypeChoice = .loading
    /// The key type the user picked; `nil` until they pick one.
    @State private var pickedKeyType: KeyType?
    @State private var keyTypesAttempt = 0
    @State private var purpose: KeyPurpose = .authentication
    @State private var authSecurityLevel: SecurityLevel = .high
    /// Selected contract id for Encryption / Decryption bounds, in
    /// the canonical 32-byte form. `nil` until the user picks one.
    @State private var boundContractId: Data?
    /// Optional document type narrowing the bounds. Empty string
    /// means "any document type within the contract", which maps
    /// to `.singleContract`. A non-empty string maps to
    /// `.singleContractDocumentType`.
    @State private var boundDocumentTypeName: String = ""
    /// What an Authentication key is limited to.
    @State private var authenticationBound: AuthenticationKeyBound = .none
    /// Base58 id of the contract group an Authentication key is bound to.
    @State private var boundGroupId = ""
    /// Optional terms: an expiry and a total budget for the new key.
    @State private var hasExpiry = false
    @State private var expiry = Date().addingTimeInterval(86_400)
    @State private var budgetText = ""
    @State private var boundsLoad: BoundsLoad = .loading
    @State private var isSubmitting = false
    @State private var errorMessage: String?

    /// User-pickable purposes per the form's contract. Master /
    /// System / Voting / Owner are intentionally absent.
    private static let pickablePurposes: [KeyPurpose] = [
        .authentication, .encryption, .decryption, .transfer,
    ]

    /// Security levels offered for Authentication / Encryption /
    /// Decryption keys — Master is excluded by design (only the
    /// registration master key gets that level).
    private static let nonMasterSecurityLevels: [SecurityLevel] = [
        .critical, .high, .medium,
    ]

    private static let errorRowID = "addIdentityKey.error"

    /// Filtered subset of `allContracts` matching the identity's
    /// network. Identities are network-scoped, so binding a key
    /// to a contract on a different network would never be valid.
    private var contractsForNetwork: [PersistentDataContract] {
        allContracts.filter { $0.network == identity.network }
    }

    /// System contracts that declare `requiresIdentityEncryptionBoundedKey`
    /// somewhere — either contract-level or on at least one document
    /// type. These are network-agnostic (same canonical 32-byte ID
    /// on every network) so they're always selectable in the bounds
    /// picker — the user shouldn't have to fetch them onto the
    /// device first just to bind an encryption key to them.
    ///
    /// Today only DashPay qualifies (its `contactRequest` document
    /// type declares the requirement). DPNS / withdrawals /
    /// masternode-reward-shares / token-history / keyword-search
    /// don't bind encryption keys.
    ///
    /// **Important:** DPP rejects `ContractBounds::SingleContract`
    /// unless the *contract config* itself declares the requirement
    /// (see `packages/rs-drive-abci/.../validate_identity_public_key_contract_bounds/v0/mod.rs:82`).
    /// DashPay declares it only at the document-type level, so
    /// `allowsContractScope` is `false` and the document-type
    /// picker is required (not optional).
    ///
    /// ID source: `packages/dashpay-contract/src/lib.rs::ID_BYTES`.
    /// Document-type names: `packages/dashpay-contract/schema/v1/dashpay.schema.json`.
    private static let systemContractsAllowingKeyBounds: [SystemContractEntry] = [
        SystemContractEntry(
            name: "DashPay",
            id: Data([
                162, 161, 180, 172, 111, 239, 34, 234,
                42, 26, 104, 232, 18, 54, 68, 179,
                87, 135, 95, 107, 65, 44, 24, 16,
                146, 129, 193, 70, 231, 178, 113, 188,
            ]),
            allowsContractScope: false,
            documentTypesAllowingBounds: ["contactRequest"]
        ),
    ]

    /// Combined picker entries: system contracts first (always
    /// available), then user-saved contracts filtered to the
    /// current network. Saved-contract rows that happen to match
    /// a system contract by ID are skipped to avoid a duplicate.
    ///
    /// Caveat: for user-saved (`PersistentDataContract`) entries
    /// we don't currently know which document types declare the
    /// bounded-key requirement, so we conservatively expose ALL
    /// of them and allow contract-scope. Picking an invalid
    /// combination there will fail at submit time with a DPP
    /// validation error. Tightening this would require parsing
    /// the per-document-type schema flag into SwiftData rows.
    private var pickerEntries: [BoundsPickerEntry] {
        // System metadata wins over user-saved rows: the system
        // registry knows precisely which document types within the
        // contract carry the bounded-key requirement (DashPay's
        // `contactRequest`, for example, vs the rest of the
        // contract). If we let a saved row override the system
        // entry — even when the IDs match — the picker would fall
        // back to the "expose every document type" behaviour and
        // an invalid (contract, doc-type) combo could slip through.
        let systemIds = Set(Self.systemContractsAllowingKeyBounds.map(\.id))
        let system = Self.systemContractsAllowingKeyBounds.map {
            BoundsPickerEntry(
                id: $0.id,
                displayName: "\($0.name) (System)",
                allowsContractScope: $0.allowsContractScope,
                documentTypesAllowingBounds: $0.documentTypesAllowingBounds
            )
        }
        let saved = contractsForNetwork
            .filter { !systemIds.contains($0.id) }
            .map {
                BoundsPickerEntry(
                    id: $0.id,
                    displayName: $0.name,
                    allowsContractScope: true,
                    documentTypesAllowingBounds: ($0.documentTypes ?? []).map(\.name).sorted()
                )
            }
        return system + saved
    }

    /// The currently-selected picker entry, if any.
    private var selectedEntry: BoundsPickerEntry? {
        guard let id = boundContractId else { return nil }
        return pickerEntries.first { $0.id == id }
    }

    /// Document-type names valid for binding on the selected contract.
    private var documentTypesForSelectedContract: [String] {
        selectedEntry?.documentTypesAllowingBounds ?? []
    }

    /// Whether the user must pick a document type (i.e. the selected
    /// contract does not allow a contract-scope binding). Drives
    /// the "Any document type" option visibility and gates submit.
    private var documentTypeRequired: Bool {
        guard let entry = selectedEntry else { return false }
        return !entry.allowsContractScope
    }

    /// Effective security level for the current purpose. Several
    /// purposes are protocol-locked:
    ///   - `transfer`            → Critical
    ///   - `encryption`/`decryption` → Medium  (DPP enforces only
    ///     `SecurityLevel::MEDIUM`; see
    ///     `validate_identity_public_keys_structure/v0/mod.rs`)
    /// Auth-style purposes (Authentication today) are user-pickable.
    private var effectiveSecurityLevel: SecurityLevel {
        switch purpose {
        case .transfer: return .critical
        case .encryption, .decryption: return .medium
        default: return authSecurityLevel
        }
    }

    /// Effective key type for the current purpose. ENCRYPTION /
    /// DECRYPTION are locked to ECDSA secp256k1: the rest of the
    /// stack does ECDH via `dashcore::secp256k1::PublicKey` (see
    /// `packages/rs-platform-wallet/.../contacts.rs`), HASH160
    /// stores only the hash so there's no full pubkey to ECDH
    /// against, and BLS is the wrong curve. `nil` while no type is
    /// selected.
    private var effectiveKeyType: KeyType? {
        switch purpose {
        case .encryption, .decryption: return .ecdsaSecp256k1
        default: return keyTypeChoice.selection(picked: pickedKeyType)
        }
    }

    private var keyTypesRequest: KeyTypesRequest {
        KeyTypesRequest(
            purpose: purpose,
            securityLevel: effectiveSecurityLevel,
            attempt: keyTypesAttempt
        )
    }

    /// `keyId` to assign to the new key — `max(existing) + 1`.
    /// Auto-assigned (the user can't pick) so the new key never
    /// collides with an existing slot.
    private var nextKeyId: UInt32 {
        let existing = identity.identityPublicKeys.map { $0.id }.max() ?? 0
        return existing + 1
    }

    /// Whether Encryption / Decryption purposes are missing their
    /// required contract bounds. Surfaces a disabled-Submit hint
    /// rather than letting the user submit a doomed transition.
    /// Also covers the case where the selected contract requires a
    /// document type (DashPay does) but the user hasn't picked one.
    private var contractBoundsMissing: Bool {
        switch purpose {
        case .encryption, .decryption:
            guard boundContractId != nil else { return true }
            if documentTypeRequired {
                let trimmed = boundDocumentTypeName.trimmingCharacters(in: .whitespacesAndNewlines)
                return trimmed.isEmpty
            }
            return false
        case .authentication:
            return authenticationBound != .none && authenticationBounds == nil
        default:
            return false
        }
    }

    /// The bounds chosen for an Authentication key, `nil` while none are
    /// chosen or the choice is not complete.
    private var authenticationBounds: ManagedPlatformWallet.ContractBounds? {
        authenticationBound.bounds(
            contractId: boundContractId, documentTypeName: boundDocumentTypeName, groupId: boundGroupId)
    }

    private var canSubmit: Bool {
        !isSubmitting && effectiveKeyType != nil && !contractBoundsMissing && !budgetTextInvalid
    }

    /// The typed budget as credits; `nil` when the field is empty or not
    /// an amount.
    private var totalBudget: UInt64? {
        KeyLimitsFormatting.credits(fromDash: budgetText)
    }

    private var budgetTextInvalid: Bool {
        !budgetText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && totalBudget == nil
    }

    /// The dates the expiry picker offers: any time from now on. The
    /// lifetime bound Rust reports is shown next to it, not enforced here:
    /// it binds temporary classical keys only, and which key that is, Rust
    /// decides when it checks the update before signing.
    private var expiryRange: PartialRangeFrom<Date> { Date()... }

    var body: some View {
        NavigationStack {
            Form {
                Section("New Key") {
                    keyTypePicker
                    keyTypesErrorRow
                    Picker("Purpose", selection: $purpose) {
                        ForEach(Self.pickablePurposes, id: \.self) { p in
                            Text(p.name).tag(p)
                        }
                    }
                    securityLevelPicker
                }

                if purpose == .encryption || purpose == .decryption {
                    contractBoundsSection
                }
                if purpose == .authentication {
                    authenticationBoundsSection
                }

                Section("Slot") {
                    LabeledContent("Auto-assigned key id") {
                        Text("#\(nextKeyId)").foregroundColor(.secondary)
                    }
                    Text("Picked as `max(existingKeyIds) + 1`. Slots are non-recyclable — disabled keys leave a hole in the range; new keys always extend past the highest ever used.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }

                termsSection

                Section {
                    // Above the button, so a refusal shows where the user
                    // tapped and not below the edge of the screen.
                    if let errorMessage {
                        Text(errorMessage)
                            .font(.caption)
                            .foregroundColor(.red)
                            .accessibilityIdentifier(Self.errorRowID)
                            .id(Self.errorRowID)
                    }
                    Button {
                        Task { await submit() }
                    } label: {
                        HStack {
                            if isSubmitting {
                                ProgressView().controlSize(.small)
                            }
                            Label("Add Key", systemImage: "plus.circle.fill")
                                .frame(maxWidth: .infinity)
                        }
                    }
                    .disabled(!canSubmit)
                    .accessibilityIdentifier("addIdentityKey.submit")
                }
            }
            .modifier(ScrollToMessage(message: errorMessage, rowID: Self.errorRowID))
            .navigationTitle("Add Identity Key")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(isSubmitting)
                }
            }
            .task { await loadBounds() }
            .task(id: keyTypesRequest) { await loadKeyTypes() }
            .onChange(of: purpose) { _, newValue in
                // A binding chosen for another purpose is not carried over,
                // except between Encryption and Decryption.
                if newValue != .encryption && newValue != .decryption {
                    boundContractId = nil
                    boundDocumentTypeName = ""
                }
                if newValue == .authentication || authenticationBound != .none {
                    boundContractId = nil
                    boundDocumentTypeName = ""
                    authenticationBound = .none
                    boundGroupId = ""
                }
            }
            .onChange(of: boundContractId) { _, _ in
                // Switching contracts invalidates the document-type
                // selection (different contracts have different
                // schemas). When the new contract requires a
                // document-type binding and only one valid choice
                // exists, auto-pick it so the user can submit
                // immediately (DashPay → `contactRequest`). When
                // contract-scope is allowed, default to the empty
                // "Any document type" option.
                if purpose != .authentication,
                   let entry = selectedEntry,
                   !entry.allowsContractScope,
                   entry.documentTypesAllowingBounds.count == 1
                {
                    boundDocumentTypeName = entry.documentTypesAllowingBounds[0]
                } else {
                    boundDocumentTypeName = ""
                }
            }
        }
    }

    // MARK: Sub-views

    /// Key-type picker. Locked to ECDSA secp256k1 for Encryption /
    /// Decryption purposes since ECDH only works against a full
    /// secp256k1 pubkey. For all other purposes it offers what
    /// `keyTypeChoice` holds; the `effectiveKeyType` computed property
    /// carries the value through to the submit path.
    @ViewBuilder
    private var keyTypePicker: some View {
        switch purpose {
        case .encryption, .decryption:
            LabeledContent("Key Type") {
                Text(KeyType.ecdsaSecp256k1.name)
                    .foregroundColor(.secondary)
            }
        default:
            if keyTypeChoice == .loading {
                LabeledContent("Key Type") {
                    ProgressView().controlSize(.small)
                }
                .accessibilityIdentifier("addIdentityKey.keyTypeLoading")
            } else {
                Picker("Key Type", selection: keyTypeSelection) {
                    if effectiveKeyType == nil {
                        Text("Select a key type").tag(KeyType?.none)
                    }
                    ForEach(keyTypeChoice.options, id: \.keyType) { option in
                        Text(option.label).tag(Optional(option.keyType))
                    }
                }
                .accessibilityIdentifier("addIdentityKey.keyType")
            }
        }
    }

    private var keyTypeSelection: Binding<KeyType?> {
        Binding(
            get: { keyTypeChoice.selection(picked: pickedKeyType) },
            set: { pickedKeyType = $0 }
        )
    }

    /// Shown when the key types could not be read; a key of a type the user
    /// picks can still be submitted, and Rust judges it.
    @ViewBuilder
    private var keyTypesErrorRow: some View {
        if case .failed(let message, _) = keyTypeChoice,
           purpose != .encryption, purpose != .decryption
        {
            VStack(alignment: .leading, spacing: 4) {
                Text("Could not read which key types this network takes: \(message)")
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("addIdentityKey.keyTypesError")
                Button("Try again") { keyTypesAttempt += 1 }
                    .font(.caption)
                    .accessibilityIdentifier("addIdentityKey.keyTypesRetry")
            }
        }
    }

    /// Security-level picker. Locked rows for purposes the protocol
    /// constrains to a single level (Transfer → Critical;
    /// Encryption / Decryption → Medium per DPP
    /// `validate_identity_public_keys_structure/v0/mod.rs`). Pickable
    /// for Auth-style purposes with Master excluded.
    @ViewBuilder
    private var securityLevelPicker: some View {
        switch purpose {
        case .transfer:
            LabeledContent("Security Level") {
                Text("Critical")
                    .foregroundColor(.secondary)
            }
        case .encryption, .decryption:
            LabeledContent("Security Level") {
                Text("Medium")
                    .foregroundColor(.secondary)
            }
        default:
            Picker("Security Level", selection: $authSecurityLevel) {
                ForEach(Self.nonMasterSecurityLevels, id: \.self) { lvl in
                    Text(lvl.name).tag(lvl)
                }
            }
        }
    }

    /// Contract-bounds section for Encryption / Decryption keys.
    /// Required by Drive; the form blocks submission if the user
    /// hasn't picked a contract.
    @ViewBuilder
    private var contractBoundsSection: some View {
        Section("Contract Bounds (required)") {
            // `pickerEntries` always contains the system-contract
            // entries (DashPay today), so the picker is never empty
            // even on a fresh install. The Contracts tab is still
            // the way to add non-system contracts to the list.
            Picker("Contract", selection: $boundContractId) {
                Text("Select a contract").tag(Data?.none)
                ForEach(pickerEntries, id: \.id) { entry in
                    Text(entry.displayName).tag(Optional(entry.id))
                }
            }

            if !documentTypesForSelectedContract.isEmpty {
                // When the contract permits a contract-scope bound
                // (the `requires_identity_encryption_bounded_key`
                // flag is set on the contract config itself), the
                // user can leave the document type unset → results
                // in `SingleContract` bounds. When it isn't set —
                // DashPay's case, where the flag lives only on
                // `contactRequest` — the user MUST pick one of the
                // listed document types. DPP rejects
                // `SingleContract` bounds against DashPay with
                // `DataContractBoundsNotPresentError`.
                Picker(
                    documentTypeRequired
                        ? "Document Type (required)"
                        : "Document Type (optional)",
                    selection: $boundDocumentTypeName
                ) {
                    if !documentTypeRequired {
                        Text("Any document type").tag("")
                    }
                    ForEach(documentTypesForSelectedContract, id: \.self) { name in
                        Text(name).tag(name)
                    }
                }
            }

            if documentTypeRequired {
                Text("This contract requires the key to be bound to a specific document type — picking a contract scope alone would be rejected at submit.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            } else {
                Text("Encryption / decryption keys must be scoped to a specific contract. A document type narrows the scope further; leaving it blank lets the key operate across all of the contract's document types.")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
    }

    /// Optional bounds of an Authentication key. Any contract on this device
    /// can be picked: which bounds a key may have is Platform's to say.
    private var authenticationBoundsSection: some View {
        Section {
            Picker("Bound to", selection: $authenticationBound) {
                ForEach(AuthenticationKeyBound.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            .accessibilityIdentifier("addIdentityKey.bound")
            switch authenticationBound {
            case .none:
                EmptyView()
            case .contract:
                Picker("Contract", selection: $boundContractId) {
                    Text("Select a contract").tag(Data?.none)
                    ForEach(contractsForNetwork) { Text($0.name).tag(Optional($0.id)) }
                }
                .accessibilityIdentifier("addIdentityKey.boundContract")
                Picker("Document Type (optional)", selection: $boundDocumentTypeName) {
                    Text("Any document type").tag("")
                    ForEach(authenticationDocumentTypes, id: \.self) { Text($0).tag($0) }
                }
                .accessibilityIdentifier("addIdentityKey.boundDocumentType")
            case .contractGroup:
                TextField("Contract group id", text: $boundGroupId)
                    .machineTextEntry()
                    .accessibilityIdentifier("addIdentityKey.boundGroupId")
                if !boundGroupId.isEmpty, authenticationBounds == nil {
                    Text("Enter the group's id as base58 text of 32 bytes.")
                        .font(.caption)
                        .foregroundColor(.red)
                        .accessibilityIdentifier("addIdentityKey.boundGroupIdError")
                }
            }
        } header: {
            Text("Contract Bounds (optional)")
        } footer: {
            Text("A bound key signs only for that contract, document type or group of contracts. A contract has to be saved on this device to be listed.")
        }
    }

    private var authenticationDocumentTypes: [String] {
        contractsForNetwork.first { $0.id == boundContractId }
            .map { ($0.documentTypes ?? []).map(\.name).sorted() } ?? []
    }

    /// Optional expiry and total budget, with what Rust reports about a
    /// temporary classical key in the footer.
    private var termsSection: some View {
        Section {
            Toggle("Expires", isOn: $hasExpiry)
                .accessibilityIdentifier("addIdentityKey.expiresToggle")
            if hasExpiry {
                DatePicker(
                    "Expiry",
                    selection: $expiry,
                    in: expiryRange,
                    displayedComponents: [.date, .hourAndMinute]
                )
                .accessibilityIdentifier("addIdentityKey.expiryPicker")
            }
            TextField("Total budget (DASH)", text: $budgetText)
                .keyboardType(.decimalPad)
                .autocorrectionDisabled()
                .accessibilityIdentifier("addIdentityKey.totalBudget")
            if budgetTextInvalid {
                Text("Enter the budget as a DASH amount, or leave it empty.")
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("addIdentityKey.totalBudgetError")
            }
            boundsErrorRow
        } header: {
            Text("Terms (optional)")
        } footer: {
            Text(termsFooter)
                .accessibilityIdentifier("addIdentityKey.termsFooter")
        }
    }

    /// Shown when the bounds could not be read; the key can still be
    /// submitted, and Rust judges it.
    @ViewBuilder
    private var boundsErrorRow: some View {
        if case .failed(let message) = boundsLoad {
            VStack(alignment: .leading, spacing: 4) {
                Text("Could not read this network's bounds for a temporary key: \(message)")
                    .font(.caption)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("addIdentityKey.boundsError")
                Button("Try again") {
                    Task { await loadBounds() }
                }
                .font(.caption)
                .accessibilityIdentifier("addIdentityKey.boundsRetry")
            }
        }
    }

    private var termsFooter: String {
        var text = "From protocol version 16 the network still takes an ECDSA secp256k1 key, "
            + "with or without limits, and an ECDSA P-384 key above MEDIUM only as a "
            + "temporary key, with an expiry and a total budget. The wallet checks the key before "
            + "it signs and sends nothing when the network would refuse it."
        if case .loaded(let bounds) = boundsLoad, let sentence = TemporaryKeyBoundsText.sentence(bounds) {
            text += " \(sentence) The lifetime counts from the block that adds the key."
        }
        return text
    }

    // MARK: Key types and bounds

    /// Reads the key types Rust reports for the chosen purpose and security
    /// level. Encryption and Decryption keys have a fixed type.
    @MainActor
    private func loadKeyTypes() async {
        guard purpose != .encryption, purpose != .decryption else { return }
        let fallback = IdentityKeyAddition.offeredKeyTypes
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            keyTypeChoice = .failed("Wallet not loaded in the wallet manager.", fallback: fallback)
            return
        }
        keyTypeChoice = .loading
        let choice: KeyTypeChoice
        do {
            choice = .loaded(
                try await wallet.addableIdentityKeyTypes(
                    purpose: purpose,
                    securityLevel: effectiveSecurityLevel
                ))
        } catch {
            choice = .failed(PlatformRefusalText.describe(error), fallback: fallback)
        }
        // Another purpose or level was chosen meanwhile: its own read answers.
        guard !Task.isCancelled else { return }
        keyTypeChoice = choice
    }

    /// Reads the bounds Rust reports for a temporary classical key.
    @MainActor
    private func loadBounds() async {
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            boundsLoad = .failed("Wallet not loaded in the wallet manager.")
            return
        }
        boundsLoad = .loading
        do {
            boundsLoad = .loaded(try await wallet.temporaryClassicalKeyBounds())
        } catch {
            boundsLoad = .failed(PlatformRefusalText.describe(error))
        }
    }

    // MARK: Submit

    @MainActor
    private func submit() async {
        guard let walletId = identity.wallet?.walletId else {
            errorMessage = "Identity has no wallet linkage; cannot derive new keys."
            return
        }
        guard let wallet = walletManager.wallet(for: walletId) else {
            errorMessage = "Wallet not loaded in the wallet manager."
            return
        }
        let network = identity.network
        let chosenSecurityLevel = effectiveSecurityLevel
        // Use the effective (purpose-aware) key type so encryption /
        // decryption submissions always carry ECDSA secp256k1
        // regardless of what the user picked for another purpose.
        guard let chosenKeyType = effectiveKeyType else {
            errorMessage = "Select a key type."
            return
        }

        // Build the contract bounds shape from the picker state.
        // Encryption / Decryption are gated above so we can assume
        // `boundContractId` is non-nil here for those purposes.
        let contractBounds: ManagedPlatformWallet.ContractBounds? = {
            switch purpose {
            case .encryption, .decryption:
                guard let id = boundContractId else { return nil }
                let trimmed = boundDocumentTypeName.trimmingCharacters(in: .whitespacesAndNewlines)
                if trimmed.isEmpty {
                    return .singleContract(id: id)
                }
                return .singleContractDocumentType(id: id, documentTypeName: trimmed)
            case .authentication:
                return authenticationBounds
            default:
                return nil
            }
        }()

        let expiresAt: UInt64?
        if hasExpiry {
            guard let millis = KeyLimitsFormatting.millis(from: expiry) else {
                errorMessage = "The expiry is not a date the network can hold."
                return
            }
            expiresAt = millis
        } else {
            expiresAt = nil
        }
        let spec = IdentityKeyAddition.KeySpec(
            keyType: chosenKeyType,
            purpose: purpose,
            securityLevel: chosenSecurityLevel,
            contractBounds: contractBounds,
            totalBudget: totalBudget,
            expiresAt: expiresAt
        )

        isSubmitting = true
        errorMessage = nil
        defer { isSubmitting = false }

        // 1–2. Derive the key of the chosen type and store its private
        //      key in the Keychain, where the `KeychainSigner` trampoline
        //      finds it when Rust signs the update. The write has to come
        //      first: a key of a signing type signs the update itself.
        let prepared: IdentityKeyAddition.Prepared
        do {
            prepared = try IdentityKeyAddition.prepareKeys(
                specs: [spec],
                identity: identity,
                wallet: wallet,
                walletId: walletId,
                network: network
            )
        } catch {
            errorMessage = PlatformRefusalText.describe(error)
            return
        }

        // 3. Submit `updateIdentity(addPublicKeys:)`. Rust checks the key
        //    before signing, signs via the trampoline and broadcasts; the
        //    persister callback writes the matching `PersistentPublicKey`
        //    row when the transition lands on-chain.
        do {
            let signer = KeychainSigner(modelContainer: modelContext.container, network: network)
            try await wallet.updateIdentity(
                identityId: identity.identityId,
                addPublicKeys: prepared.rows,
                signer: signer
            )
            _ = signer  // keepalive: see KeychainSigner lifetime contract.
            dismiss()
        } catch {
            // Nothing sent: the key is not on the identity, so the private
            // key this attempt stored goes. After any other failure the
            // key may be on the identity and its private key stays.
            if PlatformRefusalText.sentNothing(error) {
                IdentityKeyAddition.discard(prepared.stored)
            }
            errorMessage = PlatformRefusalText.describe(error)
        }
    }
}

/// Scrolls the wrapped form to the row `rowID` when `message`, the text that
/// row shows, appears.
private struct ScrollToMessage: ViewModifier {
    let message: String?
    let rowID: String

    func body(content: Content) -> some View {
        ScrollViewReader { proxy in
            content.onChange(of: message) { _, message in
                guard message != nil else { return }
                // The row is laid out after this update.
                Task { @MainActor in
                    withAnimation { proxy.scrollTo(rowID) }
                }
            }
        }
    }
}

// MARK: - Bounds of an Authentication key

/// What an Authentication key may be limited to (ID-33).
enum AuthenticationKeyBound: CaseIterable {
    case none
    case contract
    case contractGroup

    var title: String {
        switch self {
        case .none: return "Nothing"
        case .contract: return "One contract"
        case .contractGroup: return "Contract group"
        }
    }

    /// The bounds the form's fields name, `nil` while they name none.
    func bounds(
        contractId: Data?, documentTypeName: String, groupId: String
    ) -> ManagedPlatformWallet.ContractBounds? {
        switch self {
        case .none:
            return nil
        case .contract:
            guard let contractId else { return nil }
            return documentTypeName.isEmpty
                ? .singleContract(id: contractId)
                : .singleContractDocumentType(id: contractId, documentTypeName: documentTypeName)
        case .contractGroup:
            let typed = groupId.trimmingCharacters(in: .whitespacesAndNewlines)
            guard let id = Data.identifier(fromBase58: typed), id.count == 32 else { return nil }
            return .contractGroup(id: id)
        }
    }
}

// MARK: - Picker support types

/// A system data contract that should always be available in the
/// contract-bounds picker. Network-agnostic — system contracts have
/// the same canonical 32-byte ID on every network.
///
/// `allowsContractScope` mirrors the contract-level
/// `requiresIdentityEncryptionBoundedKey` flag — when `false`,
/// `ContractBounds::SingleContract` is rejected by DPP and the
/// picker has to force a document-type selection.
///
/// `documentTypesAllowingBounds` lists only the document types
/// that themselves declare `requiresIdentityEncryptionBoundedKey`,
/// since picking any other DT would fail DPP validation with
/// `DataContractBoundsNotPresentError`.
private struct SystemContractEntry {
    let name: String
    let id: Data
    let allowsContractScope: Bool
    let documentTypesAllowingBounds: [String]
}

/// Unified row shape for the bounds picker — covers both the static
/// `SystemContractEntry` registry and per-network
/// `PersistentDataContract` rows. Lets the picker iterate one list
/// regardless of origin.
private struct BoundsPickerEntry {
    let id: Data
    let displayName: String
    let allowsContractScope: Bool
    let documentTypesAllowingBounds: [String]
}
