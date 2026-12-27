import SwiftUI
import SwiftDashSDK

struct KeyDetailView: View {
    let identity: PersistentIdentity
    let publicKey: IdentityPublicKey
    /// How this device can use the key, read when the screen appears, when the
    /// identity's keys change and when the app becomes active. Storing or
    /// forgetting the private key here leaves the screen.
    @State private var availability: IdentityKeyAvailability?
    @State private var privateKeyInput = ""
    @State private var isValidating = false
    @State private var validationError: String?
    @State private var showSuccessAlert = false
    @State private var showForgetKeyAlert = false
    /// Why forgetting the private key failed (for example a locked Keychain).
    @State private var forgetError: String?
    // Disable-key flow state.
    @State private var showDisableConfirm = false
    @State private var isDisabling = false
    @State private var disableError: String?
    /// Rust's answer to "may this key be disabled"; `nil` while asking.
    @State private var disableGate: KeyDisableGate?
    /// What Platform says is left of this key's budget, with the total
    /// budget the screen showed when it asked. `.some(nil)` means the node
    /// answered that the key carries no budget. A reading taken for another
    /// total is not shown. The answer may lag a block behind the total, so
    /// no figure is derived from the two (a "spent" row would mix them).
    @State private var remainingReading: (forTotal: UInt64, remaining: UInt64?)?
    @State private var remainingBudgetError: String?
    @State private var isLoadingRemainingBudget = false
    /// Rust's answer to "can this key's limits be raised at all": `nil`
    /// while asking, then `.allowed` or `.refused` with Rust's reason.
    @State private var updateLimitsGate: UpdateLimitsGate?
    @State private var showUpdateLimits = false
    /// The wallet's copy of the identity was refreshed from Platform once
    /// on this screen, so a key added or raised on another client is known
    /// to the Rust preview too.
    @State private var walletRefreshed = false
    @Environment(\.dismiss) var dismiss
    @Environment(\.modelContext) private var modelContext
    @Environment(\.scenePhase) private var scenePhase
    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager

    /// The key as the identity's rows hold it now, so a limits update or a
    /// refresh shows on this screen without leaving it. Falls back to the
    /// value the screen was opened with. Only what can change is read
    /// through it: the limits and the disabled state.
    private var currentKey: IdentityPublicKey {
        identity.identityPublicKeys.first { $0.id == publicKey.id } ?? publicKey
    }

    private var managedWallet: ManagedPlatformWallet? {
        identity.wallet.flatMap { walletManager.wallet(for: $0.walletId) }
    }

