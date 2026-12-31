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
    /// The user does not want this contact to pay them at a shielded address. Counts for
    /// the two older kinds only, as `sendPrivately`: a request through a key exchange
    /// always gives one.
    @State private var noShieldedAddress = false

    /// How Rust says the resolved recipient is reached. Read when they are
    /// picked, for the form to show, and again right before a send.
    @State private var routeState: ContactRequestRouteState = .loading

    /// A send or accept of this sheet runs.
    @State private var isSending = false

    /// What is being sent now, by this sheet or by another screen.
    @ObservedObject private var activity = ContactRequestActivity.shared

    /// Why nothing was sent, or found.
    @State private var failure: AddContactError?

    /// Set when nothing is left to submit: a private send or reply may have
    /// gone through (its result could not be confirmed) or is paid for and not
    /// read back yet, or the contact has the request already. The view only
    /// offers to close, never to submit again, as `SendTransactionView` does
    /// for an unconfirmed spend.
    @State private var closingNotice: ContactRequestClosingNotice?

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

    /// What the wallet says of the latest requests between the two, read with it.
    @State private var latest = LatestRequestsRead()
    @State private var latestReads = 0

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
    @State private var collision: Collision?

    /// What the collision alert asks: whether to accept the recipient's request in
    /// this way.
    private struct Collision {
        let recipient: Identifier
        let accept: CollisionAccept
    }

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

    /// The name the recipient was picked by, `nil` in ID mode: a result picked
    /// before the mode was changed names another identity than the pasted id.
    private var resolvedName: String? {
        mode == .dpns ? selectedResult?.fullName : nil
    }

    private var canSend: Bool {
        guard let route = routeState.route, route.missingKeys == nil else { return false }
        return resolvedRecipient != nil
            && resolvedRecipient != identity.identityId
            && !isSending
            && closingNotice == nil
            && !isAddressAlwaysGiven
            && resolvedRecipient.map { offers(to: $0).submit } == true
    }

    private func pair(_ recipient: Identifier) -> ContactRequestPair {
        ContactRequestPair(identityId: identity.identityId, contactId: recipient)
    }

    private func isRunning(to recipient: Identifier) -> Bool { activity.isRunning(pair(recipient)) }

    /// Whether the wallet has a request of ours to them through a key exchange.
    /// Nil while it is asked, and when it could not say.
    private func isSentThroughKeyExchange(to recipient: Identifier) -> Bool? {
        latest.current(of: pair(recipient), activity)?.isSentThroughKeyExchange
    }

    private func offers(to recipient: Identifier) -> ContactRequestOffers {
        activity.offers(
            pair(recipient), holds: recipientPending,
            sentThroughKeyExchange: isSentThroughKeyExchange(to: recipient))
    }

    private func notice(for recipient: Identifier) -> EarlierRequestNotice? {
        activity.notice(
            of: pair(recipient), holds: recipientPending,
            sentThroughKeyExchange: isSentThroughKeyExchange(to: recipient))
    }

    var body: some View {
        // Reads the wallet, so once for each time it is drawn
        let notes = self.notes
        return NavigationStack {
            VStack(spacing: 0) {
                Picker("Search by", selection: $mode) {
                    Text("Username (DPNS)").tag(Mode.dpns)
                    Text("Identity ID").tag(Mode.identityId)
                }
                .pickerStyle(.segmented)
                .padding()
                .disabled(isSending)
                .accessibilityIdentifier("dashpay.addContact.mode")

                Form {
                    // Fixed while it sends: what the form says is about the
                    // contact it sends to.
                    Group {
                        switch mode {
                        case .dpns:
                            dpnsSections
                        case .identityId:
                            idSections
                        }

                        if let recipient = resolvedRecipient {
                            previewSection(recipient: recipient)
                            accountLabelSection
                            // The choice between the older two kinds. A request
                            // through a key exchange is private anyway.
                            if routeState.route == .classical {
                                sendPrivatelySection
                            }
                            if routeState.route == .classical || isAddressAlwaysGiven {
                                noShieldedAddressSection
                            }
                        }
                    }
                    .disabled(isSending)

                    // Above the button: under it they are out of view after a tap.
                    AddContactNoteSections(
                        notes: notes, isSyncing: isSyncingPrivate, isChecking: isCheckingPublic,
                        onSync: syncPrivateRequests, onCheck: checkPublicRequest,
                        onRetry: resolvedRecipient.flatMap { recipient in
                            offersRetry(to: recipient) ? { retryHeldRequest(to: recipient) } : nil
                        })
                    if let recipient = resolvedRecipient {
                        sendSection(recipient: recipient)
                    }
                }
                .bringsWaitIntoView(notes)
            }
            .onChange(of: notes) { old, new in
                guard new.hasArrived(since: old) else { return }
                failure = nil
                if case .failed = routeState { Task { await loadRoute() } }
            }
            .navigationTitle("Add Contact")
            // What came of one contact is not said of the next
            .onChange(of: resolvedRecipient) { _, _ in failure = nil }
            .task(id: resolvedRecipient) { reloadRecipientPending() }
            .readsLatestRequests(
                of: resolvedRecipient.map(pair), walletId: identity.wallet?.walletId, reads: latestReads, into: $latest)
            .task(id: resolvedRecipient) { await loadRoute() }
            // One that another screen started ends here
            .onChange(of: activity.running) { _, _ in reloadRecipientPending() }
            // A request that is being sent must not lose its outcome
            .interactiveDismissDisabled(isSending)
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
                presenting: collision
            ) { collision in
                Button(collision.accept.buttonTitle) {
                    acceptIncoming(from: collision.recipient, as: collision.accept)
                }
                .accessibilityIdentifier("dashpay.addContact.collision.accept")
                Button("Continue anyway") {
                    send(to: collision.recipient)
                }
                .accessibilityIdentifier("dashpay.addContact.collision.continue")
            } message: { collision in
                Text(collision.accept.message)
            }
            .alert(
                closingNotice?.title ?? "",
                isPresented: .constant(closingNotice != nil)
            ) {
                if let recipient = resolvedRecipient, let way = closingNotice?.sendsAgain {
                    Button("Send again") {
                        closingNotice = nil
                        send(to: recipient, again: way)
                    }
                    .accessibilityIdentifier("dashpay.addContact.sendAgain")
                }
                Button("Done") { dismiss() }
                    .accessibilityIdentifier("dashpay.addContact.submitted.done")
            } message: {
                if let closingNotice {
                    Text(closingNotice.message)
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
                        failure = nil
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
        // At once: the results of the text before must not be picked for this one.
        searchState = .searching
        searchTask = Task { @MainActor in
            try? await Task.sleep(for: searchDebounce)
            guard !Task.isCancelled else { return }
            guard let wallet = try? requireWallet() else {
                searchState = .idle
                failure = .init(text: "No wallet available for this identity")
                return
            }
            do {
                let results = try await wallet.searchDpnsNames(prefix: trimmed, limit: 10)
                guard !Task.isCancelled else { return }
                searchState = results.isEmpty ? .notFound : .found(results)
                failure = failure?.afterRead()
            } catch {
                guard !Task.isCancelled else { return }
                searchState = .idle
                failure = .init(text: "Search failed: \(error.localizedDescription)", isOfRead: true)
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
            Text(AddContactNotes.ofSwitch(sendPrivately: sendPrivately))
                .accessibilityIdentifier("dashpay.addContact.sendPrivately.note")
        }
    }

    private var noShieldedAddressSection: some View {
        Section {
            Toggle("Don't allow shielded payments", isOn: $noShieldedAddress)
                .accessibilityIdentifier("dashpay.addContact.noShieldedAddress")
        } footer: {
            Text(AddContactNotes.ofSwitch(
                noShieldedAddress: noShieldedAddress, isAlwaysGiven: isAddressAlwaysGiven))
                .foregroundColor(isAddressAlwaysGiven ? FailureMark.failed.tint : nil)
                .accessibilityIdentifier("dashpay.addContact.noShieldedAddress.note")
        }
    }

    /// **Don't allow shielded payments** is on for a contact whose request always gives an
    /// address. It stays, says so, and **Send** is off until it is turned off.
    private var isAddressAlwaysGiven: Bool { noShieldedAddress && routeState.route == .keyExchange }

    /// What the older sends and accepts are asked for. Not offered on another route,
    /// where what the form still holds counts for nothing.
    private var shieldedAddress: ShieldedAddressChoice {
        noShieldedAddress && routeState.route == .classical ? .leaveOut : .give
    }

    private var notes: AddContactNotes {
        guard let recipient = resolvedRecipient else {
            return AddContactNotes(wait: nil, hasEarlierRequest: false, notice: nil, error: failure)
        }
        return AddContactNotes(
            wait: recipientPending.wait(
                of: recipient, isSubmitting: isRunning(to: recipient), refusal: inFlightText(for: recipient),
                shieldedStoreFailure: shieldedStoreFailure),
            hasEarlierRequest: activity.earlierRequest(
                to: pair(recipient), holds: recipientPending,
                sentThroughKeyExchange: isSentThroughKeyExchange(to: recipient)) != nil,
            notice: notice(for: recipient),
            error: failure)
    }

    private func inFlightText(for recipient: Identifier) -> String? {
        guard case .inFlight(let text)? = notice(for: recipient) else { return nil }
        return text
    }

    private func sendSection(recipient: Identifier) -> some View {
        Section {
            Button {
                attemptSend()
            } label: {
                HStack {
                    Spacer()
                    if isSending || isRunning(to: recipient) {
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
            VStack(alignment: .leading, spacing: 6) {
                if recipient != identity.identityId {
                    ContactRequestRouteNote(
                        state: routeState,
                        identifierPrefix: "dashpay.addContact.route",
                        onRetry: { Task { await loadRoute() } }
                    )
                }
                if let running = activity.runningNote(of: pair(recipient), canLeave: !isSending) {
                    Text(running)
                        .accessibilityIdentifier("dashpay.addContact.running")
                }
            }
        }
    }

    /// Re-read from the wallet its readiness (`PrivatePaymentsRecovery.refresh`:
    /// the wallet is asked to retry a restoration first when its payments are
    /// not restored, and the readiness shown is read after that), then
    /// whether it holds the pair with the resolved recipient for a private
    /// request or for a public request awaiting its outcome, and keep
    /// refreshing on a timer while the payments stay unrestored.
    private func reloadRecipientPending() {
        latestReads += 1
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

    /// How the recipient is reached, for the form (`contactRequestRoute`).
    private func loadRoute() async {
        guard let recipient = resolvedRecipient, recipient != identity.identityId else { return }
        routeState = .loading
        let state: ContactRequestRouteState
        do {
            state = .loaded(try await contactRequestRoute(
                wallet: requireWallet(), identityId: identity.identityId, contactId: recipient))
        } catch {
            state = .failed(ContactReadError.text(ofRead: error))
        }
        show(state, for: recipient)
        if state.route != nil { failure = failure?.afterRead() }
        // The read before the route may have ended the recipient's hold
        reloadRecipientPending()
    }

    /// Show `state`, read for `recipient`, while they are still the one picked.
    private func show(_ state: ContactRequestRouteState, for recipient: Identifier) {
        if recipient == resolvedRecipient { routeState = state }
    }

    /// Asks for the route again right before a send or accept that the user
    /// decided on seeing `shown`. Returns whether it still holds; otherwise the
    /// form shows the new one, and nothing is sent.
    private func confirmRoute(
        _ shown: ContactRequestRoute, to recipient: Identifier, wallet: ManagedPlatformWallet
    ) async throws -> Bool {
        let now = try await contactRequestRoute(
            wallet: wallet, identityId: identity.identityId, contactId: recipient)
        show(.loaded(now), for: recipient)
        if now != shown { failure = .init(text: ContactRequestRoute.changedMessage) }
        return now == shown
    }

    /// Read the private stores, which settles a pending private request, then
    /// re-read the recipient's pending state: Send comes back once nothing
    /// is pending, for the user to try again.
    private func syncPrivateRequests() {
        isSyncingPrivate = true
        Task { @MainActor in
            defer { isSyncingPrivate = false }
            if let wallet = try? requireWallet() {
                let start = activity.moment
                failure = await syncAllPrivateContactRequests(wallet).map { .init(text: $0, isOfRead: true) }
                if failure == nil { activity.endRefusals(of: identity.identityId, readAt: start) }
                if let recipient = resolvedRecipient { activity.noteCheck(of: pair(recipient), readAt: start) }
            }
            reloadRecipientPending()
            // What kept the route from being read is over
            if failure == nil, case .failed = routeState { await loadRoute() }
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
            dpnsLabel: resolvedName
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
        Keyboard.close()
        failure = nil

        let step = FirstRequestStep.after(
            theirRequestWaits: { try hasPendingIncomingRequest(from: recipient) },
            accept: {
                .of(
                    route: routeState.route,
                    repliesPrivately: try walletRepliesPrivately(
                        wallet: requireWallet(), identityId: identity.identityId, to: recipient),
                    sendPrivately: sendPrivately)
            })
        switch step {
        case .askFirst(let accept):
            collision = Collision(recipient: recipient, accept: accept)
            showCollisionAlert = true
        case .send:
            send(to: recipient)
        case .stop(let message):
            failure = .init(text: message, isOfRead: true)
        }
    }

    /// A first request with the label in the form, or a reply.
    private func submission(
        _ kind: ContactRequestActivity.Submission.Kind,
        _ way: ContactRequestActivity.Submission.Way,
        to recipient: Identifier
    ) -> ContactRequestActivity.Submission {
        let name = dashPayKnownContactName(
            alias: nil, profileDisplayName: cachedProfile(recipient)?.displayName, dpnsLabel: resolvedName)
        let label = accountLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        return .init(
            kind: kind, way: way, contactName: name ?? shortIdentityId(recipient),
            accountLabel: kind == .request && !label.isEmpty ? label : nil)
    }

    /// Marks that a send or accept starts; false while another one to them runs.
    private func begin(_ submission: ContactRequestActivity.Submission, to recipient: Identifier) -> Bool {
        guard activity.begin(pair(recipient), .sending(submission)) else { return false }
        isSending = true
        failure = nil
        return true
    }

    private func end(to recipient: Identifier) {
        isSending = false
        activity.end(pair(recipient))
    }

    /// Ends a send or accept that went through. The holds are read once more:
    /// the last read was made while it ran, and its text would show while the
    /// sheet closes.
    private func closeAfterSubmitting() {
        reloadRecipientPending()
        kickDashPaySync(walletManager)
        dismiss()
    }

    /// The same for a sheet that has something to say first, and closes after it.
    private func tellAfterSubmitting(_ notice: ContactRequestClosingNotice) {
        reloadRecipientPending()
        kickDashPaySync(walletManager)
        closingNotice = notice
    }

    /// Whether the wallet may be asked again about the first request, or the
    /// reply, that `recipient` is held for or that may be paid for.
    private func offersRetry(to recipient: Identifier) -> Bool {
        routeState.route == .keyExchange && closingNotice == nil && !isSending
            && offers(to: recipient).retry
    }

    /// The request that `recipient` is held for once more, as it went out and not
    /// as the form or their own request would have it now: the wallet decides
    /// whether anything is sent (`HeldRequestRetryButton`).
    private func retryHeldRequest(to recipient: Identifier) {
        guard offersRetry(to: recipient), let held = activity.heldSubmission(of: pair(recipient)) else { return }
        switch held.kind {
        case .request: send(to: recipient, repeating: held)
        case .reply: acceptIncoming(from: recipient, as: .throughKeyExchange, repeating: held)
        }
    }

    /// A *pending* incoming request = incoming row present with no
    /// outgoing row for the same contact (an established pair has
    /// both, and re-requesting an established contact is pointless
    /// but harmless — no alert for that).
    private func hasPendingIncomingRequest(from recipient: Identifier) throws -> Bool {
        let ownerId = identity.identityId
        let contactId = recipient
        let descriptor = FetchDescriptor<PersistentDashpayContactRequest>(
            predicate: #Predicate {
                $0.ownerIdentityId == ownerId && $0.contactIdentityId == contactId
            }
        )
        let rows = try modelContext.fetch(descriptor)
        return rows.contains { !$0.isOutgoing } && !rows.contains { $0.isOutgoing }
    }

    /// `held` for a contact that is held already: its mark alone would not tell
    /// the user what the wallet answered. `again` for another request of an older
    /// type, the way the notice named with its price.
    private func send(
        to recipient: Identifier, repeating held: ContactRequestActivity.Submission? = nil,
        again: ContactRequestActivity.Submission.Way? = nil
    ) {
        // Fixed at the tap: the form can change while the route is read again.
        let sendPrivately = again.map { $0 == .privately } ?? self.sendPrivately
        let intent: ContactRequestIntent = again == nil ? .first : .again
        let shieldedAddress = self.shieldedAddress
        guard let route = routeState.route else { return }
        let submission = held ?? submission(
            .request, route == .keyExchange || sendPrivately ? .privately : .publicly, to: recipient)
        guard begin(submission, to: recipient) else { return }
        let label = submission.accountLabel
        let username = resolvedName
        Task { @MainActor in
            defer { end(to: recipient) }
            // The route the send takes, once it is one
            var sendingOn: ContactRequestRoute?
            do {
                let wallet = try requireWallet()
                guard try await confirmRoute(route, to: recipient, wallet: wallet) else { return }
                sendingOn = route
                switch route {
                case .classical:
                    // Both older sends sign with the same identity signer.
                    let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
                    let sent: ContactRequestOutcome
                    if sendPrivately {
                        sent = try await walletManager.sendPrivateContactRequest(
                            walletId: wallet.walletId,
                            resolver: MnemonicResolver(),
                            senderIdentityId: identity.identityId,
                            recipientIdentityId: recipient,
                            intent: intent,
                            shieldedAddress: shieldedAddress,
                            accountLabel: label,
                            signer: signer
                        )
                    } else {
                        sent = try await wallet.sendContactRequest(
                            senderIdentityId: identity.identityId,
                            recipientIdentityId: recipient,
                            intent: intent,
                            shieldedAddress: shieldedAddress,
                            accountLabel: label,
                            signer: signer
                        )
                    }
                    if case .alreadySent = sent {
                        onSent(recipient, username)
                        do {
                            let between = try wallet.managedIdentity(identityId: identity.identityId)
                                .privateContact(contactId: recipient)
                            closingNotice = .alreadySent(
                                offeringAgain: submission, isPrivatePair: between != nil,
                                shieldedAddress: shieldedAddress)
                        } catch {
                            // Not known which kind the wallet would take: none is offered
                            closingNotice = .alreadySent
                        }
                        return
                    }
                    if let notice = ContactRequestClosingNotice.sent(
                        submission, without: sent.missingShieldedAddress) {
                        onSent(recipient, username)
                        tellAfterSubmitting(notice)
                        return
                    }
                case .keyExchange:
                    // Adding a contact is a first request: one already sent
                    // is found and not paid for again.
                    let sent = try await walletManager.sendThroughKeyExchange(
                        submission, wallet: wallet, of: pair(recipient))
                    if case .alreadySent = sent {
                        // For the name: a restored wallet knows the request,
                        // not how the contact was found
                        onSent(recipient, username)
                        closingNotice = held.map(ContactRequestClosingNotice.sent) ?? .alreadySent
                        return
                    }
                case .keyExchangeKeysMissing, .classicalKeysMissing:
                    return
                }
                onSent(recipient, username)
                closeAfterSubmitting()
            } catch {
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: sendingOn)
                recipientPending.recordOutcome(outcome, for: recipient)
                closingNotice = .after(outcome, error: error)
                switch outcome {
                case .mayHaveGoneThrough, .paidNotReadBack:
                    // Pending, not failed: the next sync settles it.
                    onSent(recipient, username)
                    kickDashPaySync(walletManager)
                case .publicRequestUnconfirmed:
                    // Nothing was signed: an earlier public request to the
                    // recipient awaits its outcome. The footer shows it being
                    // checked, with the DashPay sync, never a retry.
                    kickDashPaySync(walletManager)
                case .privateRequestPending, .keyExchangePending:
                    // Nothing was sent: the wallet holds the pair. The footer
                    // shows it as pending, with the private sync, until the
                    // per-contact read says it is free.
                    break
                case .privatePaymentsNotRestored:
                    // Nothing was sent: the footer shows the wallet setting up
                    // its private payments until its readiness says restored.
                    break
                case .privateStoreNotRead, .failed:
                    // Send stays on. After a read that did not finish, sending
                    // again continues it.
                    failure = .init(text: outcome.text(for: error), isOfRead: outcome.isFailedRead(error))
                }
                reloadRecipientPending()
                activity.keepRefusal(
                    outcome, error: error, of: pair(recipient), holds: recipientPending, isRetry: held != nil)
                if held != nil, outcome.mark == .failed {
                    failure = .init(text: outcome.text(for: error), isOfRead: outcome.isFailedRead(error))
                }
            }
        }
    }

    /// Collision-alert "Accept" path: resolve the live incoming
    /// `ContactRequest` and accept it — establishing the contact
    /// directly instead of sending a redundant request. `accept` is what
    /// the alert said.
    private func acceptIncoming(
        from recipient: Identifier, as accept: CollisionAccept,
        repeating held: ContactRequestActivity.Submission? = nil
    ) {
        // A private request to this contact may be pending in the wallet.
        let reply = held ?? submission(.reply, accept.way, to: recipient)
        let shieldedAddress = self.shieldedAddress
        guard held != nil || offers(to: recipient).submit, begin(reply, to: recipient) else { return }
        Task { @MainActor in
            defer { end(to: recipient) }
            // The route the accept takes, once it is one
            var acceptingOn: ContactRequestRoute?
            do {
                let wallet = try requireWallet()
                guard try await confirmRoute(accept.route, to: recipient, wallet: wallet) else { return }
                let request: ContactRequest
                switch try requestToAccept(
                    wallet: wallet, identityId: identity.identityId, senderId: recipient) {
                case .waiting(let waiting):
                    request = waiting
                case .answered:
                    activity.settle(pair(recipient))
                    closingNotice = held.map(ContactRequestClosingNotice.sent) ?? .alreadySent
                    return
                case .missing:
                    failure = .init(text: "Their request isn't in local state — pull to refresh and accept it from Requests.")
                    return
                }
                acceptingOn = accept.route
                let missing = try await walletManager.acceptContactRequest(
                    request, as: accept, shieldedAddress: shieldedAddress, wallet: wallet, of: pair(recipient),
                    signer: KeychainSigner(modelContainer: modelContext.container, network: identity.network))
                if let notice = ContactRequestClosingNotice.sent(reply, without: missing) {
                    tellAfterSubmitting(notice)
                } else {
                    closeAfterSubmitting()
                }
            } catch {
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: acceptingOn)
                recipientPending.recordOutcome(outcome, for: recipient)
                closingNotice = .after(outcome, error: error)
                switch outcome {
                case .mayHaveGoneThrough, .paidNotReadBack:
                    kickDashPaySync(walletManager)
                case .publicRequestUnconfirmed:
                    // Nothing was signed: the footer shows the pair being
                    // checked, with the DashPay sync, never a retry.
                    kickDashPaySync(walletManager)
                case .privateRequestPending, .keyExchangePending:
                    // Nothing was sent: the footer offers the private sync.
                    break
                case .privatePaymentsNotRestored:
                    break
                case .privateStoreNotRead, .failed:
                    failure = .init(
                        text: outcome.textOfAccept(for: error, wasCalled: acceptingOn != nil),
                        isOfRead: outcome.isFailedRead(error))
                }
                reloadRecipientPending()
                activity.keepRefusal(
                    outcome, error: error, of: pair(recipient), holds: recipientPending, isRetry: held != nil)
                if held != nil, outcome.mark == .failed {
                    failure = .init(text: outcome.text(for: error), isOfRead: outcome.isFailedRead(error))
                }
            }
        }
    }
}
