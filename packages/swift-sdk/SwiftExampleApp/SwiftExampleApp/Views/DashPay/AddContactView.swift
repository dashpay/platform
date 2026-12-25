import SwiftUI
import SwiftData
import SwiftDashSDK

/// Add-contact sheet (restyled from `AddFriendView`).
///
/// Two modes: **Username (DPNS)** with live prefix search, and
/// **Identity ID** with inline base58 validation. Either way the
/// resolved target renders as a preview card that gates "Send
/// Request" (never a dead end: not-found offers
/// clear-and-retry instead of a terminal error).
struct AddContactView: View {
    let identity: PersistentIdentity
    /// Fires after a successful broadcast with the recipient id and
    /// the DPNS name used to find them (nil in ID mode). The tab
    /// root inserts the id into the optimistic-send overlay and
    /// records the DPNS hint.
    let onSent: (Identifier, String?) -> Void

    @EnvironmentObject var walletManager: PlatformWalletManager
    /// Observed for its bind: binding the shielded account restores the
    /// wallet's private payments, so the readiness is read again then.
    @EnvironmentObject var shieldedService: ShieldedService
    /// Read for why the shielded store could not be opened, which keeps the
    /// wallet's private payments waiting.
    @EnvironmentObject var walletManagerStore: WalletManagerStore
    @Environment(\.dismiss) private var dismiss
    @Environment(\.modelContext) private var modelContext

    private enum Mode: Hashable {
        case dpns, identityId
    }

    /// DPNS resolution states: typing → searching → not-found →
    /// found. `idle` covers "fewer than 2 characters typed".
    private enum SearchState: Equatable {
        case idle
        case searching
        case notFound
        case found([DpnsSearchResult])
    }

    @State private var mode: Mode = .dpns
    @State private var searchText = ""
    @State private var searchState: SearchState = .idle
    @State private var searchTask: Task<Void, Never>?

    /// DPNS mode: the result row the user picked. Resolution to a
    /// preview card; gates Send.
    @State private var selectedResult: DpnsSearchResult?

    @State private var idText = ""

    /// Optional DIP-15 `encryptedAccountLabel` the sender attaches to the
    /// receiving account they share. The recipient decrypts it and sees it
    /// as the contact's "Their account" hint.
    @State private var accountLabel = ""

    /// Send a private contact request (protocol version 15): paid from the
    /// wallet's shielded balance, so nothing on chain names either side.
    @State private var sendPrivately = false

    /// Route Rust reports for this identity on the network's DashPay contract.
    @State private var routeState: ContactRequestRouteState = .loading

    @State private var isSending = false
    @State private var errorMessage: String?

    /// Set when a private send or reply may have gone through (its result
    /// could not be confirmed): the view only offers to close, never to
    /// submit again, as `SendTransactionView` does for an unconfirmed spend.
    @State private var unconfirmedNotice: String?

    /// Whether the wallet holds the pair with the resolved recipient for a
    /// private request, as a send decides it (in flight, paid and not yet
    /// read back, or kept by the shielded store's journal until the payment
    /// is proven never to land), or for a public request awaiting its
    /// outcome (`contactRequestHolds`). While it does, Send is off and the
    /// footer offers the sync that settles it: the private one, which reads a
    /// landed request back, or the DashPay one, which settles a public
    /// request. Read from the wallet, so reopening this sheet keeps it. A
    /// failed read keeps Send off until a read succeeds.
    @State private var recipientPending = PrivateRepliesPendingSnapshot()

    /// Why the shielded store could not be opened, as last read with the
    /// pending state; nil when it is open.
    @State private var shieldedStoreFailure: String?

    /// The automatic refreshes made since the wallet's private payments were
    /// last read restored (`PrivatePaymentsRecovery.recheckDelay`).
    @State private var readinessRechecks = 0

    /// A private sync the footer started is running.
    @State private var isSyncingPrivate = false

    /// A DashPay sync the footer started is running.
    @State private var isCheckingPublic = false