    var body: some View {
        Form {
            // Key Information Section
            Section("Key Information") {
                HStack {
                    Text("Key ID")
                    Spacer()
                    Text("#\(publicKey.id)")
                        .fontWeight(.medium)
                }

                HStack {
                    Text("Purpose")
                    Spacer()
                    Text(publicKey.purpose.name)
                        .fontWeight(.medium)
                }

                HStack {
                    Text("Type")
                    Spacer()
                    Text(publicKey.keyType.name)
                        .fontWeight(.medium)
                }

                HStack {
                    Text("Security Level")
                    Spacer()
                    SecurityLevelBadge(level: publicKey.securityLevel)
                }
            }

            // Public Key Section
            Section("Public Key") {
                Text(publicKey.data.toHexString())
                    .font(.system(.caption, design: .monospaced))
                    .textSelection(.enabled)
            }

            if currentKey.hasLimits || currentKey.contractBounds != nil {
                limitsSection
            }

            // Key Status / danger section
            keyStatusSection

            // Private Key Section
            if availability == .stored {
                Section("Private Key") {
                    HStack {
                        Image(systemName: "checkmark.circle.fill")
                            .foregroundColor(.green)
                        Text("Private key is stored securely")
                    }

                    Button(action: viewPrivateKey) {
                        Label("View Private Key", systemImage: "eye.fill")
                    }

                    Button(action: { showForgetKeyAlert = true }) {
                        Label("Forget Private Key", systemImage: "trash")
                    }
                    .foregroundColor(.red)
                }
            } else {
                if availability == .derived {
                    Section {
                        Label {
                            Text("Available from the recovery phrase")
                        } icon: {
                            Image(systemName: "checkmark.circle.fill")
                                .foregroundColor(.green)
                        }
                        .accessibilityIdentifier("keyDetail.derivedKey")
                    } header: {
                        Text("Private Key")
                    } footer: {
                        Text("The wallet derives this key each time it signs. No copy is stored on this device, so there is none to view, and you need not enter it below.")
                    }
                }

                Section("Add Private Key") {
                    VStack(alignment: .leading, spacing: 10) {
                        Text("Enter the private key for this public key")
                            .font(.caption)
                            .foregroundColor(.secondary)

                        TextField("Private key (hex or WIF)", text: $privateKeyInput)
                            .textFieldStyle(RoundedBorderTextFieldStyle())
                            .secretTextEntry()

                        if let error = validationError {
                            Text(error)
                                .font(.caption)
                                .foregroundColor(.red)
                        }
                    }

                    Button(action: validateAndStorePrivateKey) {
                        HStack {
                            if isValidating {
                                ProgressView()
                                    .progressViewStyle(CircularProgressViewStyle())
                                    .scaleEffect(0.8)
                            }
                            Text("Validate and Store")
                        }
                        .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(privateKeyInput.isEmpty || isValidating)
                }
            }
        }
        .onAppear(perform: readAvailability)
        .task(id: KeyDisableGate.Inputs(keys: identity.identityPublicKeys, wallet: managedWallet)) {
            let gate = await askDisableGate()
            guard !Task.isCancelled else { return }
            disableGate = gate
        }
        // The refresh this screen runs can change the key's row.
        .onChange(of: identity.keyAvailabilityInputs) { readAvailability() }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { readAvailability() }
        }
        .navigationTitle("Key #\(publicKey.id)")
        .navigationBarTitleDisplayMode(.inline)
        .sheet(isPresented: $showUpdateLimits) {
            // The new limits reach this screen through the key row the
            // wallet persists; the limits task below is keyed on them, so it
            // reads what is left of the budget again on its own.
            UpdateKeyLimitsView(identity: identity, publicKey: currentKey)
        }
        .alert("Success", isPresented: $showSuccessAlert) {
            Button("OK") {
                dismiss()
            }
        } message: {
            Text("Private key validated and stored successfully")
        }
        .alert("Forget Private Key?", isPresented: $showForgetKeyAlert) {
            Button("Cancel", role: .cancel) {}
            Button("Forget", role: .destructive) {
                forgetPrivateKey()
            }
        } message: {
            Text("Are you sure you want to forget this private key? Its stored copy is deleted from this device. A key the wallet derived can still sign from the recovery phrase; an imported key must be entered again to sign.")
        }
        .alert(
            "Forget Failed",
            isPresented: Binding(
                get: { forgetError != nil },
                set: { if !$0 { forgetError = nil } }
            )
        ) {
            Button("OK", role: .cancel) { forgetError = nil }
        } message: {
            Text(forgetError ?? "")
        }
        .alert("Disable Key #\(publicKey.id)?", isPresented: $showDisableConfirm) {
            Button("Cancel", role: .cancel) {}
            Button("Disable Key", role: .destructive) {
                Task { await disableKey() }
            }
        } message: {
            Text("This permanently and irreversibly disables key #\(publicKey.id) on-chain. It can never be re-enabled — you would have to add a new key instead. Continue?")
        }
        .alert(
            "Disable Failed",
            isPresented: Binding(
                get: { disableError != nil },
                set: { if !$0 { disableError = nil } }
            )
        ) {
            Button("OK", role: .cancel) { disableError = nil }
        } message: {
            Text(disableError ?? "")
        }
    }

    // MARK: - Limits section

    /// Protocol 14 limits and contract bounds. The total budget and the
    /// expiry are part of the key; what remains of the budget lives in
    /// Drive and is fetched when the section appears.
    private var limitsSection: some View {
        Section {
            if let bounds = currentKey.contractBounds {
                HStack {
                    Text("Bound to")
                    Spacer()
                    Text(KeyLimitsFormatting.bounds(bounds))
                        .fontWeight(.medium)
                        .multilineTextAlignment(.trailing)
                }
            }

            if let totalBudget = currentKey.totalBudget {
                HStack {
                    Text("Total budget")
                    Spacer()
                    Text(KeyLimitsFormatting.dash(totalBudget))
                        .fontWeight(.medium)
                }
                HStack {
                    Text("Remaining")
                    Spacer()
                    if isLoadingRemainingBudget {
                        ProgressView().controlSize(.small)
                    } else if let remaining = remainingBudget(for: totalBudget) {
                        Text(KeyLimitsFormatting.dash(remaining))
                            .fontWeight(.medium)
                            .foregroundColor(remaining == 0 ? .red : .primary)
                    } else if remainingBudgetError != nil {
                        Text("Unavailable")
                            .foregroundColor(.secondary)
                    } else {
                        Text("Unknown")
                            .foregroundColor(.secondary)
                    }
                }
                if let error = remainingBudgetError {
                    Text(error)
                        .font(.caption)
                        .foregroundColor(.red)
                }
            }

            if let expiresAt = currentKey.expiresAt {
                let expired = KeyLimitsFormatting.isExpired(expiresAt: expiresAt, now: Date())
                HStack {
                    Text("Expires")
                    Spacer()
                    VStack(alignment: .trailing, spacing: 2) {
                        Text(KeyLimitsFormatting.expiryDate(expiresAt))
                            .fontWeight(.medium)
                        Text(KeyLimitsFormatting.expiryRelative(expiresAt, now: Date()))
                            .font(.caption)
                            .foregroundColor(expired ? .red : .secondary)
                    }
                }
            }

            if currentKey.hasLimits {
                updateLimitsRow
            }
        } header: {
            Text("Limits")
        } footer: {
            if currentKey.hasLimits {
                Text("Platform refuses anything this key signs once its budget is spent or its expiry has passed. The limits cannot be lowered. The budget can be raised and the expiry extended by the identity's master key, or by a critical authentication key that has no limits and no contract bounds.")
            }
        }
        // Keyed on the limits too, so a raised key re-reads what is left
        // and asks Rust again.
        .task(id: LimitsTaskKey(key: currentKey)) {
            await loadRemainingBudget()
            await loadUpdateLimitsGate()
        }
    }