    /// Send-collision flow.
    @State private var showCollisionAlert = false
    @State private var collisionRecipient: Identifier?

    /// Minimum prefix length before firing a search.
    private let minSearchLength = 2
    /// Debounce for the live search.
    private let searchDebounce: Duration = .milliseconds(300)

    // MARK: - Derived

    /// ID mode: parsed base58, nil while invalid.
    ///
    /// The 32-byte length gate keeps a partial id from becoming the
    /// recipient: `Data.identifier(fromBase58:)` decodes partial input to
    /// fewer bytes, which every wallet call refuses with
    /// `PlatformWalletError.invalidParameter`.
    private var parsedIdentityId: Identifier? {
        let trimmed = idText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              let decoded = Data.identifier(fromBase58: trimmed),
              decoded.count == 32
        else { return nil }
        return decoded
    }

    private var resolvedRecipient: Identifier? {
        switch mode {
        case .dpns: return selectedResult?.identityId
        case .identityId: return parsedIdentityId
        }
    }

    private var canSend: Bool {
        guard case .loaded(let route) = routeState, route != .keyExchangeKeysMissing else {
            return false
        }
        return resolvedRecipient != nil
            && resolvedRecipient != identity.identityId
            && !isSending
            && unconfirmedNotice == nil
            && resolvedRecipient.map(recipientPending.allowsSubmission(to:)) == true
    }

    /// Whether the footer shows the recipient's pending state: the wallet's
    /// private payments are being restored, a request to them awaits its
    /// outcome, a key exchange or private request to them is pending, or the
    /// wallet could not be read.
    private var recipientBlocked: Bool {
        guard let recipient = resolvedRecipient else { return false }
        return recipientPending.isRestoringPrivatePayments
            || recipientPending.isAwaitingOutcome(recipient)
            || recipientPending.isKeyExchangePending(recipient)
            || recipientPending.isPending(recipient)
            || recipientPending.isUnavailable
    }

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                Picker("Search by", selection: $mode) {
                    Text("Username (DPNS)").tag(Mode.dpns)
                    Text("Identity ID").tag(Mode.identityId)
                }
                .pickerStyle(.segmented)
                .padding()
                .accessibilityIdentifier("dashpay.addContact.mode")