    private enum UpdateLimitsGate {
        case allowed
        case refused(String)
    }

    private struct LimitsTaskKey: Hashable {
        let id: UInt32
        let totalBudget: UInt64?
        let expiresAt: UInt64?
        let disabledAt: UInt64?

        init(key: IdentityPublicKey) {
            id = key.id
            totalBudget = key.totalBudget
            expiresAt = key.expiresAt
            disabledAt = key.disabledAt
        }
    }

    /// "Update Limits", enabled only when Rust's no-change preview answers;
    /// otherwise disabled with Rust's reason, as the forbidden Disable Key.
    @ViewBuilder
    private var updateLimitsRow: some View {
        switch updateLimitsGate {
        case .none:
            HStack {
                Label("Update Limits", systemImage: "arrow.up.circle")
                Spacer()
                ProgressView().controlSize(.small)
            }
            .foregroundColor(.secondary)
        case .allowed:
            Button {
                showUpdateLimits = true
            } label: {
                Label("Update Limits", systemImage: "arrow.up.circle")
            }
            .accessibilityIdentifier("keyLimits.update.open")
        case .refused(let reason):
            Button {
                // No-op: button is disabled.
            } label: {
                Label("Update Limits", systemImage: "arrow.up.circle")
            }
            .disabled(true)
            .accessibilityIdentifier("keyLimits.update.open")
            Text(reason)
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("keyLimits.update.unavailableReason")
        }
    }