                Form {
                    if case .failed(let message) = routeState {
                        Section {
                            VStack(alignment: .leading, spacing: 8) {
                                Text(message)
                                    .font(.caption)
                                    .foregroundColor(.red)
                                    .accessibilityIdentifier("dashpay.addContact.routeError")
                                Button("Retry") {
                                    Task { await loadRoute() }
                                }
                                .font(.caption)
                                .accessibilityIdentifier("dashpay.addContact.routeRetry")
                            }
                        }
                    } else if case .loaded(.keyExchangeKeysMissing) = routeState,
                              resolvedRecipient == nil {
                        Section {
                            Text(ContactRequestSubmissionOutcome.keyExchangeKeysMissingMessage)
                                .font(.caption)
                                .foregroundColor(.orange)
                                .accessibilityIdentifier("dashpay.addContact.keyExchangeNote")
                        }
                    }

                    switch mode {
                    case .dpns:
                        dpnsSections
                    case .identityId:
                        idSections
                    }

                    if let recipient = resolvedRecipient {
                        previewSection(recipient: recipient)
                        accountLabelSection
                        if case .loaded(.classical) = routeState {
                            sendPrivatelySection
                        }
                        sendSection
                    }

                    if let errorMessage {
                        Section {
                            Text(errorMessage)
                                .font(.caption)
                                .foregroundColor(.red)
                                .accessibilityIdentifier("dashpay.addContact.error")
                        }
                    }
                }
            }
            .navigationTitle("Add Contact")
            .task(id: resolvedRecipient) { await loadRoute() }
            .task(id: resolvedRecipient) { reloadRecipientPending() }
            // While the wallet's private payments stay unrestored, refresh
            // again after a pause: a restoration the wallet deferred behind a
            // busy store completes later and changes nothing this view
            // observes.
            .task(id: readinessRechecks) {
                guard readinessRechecks > 0 else { return }
                let due = await PrivatePaymentsRecovery.waitForRecheck(
                    after: recipientPending.readiness, attempt: readinessRechecks - 1,
                    sleep: { try await Task.sleep(for: $0) })
                if due { reloadRecipientPending() }
            }
            // A deferred restoration runs once the shielded scan holding the store
            // ends: refresh then too, ahead of the timer.
            .onChange(of: shieldedService.isSyncing) { _, syncing in
                if !syncing { reloadRecipientPending() }
            }
            .onChange(of: shieldedService.isBound) { _, _ in reloadRecipientPending() }
            // A DashPay sync settles a public request awaiting its outcome:
            // read the recipient's holds again when one ends, the background
            // pass included.
            .onChange(of: walletManager.dashPaySyncIsSyncing) { _, syncing in
                if !syncing { reloadRecipientPending() }
            }
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }
                        .disabled(isSending)
                        .accessibilityIdentifier("dashpay.addContact.cancel")
                }
            }
            .alert(
                "Request already received",
                isPresented: $showCollisionAlert,
                presenting: collisionRecipient
            ) { recipient in
                Button(CollisionAccept.of(route: routeState.route, sendPrivately: sendPrivately).buttonTitle) {
                    acceptIncoming(from: recipient)
                }
                .accessibilityIdentifier("dashpay.addContact.collision.accept")
                Button("Continue anyway") {
                    send(to: recipient)
                }
                .accessibilityIdentifier("dashpay.addContact.collision.continue")
            } message: { _ in
                Text(CollisionAccept.of(route: routeState.route, sendPrivately: sendPrivately).message)
            }
            .alert(
                "Submitted",
                isPresented: .constant(unconfirmedNotice != nil)
            ) {
                Button("Done") { dismiss() }
                    .accessibilityIdentifier("dashpay.addContact.submitted.done")
            } message: {
                if let unconfirmedNotice {
                    Text(unconfirmedNotice)
                }
            }
        }
    }

    // MARK: - DPNS mode (§6.4 four-state machine)

    @ViewBuilder
    private var dpnsSections: some View {
        Section {
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass")
                    .foregroundColor(.secondary)
                TextField("Search usernames", text: $searchText)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("dashpay.addContact.input")
                if !searchText.isEmpty {
                    Button {
                        clearSearch()
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundColor(.secondary)
                    }
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier("dashpay.addContact.clear")
                }
            }

            switch searchState {
            case .idle:
                if searchText.trimmingCharacters(in: .whitespacesAndNewlines).count < minSearchLength {
                    Text("Type at least \(minSearchLength) characters to search.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            case .searching:
                HStack(spacing: 10) {
                    ProgressView()
                    Text("Searching…")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            case .notFound:
                // Never a dead end — message + clear-and-retry.
                VStack(alignment: .leading, spacing: 8) {
                    Text("No usernames match \"\(searchText)\".")
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Button("Clear and try again") {
                        clearSearch()
                    }
                    .font(.caption)
                    .accessibilityIdentifier("dashpay.addContact.retry")
                }
            case .found(let results):
                ForEach(results) { result in
                    Button {
                        selectedResult = result
                        errorMessage = nil
                    } label: {
                        HStack(spacing: 10) {
                            DashPayAvatarView(
                                avatarUrl: nil,
                                displayName: result.fullName,
                                size: 32
                            )
                            VStack(alignment: .leading, spacing: 2) {
                                Text(result.fullName)
                                    .font(.subheadline)
                                    .foregroundColor(.primary)
                                Text(result.identityId.toBase58String().prefix(16) + "…")
                                    .font(.caption2)
                                    .foregroundColor(.secondary)
                            }
                            Spacer()
                            if selectedResult == result {
                                Image(systemName: "checkmark.circle.fill")
                                    .foregroundColor(.blue)
                            }
                        }
                    }
                    .accessibilityIdentifier(
                        "dashpay.addContact.result.\(result.fullName)"
                    )
                }
            }
        } header: {
            Text("Username")
        } footer: {
            Text("Live search against the Dash Platform Name Service.")
        }
        .onChange(of: searchText) { _, newValue in
            scheduleSearch(for: newValue)
        }
    }

    private func clearSearch() {
        searchTask?.cancel()
        searchText = ""
        searchState = .idle
        selectedResult = nil
    }

    /// Debounced (~300 ms) prefix search; min 2 chars. Cancels any
    /// in-flight lookup when the prefix changes.
    private func scheduleSearch(for text: String) {
        searchTask?.cancel()
        selectedResult = nil
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count >= minSearchLength else {
            searchState = .idle
            return
        }
        searchTask = Task { @MainActor in
            try? await Task.sleep(for: searchDebounce)
            guard !Task.isCancelled else { return }
            guard let wallet = try? requireWallet() else {
                searchState = .idle
                errorMessage = "No wallet available for this identity"
                return
            }
            searchState = .searching
            do {
                let results = try await wallet.searchDpnsNames(prefix: trimmed, limit: 10)
                guard !Task.isCancelled else { return }
                searchState = results.isEmpty ? .notFound : .found(results)
            } catch {
                guard !Task.isCancelled else { return }
                searchState = .idle
                errorMessage = "Search failed: \(error.localizedDescription)"
            }
        }
    }

    // MARK: - Identity ID mode

    @ViewBuilder
    private var idSections: some View {
        Section {
            TextField("Paste identity ID (base58)", text: $idText)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .accessibilityIdentifier("dashpay.addContact.idInput")

            // Inline validation gates the send button (§6.4).
            if !idText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                && parsedIdentityId == nil {
                Text("Not a valid identity id (expected base58)")
                    .font(.caption)
                    .foregroundColor(.red)
            }
        } header: {
            Text("Identity ID")
        } footer: {
            Text("The contact's unique Platform identity identifier.")
        }
    }

    // MARK: - Preview + send

    /// Resolved-target preview card — Send is only reachable from
    /// here (§6.4 "found" state). Profile data is a cache-only read;
    /// most unknown identities won't have one, so the card falls
    /// back to the DPNS name / truncated id.
    private func previewSection(recipient: Identifier) -> some View {
        let profile = cachedProfile(recipient)
        let name = previewDisplayName(recipient: recipient, profile: profile)
        return Section("Send to") {
            HStack(spacing: 10) {
                DashPayAvatarView(
                    avatarUrl: profile?.avatarUrl,
                    displayName: name
                )
                VStack(alignment: .leading, spacing: 2) {
                    Text(name)
                        .font(.headline)
                    Text(recipient.toBase58String().prefix(20) + "…")
                        .font(.caption)
                        .foregroundColor(.secondary)
                    if let msg = profile?.publicMessage?
                        .trimmingCharacters(in: .whitespacesAndNewlines),
                       !msg.isEmpty {
                        Text(msg)
                            .font(.caption2)
                            .foregroundColor(.secondary)
                            .lineLimit(2)
                    }
                }
                Spacer()
            }
            if recipient == identity.identityId {
                Text("That's this identity — pick someone else.")
                    .font(.caption)
                    .foregroundColor(.red)
            }
        }
    }

    /// Optional account-label field (DIP-15 `encryptedAccountLabel`). Empty
    /// → no label is sent. Shown once a recipient is resolved.
    private var accountLabelSection: some View {
        Section("Account label (optional)") {
            TextField("e.g. Main wallet", text: $accountLabel)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .accessibilityIdentifier("dashpay.addContact.accountLabel")
        }
    }

    private var sendPrivatelySection: some View {
        Section {
            Toggle("Send privately", isOn: $sendPrivately)
                .accessibilityIdentifier("dashpay.addContact.sendPrivately")
        } footer: {
            Text("Paid from this wallet's shielded balance, so nothing on chain names either of you.")
        }
    }

    private var sendSection: some View {
        Section {
            Button {
                attemptSend()
            } label: {
                HStack {
                    Spacer()
                    if isSending {
                        ProgressView()
                    } else {
                        Label("Send Request", systemImage: "paperplane")
                    }
                    Spacer()
                }
            }
            .disabled(!canSend)
            .accessibilityIdentifier("dashpay.addContact.send")
        } footer: {
            sendSectionFooter
        }
    }

    @ViewBuilder
    private var sendSectionFooter: some View {
        let showsRouteNote = routeState == .loaded(.keyExchange)
            || routeState == .loaded(.keyExchangeKeysMissing)
        let blockedRecipient = recipientBlocked ? resolvedRecipient : nil
        if showsRouteNote || blockedRecipient != nil {
            VStack(alignment: .leading, spacing: 6) {
                if case .loaded(.keyExchange) = routeState {
                    Text(ContactRequestSubmissionOutcome.keyExchangeFooterMessage)
                        .accessibilityIdentifier("dashpay.addContact.keyExchangeNote")
                } else if case .loaded(.keyExchangeKeysMissing) = routeState {
                    Text(ContactRequestSubmissionOutcome.keyExchangeKeysMissingMessage)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("dashpay.addContact.keyExchangeNote")
                }
                if let recipient = blockedRecipient {
                    Text(ContactRequestSubmissionOutcome.rowMessage(
                        pending: recipientPending.isPending(recipient),
                        keyExchangePending: recipientPending.isKeyExchangePending(recipient),
                        awaitingOutcome: recipientPending.isAwaitingOutcome(recipient),
                        restoring: recipientPending.isRestoringPrivatePayments,
                        restoreFailure: recipientPending.restoreFailure,
                        shieldedStoreFailure: shieldedStoreFailure,
                        unavailable: recipientPending.isUnavailable,
                        error: nil
                    ) ?? "")
                    .accessibilityIdentifier("dashpay.addContact.pending")
                    // A DashPay sync settles a public request awaiting its
                    // outcome, and a private or key-exchange sync a pending
                    // request; neither restores private payments, so neither is
                    // offered for that.
                    if recipientPending.isRestoringPrivatePayments {
                        EmptyView()
                    } else if recipientPending.isAwaitingOutcome(recipient) {
                        Button {
                            checkPublicRequest()
                        } label: {
                            if isCheckingPublic {
                                ProgressView()
                            } else {
                                Text("Check again")
                            }
                        }
                        .disabled(isCheckingPublic)
                        .accessibilityIdentifier("dashpay.addContact.checkPublic")
                    } else {
                        Button {
                            syncPrivateRequests()
                        } label: {
                            if isSyncingPrivate {
                                ProgressView()
                            } else {
                                Text(routeState == .loaded(.keyExchange)
                                    ? "Sync requests"
                                    : "Sync private requests")
                            }
                        }
                        .disabled(isSyncingPrivate)
                        .accessibilityIdentifier("dashpay.addContact.syncPrivate")
                    }
                }
            }
        }
    }

    /// Shows `state`, read for `recipient`, while they are still the one on
    /// the form.
    private func showRoute(_ state: ContactRequestRouteState, for recipient: Identifier?) {
        if recipient == resolvedRecipient { routeState = state }
    }

    private func loadRoute() async {
        let recipient = resolvedRecipient
        routeState = .loading
        do {
            let wallet = try requireWallet()
            let route = try await wallet.contactRequestRoute(
                identityId: identity.identityId, contactId: recipient)
            guard !Task.isCancelled else { return }
            showRoute(.loaded(route), for: recipient)
        } catch {
            guard !Task.isCancelled else { return }
            showRoute(.failed(PlatformRefusalText.describe(error)), for: recipient)
        }
    }

    /// Re-read from the wallet its readiness (`PrivatePaymentsRecovery.refresh`:
    /// the wallet is asked to retry a restoration first when its payments are
    /// not restored, and the readiness shown is read after that), then
    /// whether it holds the pair with the resolved recipient for a private
    /// request or for a public request awaiting its outcome, and keep
    /// refreshing on a timer while the payments stay unrestored.
    private func reloadRecipientPending() {
        let contactIds = resolvedRecipient.map { [$0] } ?? []
        let wallet = try? requireWallet()
        let identityId = identity.identityId
        let refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness: recipientPending.readiness,
            storeFailure: walletManagerStore.shieldedStoreFailure(of: walletManager),
            readReadiness: { privateContactReadiness(wallet: wallet, identityId: identityId) },
            configureAgain: { walletManagerStore.configureShieldedAgain(walletManager) }
        )
        recipientPending.recordReadiness(refreshed.readiness, restoreFailure: refreshed.restoreFailure)
        shieldedStoreFailure = refreshed.storeFailure
        recipientPending.record(
            contactRequestHolds(wallet: wallet, identityId: identityId, contactIds: contactIds),
            for: contactIds
        )
        if PrivatePaymentsRecovery.recheckDelay(after: recipientPending.readiness, attempt: readinessRechecks) != nil {
            readinessRechecks += 1
        } else if recipientPending.readiness?.privatePaymentsRestored == true {
            readinessRechecks = 0
        }
    }

    /// Read the private store, which settles a pending private request, then
    /// re-read the recipient's pending state: Send comes back once nothing
    /// is pending, for the user to try again.
    private func syncPrivateRequests() {
        isSyncingPrivate = true
        let isKeyExchange = routeState == .loaded(.keyExchange)
        Task { @MainActor in
            defer { isSyncingPrivate = false }
            if let wallet = try? requireWallet() {
                if isKeyExchange {
                    if let notice = await syncKeyExchangeContactRequests(wallet) {
                        errorMessage = notice
                    } else {
                        recipientPending.clearKeyExchangePending()
                    }
                } else if let notice = await syncPrivateContactRequests(wallet) {
                    errorMessage = notice
                }
            }
            reloadRecipientPending()
        }
    }

    /// Run a DashPay sync, which settles a public request awaiting its
    /// outcome first (attaching to one already running), then re-read the
    /// recipient's holds: Send comes back once the wallet frees the pair,
    /// and a request found is recorded as sent.
    private func checkPublicRequest() {
        isCheckingPublic = true
        Task { @MainActor in
            defer { isCheckingPublic = false }
            await attachOrStartSync(walletManager)
            reloadRecipientPending()
        }
    }

    private func previewDisplayName(
        recipient: Identifier,
        profile: DashPayProfile?
    ) -> String {
        dashPayContactDisplayName(
            contactId: recipient,
            alias: nil,
            profileDisplayName: profile?.displayName,
            dpnsLabel: selectedResult?.fullName
        )
    }

    private func cachedProfile(_ contactId: Identifier) -> DashPayProfile? {
        guard let wallet = try? requireWallet() else { return nil }
        return dashPayCachedProfile(
            wallet: wallet,
            ownerIdentityId: identity.identityId,
            contactId: contactId
        )
    }

    private func requireWallet() throws -> ManagedPlatformWallet {
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            throw PlatformWalletError.walletOperation(
                "No loaded wallet for identity \(identity.identityIdBase58)"
            )
        }
        return wallet
    }

    // MARK: - Send flow (§6.4 collision check first)

    /// Check the local store for a pending incoming request from the
    /// target before sending — if one exists, surface the collision
    /// alert (Accept / Continue anyway) instead of silently
    /// double-requesting.
    private func attemptSend() {
        guard let recipient = resolvedRecipient else { return }
        errorMessage = nil

        if hasPendingIncomingRequest(from: recipient) {
            collisionRecipient = recipient
            showCollisionAlert = true
        } else {
            send(to: recipient)
        }
    }

    /// A *pending* incoming request = incoming row present with no
    /// outgoing row for the same contact (an established pair has
    /// both, and re-requesting an established contact is pointless
    /// but harmless — no alert for that).
    private func hasPendingIncomingRequest(from recipient: Identifier) -> Bool {
        let ownerId = identity.identityId
        let contactId = recipient
        let descriptor = FetchDescriptor<PersistentDashpayContactRequest>(
            predicate: #Predicate {
                $0.ownerIdentityId == ownerId && $0.contactIdentityId == contactId
            }
        )
        guard let rows = try? modelContext.fetch(descriptor), !rows.isEmpty else {
            return false
        }
        return rows.contains { !$0.isOutgoing } && !rows.contains { $0.isOutgoing }
    }

    private func send(to recipient: Identifier) {
        isSending = true
        errorMessage = nil
        // Fixed at the tap: the form can change while the route is read.
        let shownRoute = routeState.route
        let sendPrivately = self.sendPrivately
        let label = accountLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        Task { @MainActor in
            defer { isSending = false }
            var submittedRoute: ContactRequestRoute?
            do {
                let wallet = try requireWallet()
                let route = try await wallet.contactRequestRoute(
                    identityId: identity.identityId, contactId: recipient)
                showRoute(.loaded(route), for: recipient)
                submittedRoute = route
                if route != shownRoute && route != .keyExchangeKeysMissing {
                    errorMessage = ContactRequestSubmissionOutcome.routeChangedMessage
                    return
                }
                switch route {
                case .classical:
                    // Both classical sends sign with the same identity signer.
                    let signer = KeychainSigner(
                        modelContainer: modelContext.container,
                        network: identity.network
                    )
                    if sendPrivately {
                        _ = try await walletManager.sendPrivateContactRequest(
                            walletId: wallet.walletId,
                            resolver: MnemonicResolver(),
                            senderIdentityId: identity.identityId,
                            recipientIdentityId: recipient,
                            accountLabel: label.isEmpty ? nil : label,
                            signer: signer
                        )
                    } else {
                        _ = try await wallet.sendContactRequest(
                            senderIdentityId: identity.identityId,
                            recipientIdentityId: recipient,
                            accountLabel: label.isEmpty ? nil : label,
                            signer: signer
                        )
                    }
                case .keyExchange:
                    let credentials = makeKeyExchangeCredentials()
                    _ = try await walletManager.sendKeyExchangeContactRequest(
                        walletId: wallet.walletId,
                        resolver: credentials.resolver,
                        secretStore: credentials.secretStore,
                        senderIdentityId: identity.identityId,
                        recipientIdentityId: recipient,
                        accountLabel: label.isEmpty ? nil : label
                    )
                case .keyExchangeKeysMissing:
                    errorMessage = ContactRequestSubmissionOutcome.keyExchangeKeysMissingMessage
                    return
                }
                onSent(recipient, mode == .dpns ? selectedResult?.fullName : nil)
                kickDashPaySync(walletManager)
                dismiss()
            } catch {
                if submittedRoute == nil {
                    let message = PlatformRefusalText.describe(error)
                    showRoute(.failed(message), for: recipient)
                    errorMessage = message
                    return
                }
                let outcome = ContactRequestSubmissionOutcome.of(error)
                recipientPending.recordOutcome(outcome, for: recipient)
                switch outcome {
                case .mayHaveGoneThrough:
                    // Pending, not failed: the next sync settles it.
                    onSent(recipient, mode == .dpns ? selectedResult?.fullName : nil)
                    kickDashPaySync(walletManager)
                    unconfirmedNotice = ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage
                case .publicRequestUnconfirmed:
                    // Nothing was signed: an earlier public request to the
                    // recipient awaits its outcome. The footer shows it being
                    // checked, with the DashPay sync, never a retry.
                    kickDashPaySync(walletManager)
                case .privateRequestPending, .keyExchangePending:
                    // Nothing was sent: the wallet holds the pair. The footer
                    // shows it as pending until a sync settles it.
                    break
                case .privatePaymentsNotRestored:
                    // Nothing was sent: the footer shows the wallet setting up
                    // its private payments until its readiness says restored.
                    break
                case .privateStoreNotRead:
                    // Nothing was sent and nothing is pending: Send stays on,
                    // and sending again continues the read.
                    errorMessage = ContactRequestSubmissionOutcome.privateStoreNotReadMessage
                case .failed(let message):
                    errorMessage = message
                }
                if submittedRoute != .keyExchange {
                    reloadRecipientPending()
                }
            }
        }
    }

    /// Collision-alert "Accept" path: resolve the live incoming
    /// `ContactRequest` and accept it, establishing the contact directly
    /// instead of sending a redundant request.
    private func acceptIncoming(from recipient: Identifier) {
        // A private request to this contact may be pending in the wallet.
        guard recipientPending.allowsSubmission(to: recipient) else { return }
        // "Send privately" is the user's choice of a private request on
        // classical networks, so it holds for the accept too (`CollisionAccept`).
        let accept = CollisionAccept.of(sendPrivately: sendPrivately)
        let shownRoute = routeState.route
        isSending = true
        errorMessage = nil
        Task { @MainActor in
            defer { isSending = false }
            var submittedRoute: ContactRequestRoute?
            do {
                let wallet = try requireWallet()
                let route = try await wallet.contactRequestRoute(
                    identityId: identity.identityId, contactId: recipient)
                showRoute(.loaded(route), for: recipient)
                submittedRoute = route
                if route != shownRoute && route != .keyExchangeKeysMissing {
                    errorMessage = ContactRequestSubmissionOutcome.routeChangedMessage
                    return
                }
                if route == .keyExchangeKeysMissing {
                    errorMessage = ContactRequestSubmissionOutcome.keyExchangeKeysMissingMessage
                    return
                }
                let managed = try wallet.managedIdentity(identityId: identity.identityId)
                guard let request = try managed.getIncomingContactRequest(
                    senderId: recipient
                ) else {
                    errorMessage = "Their request isn't in local state — pull to refresh and accept it from Requests."
                    return
                }
                switch route {
                case .classical:
                    let signer = KeychainSigner(
                        modelContainer: modelContext.container,
                        network: identity.network
                    )
                    switch accept {
                    case .privateReply:
                        // A private reply, paid from the shielded balance, even to
                        // a request that came publicly.
                        _ = try await walletManager.acceptPrivateContactRequest(
                            walletId: wallet.walletId,
                            resolver: MnemonicResolver(),
                            request: request,
                            signer: signer
                        )
                    case .replyInKind:
                        // The wallet replies the way the request came: privately
                        // (paid from the shielded balance) or with a document.
                        _ = try await walletManager.acceptContactRequestReplyingInKind(
                            walletId: wallet.walletId,
                            resolver: MnemonicResolver(),
                            request: request,
                            signer: signer
                        )
                    }
                case .keyExchange:
                    let credentials = makeKeyExchangeCredentials()
                    _ = try await walletManager.acceptContactRequestThroughKeyExchange(
                        walletId: wallet.walletId,
                        resolver: credentials.resolver,
                        secretStore: credentials.secretStore,
                        request: request
                    )
                case .keyExchangeKeysMissing:
                    return
                }
                kickDashPaySync(walletManager)
                dismiss()
            } catch {
                if submittedRoute == nil {
                    let message = PlatformRefusalText.describe(error)
                    showRoute(.failed(message), for: recipient)
                    errorMessage = message
                    return
                }
                let outcome = ContactRequestSubmissionOutcome.of(error)
                recipientPending.recordOutcome(outcome, for: recipient)
                switch outcome {
                case .mayHaveGoneThrough:
                    kickDashPaySync(walletManager)
                    unconfirmedNotice = ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage
                case .publicRequestUnconfirmed:
                    // Nothing was signed: the footer shows the pair being
                    // checked, with the DashPay sync, never a retry.
                    kickDashPaySync(walletManager)
                case .privateRequestPending, .keyExchangePending:
                    // Nothing was sent: the footer offers the sync.
                    break
                case .privatePaymentsNotRestored:
                    break
                case .privateStoreNotRead:
                    errorMessage = ContactRequestSubmissionOutcome.privateStoreNotReadMessage
                case .failed(let message):
                    errorMessage = "Accept failed: \(message)"
                }
                if submittedRoute != .keyExchange {
                    reloadRecipientPending()
                }
            }
        }
    }
}