    /// Ask Rust, with no change, whether this key's limits can be raised.
    /// The first time on this screen the wallet's copy of the identity is
    /// refreshed from Platform first (best effort), so a key added or raised
    /// on another client is not refused as unknown.
    @MainActor
    private func loadUpdateLimitsGate() async {
        guard currentKey.hasLimits else { return }
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            updateLimitsGate = .refused("Wallet not loaded; this identity's keys cannot sign here.")
            return
        }
        if !walletRefreshed {
            walletRefreshed = true
            do {
                try await wallet.refreshIdentity(identityId: identity.identityId)
            } catch {
                print("🔑 KeyDetailView: wallet identity refresh failed: \(error.localizedDescription)")
            }
        }
        do {
            let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
            _ = try await wallet.previewIdentityKeyLimitsUpdate(
                identityId: identity.identityId,
                keyId: publicKey.id,
                signer: signer
            )
            _ = signer  // keepalive: see KeychainSigner lifetime contract.
            updateLimitsGate = .allowed
        } catch {
            updateLimitsGate = .refused(error.localizedDescription)
        }
    }

    /// The remaining budget, only when it was read for `total`.
    private func remainingBudget(for total: UInt64) -> UInt64? {
        guard let reading = remainingReading, reading.forTotal == total else { return nil }
        return reading.remaining
    }

    @MainActor
    private func loadRemainingBudget() async {
        guard let total = currentKey.totalBudget, let sdk = appState.sdk else {
            remainingReading = nil
            return
        }
        remainingReading = nil
        remainingBudgetError = nil
        isLoadingRemainingBudget = true
        defer { isLoadingRemainingBudget = false }
        do {
            let budgets = try await sdk.fetchKeysRemainingBudgets(
                identityId: identity.identityIdBase58,
                keyIds: [publicKey.id]
            )
            // A newer total arrived while this was in flight: its own load
            // reads again, so this answer is dropped.
            guard currentKey.totalBudget == total else { return }
            remainingReading = (forTotal: total, remaining: budgets[publicKey.id] ?? nil)
        } catch {
            guard currentKey.totalBudget == total else { return }
            remainingBudgetError = error.localizedDescription
        }
    }

    // MARK: - Key Status section

    /// "Key Status" section: a read-only "Disabled" row when the key is
    /// already disabled, otherwise a destructive "Disable Key" action.
    /// When the wallet refuses the key, the button is rendered disabled
    /// with the wallet's reason below it.
    @ViewBuilder
    private var keyStatusSection: some View {
        Section("Key Status") {
            if currentKey.disabledAt != nil {
                HStack {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundColor(.red)
                    Text("Disabled")
                        .fontWeight(.medium)
                    Spacer()
                    Text("Permanent")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            } else {
                Button(role: .destructive) {
                    showDisableConfirm = true
                } label: {
                    HStack {
                        if isDisabling || disableGate == nil {
                            ProgressView()
                                .controlSize(.small)
                        }
                        Label("Disable Key", systemImage: "xmark.circle")
                    }
                }
                .disabled(isDisabling || disableGate != .allowed)
                Text(disableCaption)
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
        }
    }

    private var disableCaption: String {
        if case .refused(let reason) = disableGate { return reason }
        return "Disabling a key is permanent and irreversible on-chain."
    }

    private func askDisableGate() async -> KeyDisableGate {
        await KeyDisableGate.ask(managedWallet, identityId: identity.identityId, keyId: publicKey.id)
    }

    private func readAvailability() {
        availability = identity.keyAvailability()[publicKey.id]
    }

    private func viewPrivateKey() {
        // This will trigger the sheet presentation through the parent view
        // For now, we could show an alert or navigate to a secure view
    }

    /// Hands the typed text to the SDK, which has Rust read it and check it is
    /// this key's private key, stores it and records it on the key's row.
    private func validateAndStorePrivateKey() {
        isValidating = true
        validationError = nil
        let text = privateKeyInput
        let identityId = identity.identityId
        let keyId = publicKey.id
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)

        Task {
            // Off the main actor: the call blocks for a Keychain write and a save.
            let outcome = await Task.detached { () -> Result<String, Error> in
                Result { try signer.importIdentityPrivateKey(text, identityId: identityId, keyId: keyId) }
            }.value
            switch outcome {
            case .success:
                showSuccessAlert = true
            case .failure(let error):
                validationError = error.localizedDescription
            }
            isValidating = false
        }
    }

    /// Submit an `IdentityUpdate` that disables this key, signed by the
    /// identity's MASTER auth key via the wallet's `KeychainSigner`.
    ///
    /// Mirrors `AddIdentityKeyView.submit()`'s wallet + signer
    /// resolution: resolve the wallet from the identity's wallet
    /// linkage, build a `KeychainSigner` over the same model container,
    /// and pin it across the `await` with the `_ = signer` keepalive.
    /// On success, re-fetch the identity's keys (so the disabled badge
    /// appears) and pop back to the key list.
    @MainActor
    private func disableKey() async {
        // Ask again at submit time: the key set could have changed since
        // the view rendered (a background sync, a sibling disable).
        if case .refused(let reason) = await askDisableGate() {
            disableError = reason
            return
        }
        // The gate refuses no key that is gone or disabled already.
        guard let row = identity.identityPublicKeys.first(where: { $0.id == publicKey.id }),
            row.disabledAt == nil
        else { return }

        guard let walletId = identity.wallet?.walletId else {
            disableError = "Identity has no wallet linkage; cannot sign the disable transition."
            return
        }
        guard let wallet = walletManager.wallet(for: walletId) else {
            disableError = "Wallet not loaded in the wallet manager."
            return
        }
        guard let sdk = appState.sdk else {
            disableError = "SDK not initialized."
            return
        }

        isDisabling = true
        disableError = nil

        do {
            let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
            try await wallet.updateIdentity(
                identityId: identity.identityId,
                addPublicKeys: [],
                disablePublicKeyIds: [publicKey.id],
                signer: signer
            )
            _ = signer  // keepalive: see KeychainSigner lifetime contract.

            // Re-fetch balance + keys so the disabled badge appears
            // without a manual pull-to-refresh.
            try? await IdentityKeyRefresher.refreshBalanceAndKeys(
                identity: identity,
                wallet: identity.wallet.flatMap { walletManager.wallet(for: $0.walletId) },
                sdk: sdk,
                modelContext: modelContext
            )

            isDisabling = false
            dismiss()
        } catch {
            isDisabling = false
            disableError = error.localizedDescription
        }
    }

    /// The SDK removes this key's stored private key under both storage
    /// schemes and clears the key row's Keychain reference.
    private func forgetPrivateKey() {
        let identityId = identity.identityId
        let keyId = publicKey.id
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)

        Task {
            // Off the main actor: the call blocks for Keychain reads and deletes.
            let outcome = await Task.detached { () -> Result<Bool, Error> in
                Result { try signer.forgetIdentityPrivateKey(identityId: identityId, keyId: keyId) }
            }.value
            switch outcome {
            case .success:
                dismiss()
            case .failure(let error):
                forgetError = error.localizedDescription
            }
        }
    }
}
