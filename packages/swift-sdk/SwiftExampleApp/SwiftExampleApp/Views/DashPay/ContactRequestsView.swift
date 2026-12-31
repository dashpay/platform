import SwiftUI
import SwiftData
import SwiftDashSDK

/// Incoming + outgoing contact requests. Incoming rows
/// carry Accept / Reject with per-row in-flight state; the Outgoing
/// section renders pending sent requests (previously loaded but
/// never shown anywhere in the app).
///
/// Pending vs established, from the `@Query` rows: a pair with both
/// direction rows is established (shown in ContactsView); a single
/// incoming row is a pending incoming request; a single outgoing row
/// is a pending sent request.
struct ContactRequestsView: View {
    let identity: PersistentIdentity

    /// Optimistic overlay for *send* — owned by the tab root so
    /// AddContactView can insert into it; pruned here when the
    /// `@Query` reflects the new outgoing row or a sync completes.
    @Binding var optimisticSentIds: Set<Data>

    @EnvironmentObject var walletManager: PlatformWalletManager
    /// Observed for its bind: binding the shielded account restores the
    /// wallet's private payments, so the readiness is read again then.
    @EnvironmentObject var shieldedService: ShieldedService
    /// Read for why the shielded store could not be opened, which keeps the
    /// wallet's private payments waiting.
    @EnvironmentObject var walletManagerStore: WalletManagerStore
    @EnvironmentObject var contactMeta: DashPayContactMetaStore
    @Environment(\.modelContext) private var modelContext

    @Query private var requestRows: [PersistentDashpayContactRequest]

    /// Contact ids with an Ignore in flight. The row's buttons are replaced by
    /// a `ProgressView` meanwhile, as during an accept (`activity`).
    @State private var ignoringIds: Set<Data> = []

    /// What an Ignore that failed left to say on its row.
    @State private var ignoreErrors: [Data: String] = [:]

    /// The contacts whose reply is to give them no shielded address.
    @State private var noShieldedAddressIds: Set<Data> = []

    /// Optimistic overlay for accept/reject: ids whose incoming
    /// row should stop rendering before the persister catches up.
    /// Pruned in `onChange(of: requestRows)` once the query reflects
    /// the change; fallback-cleared after the next completed sync
    /// pass so a lost callback can't hide a row forever.
    @State private var removedOverlayIds: Set<Data> = []

    /// The accepts running now, what the last ones left to say, and whom to ask
    /// about. Not state of this view: one can take a minute, goes on when the
    /// screen is left, and the screen may be back before it ends.
    @ObservedObject private var activity = ContactRequestActivity.shared

    /// Whether this screen is in view, and so can ask.
    @State private var isShown = false

    /// Contact ids whose pair the wallet holds for a private request, as a
    /// send decides it, or for a public request awaiting its outcome
    /// (`contactRequestHolds`): the row stays pending or "being checked",
    /// without its buttons, until the wallet's read says the pair is free.
    /// Read from the wallet on appear, after an accept and after each sync
    /// pass, so leaving and reopening the screen keeps it. A failed read
    /// keeps the last snapshot and leaves every row without its buttons until
    /// a read succeeds.
    @State private var walletPending = PrivateRepliesPendingSnapshot()

    /// Why the shielded store could not be opened, as last read with the
    /// pending state; nil when it is open.
    @State private var shieldedStoreFailure: String?

    /// The automatic refreshes made since the wallet's private payments were
    /// last read restored (`PrivatePaymentsRecovery.recheckDelay`).
    @State private var readinessRechecks = 0

    @ObservedObject private var reads = ContactRequestReads.shared

    /// Which of the senders sent theirs from a code this identity showed.
    @StateObject private var fromCode = RequestsFromCode()

    init(identity: PersistentIdentity, optimisticSentIds: Binding<Set<Data>>) {
        self.identity = identity
        _optimisticSentIds = optimisticSentIds
        _requestRows = Query(
            filter: PersistentDashpayContactRequest.predicate(
                ownerIdentityId: identity.identityId
            )
        )
    }

    // MARK: - Derived rows

    private var rowsByContact: [Data: [PersistentDashpayContactRequest]] {
        Dictionary(grouping: requestRows, by: \.contactIdentityId)
    }

    /// Equatable change signal for the `@Query` rows — `@Model`
    /// classes aren't `Equatable`, so `onChange` watches this
    /// `(contact, direction)` set instead. Overlay pruning only
    /// cares about rows appearing/disappearing, which this captures.
    private var rowSignature: Set<String> {
        Set(requestRows.map {
            $0.contactIdentityId.toHexString() + ($0.isOutgoing ? ":o" : ":i")
        })
    }

    /// Incoming-only pairs, minus the optimistic-removal overlay. Those that came
    /// from the identity's code first.
    private var incomingPending: [PersistentDashpayContactRequest] {
        // An accept that ended while this screen was left hid no row here
        let accepted = activity.successes(of: identity.identityId, at: .requests)
        let incoming = rowsByContact.compactMap { contactId, rows -> PersistentDashpayContactRequest? in
            guard !removedOverlayIds.contains(contactId), accepted[contactId] == nil,
                  !rows.contains(where: { $0.isOutgoing }),
                  let incoming = rows.first(where: { !$0.isOutgoing }) else {
                return nil
            }
            return incoming
        }
        return incomingRequestsInOrder(incoming, fromCode: fromCode.senders)
    }

    /// Outgoing-only pairs.
    private var outgoingPending: [PersistentDashpayContactRequest] {
        rowsByContact.compactMap { _, rows -> PersistentDashpayContactRequest? in
            guard !rows.contains(where: { !$0.isOutgoing }),
                  let outgoing = rows.first(where: { $0.isOutgoing }) else {
                return nil
            }
            return outgoing
        }
        .sorted { $0.createdAtMillis > $1.createdAtMillis }
    }

    /// Sent requests still riding the optimistic overlay (broadcast
    /// done, persister row not landed yet).
    private var optimisticOutgoing: [Data] {
        optimisticSentIds
            .filter { rowsByContact[$0] == nil }
            .sorted { $0.toHexString() < $1.toHexString() }
    }

    var body: some View {
        let isEmpty = incomingPending.isEmpty && outgoingPending.isEmpty && optimisticOutgoing.isEmpty
        let readState = reads.state(of: identity.persistentModelID)
        // One list whatever it holds, so that the refresh control stays while
        // the refresh fills it
        List {
            ContactRequestReadSection(state: readState, isListEmpty: isEmpty) {
                Task { await refresh() }
            }
            acceptedSection
            if isEmpty {
                if readState == .complete {
                    DashPayListEmptyRow(
                        icon: "tray",
                        title: "No pending requests",
                        message: "Incoming contact requests and your pending sent requests show up here."
                    )
                }
            } else {
                if !incomingPending.isEmpty {
                    Section {
                        ForEach(incomingPending, id: \.contactIdentityId) { row in
                            IncomingRequestRow(
                                displayName: displayName(for: row.contactIdentityId),
                                // Privacy: do NOT load a pending (unsolicited) sender's
                                // avatar — it's a sender-chosen URL, and an AsyncImage GET
                                // before the user accepts would leak the recipient's IP /
                                // online status to the sender. Show initials until the
                                // contact is accepted (established rows load it normally).
                                avatarUrl: nil,
                                createdAtMillis: row.createdAtMillis,
                                isFromCode: fromCode.senders.contains(row.contactIdentityId),
                                state: state(of: row.contactIdentityId),
                                noShieldedAddress: noShieldedAddress(for: row.contactIdentityId),
                                onRetryHeld: { retryHeldRequest(contactId: row.contactIdentityId) },
                                onAccept: { accept(contactId: row.contactIdentityId) },
                                onIgnore: { ignore(contactId: row.contactIdentityId) }
                            )
                        }
                    } header: {
                        Text("Incoming (\(incomingPending.count))")
                    }
                }

                if !outgoingPending.isEmpty || !optimisticOutgoing.isEmpty {
                    Section {
                        ForEach(outgoingPending, id: \.contactIdentityId) { row in
                            OutgoingRequestRow(
                                displayName: displayName(for: row.contactIdentityId),
                                avatarUrl: cachedProfile(row.contactIdentityId)?.avatarUrl,
                                createdAtMillis: row.createdAtMillis
                            )
                        }
                        // Synthetic rows for just-broadcast sends
                        // the persister hasn't projected yet.
                        ForEach(optimisticOutgoing, id: \.self) { contactId in
                            OutgoingRequestRow(
                                displayName: displayName(for: contactId),
                                avatarUrl: cachedProfile(contactId)?.avatarUrl,
                                createdAtMillis: nil
                            )
                        }
                    } header: {
                        Text("Outgoing (\(outgoingPending.count + optimisticOutgoing.count))")
                    }
                }
            }
        }
        .listStyle(.insetGrouped)
        .accessibilityIdentifier("dashpay.requests.list")
        .refreshable { await refresh() }
        .alert(
            "Accept privately?",
            isPresented: Binding(
                get: { questionToAsk != nil },
                set: { if !$0 { activity.endQuestion() } }
            ),
            presenting: questionToAsk
        ) { question in
            Button("Accept") { accept(contactId: question.pair.contactId, agreedTo: question.accept) }
                .accessibilityIdentifier("dashpay.request.keyExchange.accept")
            Button("Cancel", role: .cancel) {}
                .accessibilityIdentifier("dashpay.request.keyExchange.cancel")
        } message: { question in
            Text("You answer \(nameInText(question.pair.contactId)) with a private request. "
                + "It is paid from this wallet's shielded balance.")
        }
        .task { reloadPendingReplies() }
        // An accept started before this screen was left ends here
        .onChange(of: activity.running) { _, _ in reloadPendingReplies() }
        .task(id: acceptedTexts) {
            guard !acceptedTexts.isEmpty else { return }
            try? await Task.sleep(for: .seconds(60))
            guard !Task.isCancelled else { return }
            activity.forgetSuccesses(of: identity.identityId, at: .requests)
        }
        .onAppear { isShown = true }
        .onDisappear {
            isShown = false
            activity.forgetEndings(of: identity.identityId, at: .requests)
        }
        // While the wallet's private payments stay unrestored, refresh again
        // after a pause: a restoration the wallet deferred behind a busy
        // store completes later and changes nothing this view observes.
        .task(id: readinessRechecks) {
            guard readinessRechecks > 0 else { return }
            let due = await PrivatePaymentsRecovery.waitForRecheck(
                after: walletPending.readiness, attempt: readinessRechecks - 1,
                sleep: { try await Task.sleep(for: $0) })
            if due { reloadPendingReplies() }
        }
        // A deferred restoration runs once the shielded scan holding the store
        // ends: refresh then too, ahead of the timer.
        .onChange(of: shieldedService.isSyncing) { _, syncing in
            if !syncing { reloadPendingReplies() }
        }
        .onChange(of: shieldedService.isBound) { _, _ in reloadPendingReplies() }
        .onChange(of: rowSignature) { _, _ in
            pruneOverlays()
            reloadPendingReplies()
        }
        .onChange(of: walletManager.dashPaySyncIsSyncing) { _, syncing in
            // Fallback clearing rule: after the next completed
            // sync pass, expire whatever the query still doesn't
            // reflect — rows must not stay hidden (or synthetically
            // shown) forever on a missed callback.
            if !syncing {
                removedOverlayIds.removeAll()
                optimisticSentIds.removeAll()
                reloadPendingReplies()
            }
        }
    }

    /// Reads the requests, then what they changed for the holds shown here.
    private func refresh() async {
        await refreshContactRequests(of: identity, walletManager: walletManager)
        reloadPendingReplies()
    }

    private var acceptedTexts: [String] {
        activity.successes(of: identity.identityId, at: .requests).values.sorted()
    }

    /// The replies that were sent, for a minute or until this screen is left:
    /// their rows are gone, also when they ended while it was not in view.
    @ViewBuilder
    private var acceptedSection: some View {
        if !acceptedTexts.isEmpty {
            Section {
                ForEach(acceptedTexts, id: \.self) { text in
                    Text(text)
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .accessibilityIdentifier("dashpay.privateRequest.notice")
                }
            }
        }
    }

    /// Re-read from the wallet its readiness (`PrivatePaymentsRecovery.refresh`:
    /// the wallet is asked to retry a restoration first when its payments are
    /// not restored, and the readiness shown is read after that), then which
    /// incoming rows' pairs it holds for a private request or for a public
    /// request awaiting its outcome, and keep refreshing on a timer while the
    /// payments stay unrestored. Which requests came from a code is asked again too:
    /// it runs when the list is shown, when its rows change and after every sync.
    private func reloadPendingReplies() {
        reloadRequestsFromCode()
        let contactIds = incomingPending.map(\.contactIdentityId)
        let wallet = try? requireWallet()
        let identityId = identity.identityId
        let refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness: walletPending.readiness,
            storeFailure: walletManagerStore.shieldedStoreFailure(of: walletManager),
            readReadiness: { privateContactReadiness(wallet: wallet, identityId: identityId) },
            configureAgain: { walletManagerStore.configureShieldedAgain(walletManager) }
        )
        walletPending.recordReadiness(refreshed.readiness, restoreFailure: refreshed.restoreFailure)
        shieldedStoreFailure = refreshed.storeFailure
        walletPending.record(
            contactRequestHolds(wallet: wallet, identityId: identityId, contactIds: contactIds),
            for: contactIds
        )
        if PrivatePaymentsRecovery.recheckDelay(after: walletPending.readiness, attempt: readinessRechecks) != nil {
            readinessRechecks += 1
        } else if walletPending.readiness?.privatePaymentsRestored == true {
            readinessRechecks = 0
        }
    }

    private func reloadRequestsFromCode() {
        Task {
            await fromCode.ask {
                try await requireWallet().contactRequestsFromCode(identityId: identity.identityId)
            }
        }
    }

    // MARK: - Overlay maintenance

    /// Drop overlay entries the `@Query` already reflects:
    /// - removal overlay: the incoming-only pair is gone (row
    ///   deleted on reject, or promoted to established on accept);
    /// - send overlay: the outgoing row landed.
    private func pruneOverlays() {
        let byContact = rowsByContact
        removedOverlayIds = removedOverlayIds.filter { contactId in
            guard let rows = byContact[contactId] else { return false }
            // Still an incoming-only pair → keep hiding it.
            return rows.contains { !$0.isOutgoing }
                && !rows.contains { $0.isOutgoing }
        }
        optimisticSentIds = optimisticSentIds.filter { byContact[$0] == nil }
    }

    // MARK: - Actions

    private func requireWallet() throws -> ManagedPlatformWallet {
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            throw PlatformWalletError.walletOperation(
                "No loaded wallet for identity \(identity.identityIdBase58)"
            )
        }
        return wallet
    }

    private func pair(_ contactId: Data) -> ContactRequestPair {
        ContactRequestPair(identityId: identity.identityId, contactId: contactId)
    }

    private func noShieldedAddress(for contactId: Data) -> Binding<Bool> {
        Binding(
            get: { noShieldedAddressIds.contains(contactId) },
            set: { isOn in
                if isOn {
                    noShieldedAddressIds.insert(contactId)
                } else {
                    noShieldedAddressIds.remove(contactId)
                }
            })
    }

    /// What the user is to be asked, while this screen can ask.
    private var questionToAsk: ContactRequestActivity.Question? {
        guard isShown, let question = activity.question,
              question.pair.identityId == identity.identityId else { return nil }
        return question
    }

    private func state(of contactId: Data) -> IncomingRequestState {
        IncomingRequestState(
            of: pair(contactId), activity: activity, holds: walletPending,
            shieldedStoreFailure: shieldedStoreFailure,
            isIgnoring: ignoringIds.contains(contactId), ignoreError: ignoreErrors[contactId])
    }

    /// The request that `contactId` is held for once more, as it went out: the
    /// wallet decides whether anything is sent, as the user was told
    /// (`HeldRequestRetryButton`). It need not be an accept: theirs can have come
    /// after ours was sent.
    private func retryHeldRequest(contactId: Data) {
        guard state(of: contactId).offersRetry, let held = activity.heldSubmission(of: pair(contactId)) else { return }
        switch held.kind {
        case .request: sendAgain(held, to: contactId)
        case .reply: accept(contactId: contactId, agreedTo: .throughKeyExchange, isRetry: true)
        }
    }

    /// The first request `held` once more.
    private func sendAgain(_ held: ContactRequestActivity.Submission, to contactId: Data) {
        let pair = pair(contactId)
        guard activity.begin(pair, .sending(held)) else { return }
        ignoreErrors[contactId] = nil
        activity.keep(nil, of: pair, at: .requests)
        Task { @MainActor in
            defer { activity.end(pair) }
            // The route the send takes, once it is one
            var sendingOn: ContactRequestRoute?
            do {
                let wallet = try requireWallet()
                let route = try await contactRequestRoute(
                    wallet: wallet, identityId: identity.identityId, contactId: contactId)
                guard route == .keyExchange else {
                    let text = ContactRequestSubmissionOutcome.sayingNothingNewSent(
                        route.note ?? ContactRequestRoute.changedMessage)
                    activity.keep(.init(text: text, isAnswer: true), of: pair, at: .requests)
                    return
                }
                sendingOn = route
                // Sent now, or found: this app may have paid for it before
                _ = try await walletManager.sendThroughKeyExchange(held, wallet: wallet, of: pair)
                activity.keep(.init(text: held.sentText, isSuccess: true), of: pair, at: .requests)
            } catch {
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: sendingOn)
                walletPending.recordOutcome(outcome, for: contactId)
                activity.keepRefusal(
                    outcome, error: error, of: pair,
                    holds: contactHoldsNow(
                        wallet: try? requireWallet(), identityId: identity.identityId, contactId: contactId),
                    isRetry: true)
                activity.keep(
                    .ofAccept(outcome: outcome, error: error, wasCalled: sendingOn != nil, isRetry: true),
                    of: pair, at: .requests)
            }
            kickDashPaySync(walletManager)
            reloadPendingReplies()
        }
    }

    /// Accepts the way the wallet says. Where the reply is paid from the shielded
    /// balance the user is asked first, and this runs again once they agreed
    /// (`agreedTo`), with the route read again.
    private func accept(contactId: Data, agreedTo: CollisionAccept? = nil, isRetry: Bool = false) {
        let pair = pair(contactId)
        // Without a question only a public reply goes out
        let reply = ContactRequestActivity.Submission(
            kind: .reply, way: (agreedTo ?? .publicReply).way, contactName: nameInText(contactId))
        let leavesAddressOut = noShieldedAddressIds.contains(contactId)
        guard activity.begin(pair, agreedTo == nil ? .preparing : .sending(reply)) else { return }
        ignoreErrors[contactId] = nil
        activity.keep(nil, of: pair, at: .requests)
        func say(_ text: String, isSuccess: Bool = false) {
            activity.keep(
                .init(text: text, isSuccess: isSuccess, isAnswer: isRetry), of: pair, at: .requests)
        }
        Task { @MainActor in
            defer { activity.end(pair) }
            // The route the accept takes, once it is one
            var acceptingOn: ContactRequestRoute?
            do {
                let wallet = try requireWallet()
                let route = try await contactRequestRoute(
                    wallet: wallet, identityId: identity.identityId, contactId: contactId)
                // Before the question: one that is answered already is not paid
                // for
                let request: ContactRequest
                switch try requestToAccept(
                    wallet: wallet, identityId: identity.identityId, senderId: contactId) {
                case .waiting(let waiting):
                    request = waiting
                case .answered:
                    activity.settle(pair)
                    if agreedTo != nil || route == .classical {
                        say(isRetry ? reply.sentText : reply.arrivedBeforeText, isSuccess: true)
                    }
                    removedOverlayIds.insert(contactId)
                    kickDashPaySync(walletManager)
                    return
                case .missing:
                    say("Request not in local state — pull to refresh")
                    return
                }
                let step = try AcceptStep.next(on: route, agreedTo: agreedTo) {
                    try walletRepliesPrivately(wallet: wallet, identityId: identity.identityId, to: contactId)
                }
                switch step {
                case .stop(let message):
                    say(message)
                    return
                case .ask(.throughKeyExchange) where leavesAddressOut:
                    say(ContactRequestRoute.alwaysGivesShieldedAddressMessage)
                    return
                case .ask(let accept):
                    activity.ask(about: pair, accept)
                    return
                case .send(let accept):
                    acceptingOn = route
                    activity.send(reply, to: pair)
                    let missing = try await walletManager.acceptContactRequest(
                        request, as: accept, shieldedAddress: leavesAddressOut ? .leaveOut : .give,
                        wallet: wallet, of: pair,
                        signer: KeychainSigner(modelContainer: modelContext.container, network: identity.network))
                    let notice = ContactRequestClosingNotice.sent(reply, without: missing)
                    say(notice?.message ?? reply.sentText, isSuccess: true)
                }
                // Optimistic removal — the persister will promote the
                // pair to established shortly.
                removedOverlayIds.insert(contactId)
                kickDashPaySync(walletManager)
            } catch {
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: acceptingOn)
                walletPending.recordOutcome(outcome, for: contactId)
                switch outcome {
                case .mayHaveGoneThrough, .paidNotReadBack, .publicRequestUnconfirmed,
                     .privateRequestPending, .keyExchangePending:
                    // As `SendViewModel` treats an unconfirmed spend: not a
                    // failure to retry. The wallet holds the pair, for this
                    // reply or for an earlier request that kept it from being
                    // sent, and the row reads that; the sync settles it.
                    kickDashPaySync(walletManager)
                case .privatePaymentsNotRestored, .privateStoreNotRead, .failed:
                    // Nothing was sent. While the private payments are being
                    // restored every row waits for the readiness.
                    break
                }
                reloadPendingReplies()
                activity.keepRefusal(
                    outcome, error: error, of: pair,
                    holds: contactHoldsNow(
                        wallet: try? requireWallet(), identityId: identity.identityId, contactId: contactId),
                    isRetry: isRetry)
                activity.keep(
                    .ofAccept(outcome: outcome, error: error, wasCalled: acceptingOn != nil, isRetry: isRetry),
                    of: pair, at: .requests)
                return
            }
            reloadPendingReplies()
        }
    }

    private func ignore(contactId: Data) {
        ignoreErrors[contactId] = nil
        activity.keep(nil, of: pair(contactId), at: .requests)
        ignoringIds.insert(contactId)
        Task { @MainActor in
            defer { ignoringIds.remove(contactId) }
            do {
                let wallet = try requireWallet()
                try await wallet.ignoreContactSender(
                    ourIdentityId: identity.identityId,
                    contactIdentityId: contactId
                )
                removedOverlayIds.insert(contactId)
            } catch {
                ignoreErrors[contactId] = "Ignore failed: \(error.localizedDescription)"
            }
        }
    }

    // MARK: - Display helpers

    private func displayName(for contactId: Data) -> String {
        dashPayContactDisplayName(contactId: contactId, knownName: knownName(for: contactId))
    }

    /// What a sentence calls the contact.
    private func nameInText(_ contactId: Data) -> String {
        knownName(for: contactId) ?? shortIdentityId(contactId)
    }

    private func knownName(for contactId: Data) -> String? {
        _ = contactMeta.version
        return dashPayKnownContactName(
            alias: contactMeta.alias(
                network: identity.network,
                owner: identity.identityId,
                contact: contactId
            ),
            profileDisplayName: cachedProfile(contactId)?.displayName,
            dpnsLabel: contactMeta.dpnsHint(
                network: identity.network,
                owner: identity.identityId,
                contact: contactId
            )
        )
    }

    private func cachedProfile(_ contactId: Data) -> DashPayProfile? {
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            return nil
        }
        return dashPayCachedProfile(
            wallet: wallet,
            ownerIdentityId: identity.identityId,
            contactId: contactId
        )
    }
}

// MARK: - Incoming row

struct IncomingRequestRow: View {
    let displayName: String
    let avatarUrl: String?
    let createdAtMillis: UInt64
    /// Whether it came from a contact code this identity showed.
    var isFromCode = false
    let state: IncomingRequestState
    /// The reply is to give them no shielded address.
    @Binding var noShieldedAddress: Bool
    /// Asks the wallet again about a held reply.
    let onRetryHeld: () -> Void
    let onAccept: () -> Void
    let onIgnore: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                DashPayAvatarView(avatarUrl: avatarUrl, displayName: displayName)
                VStack(alignment: .leading, spacing: 2) {
                    Text(displayName)
                        .font(.headline)
                    RelativeTimestampText(millis: createdAtMillis)
                        .font(.caption2)
                        .foregroundColor(.secondary)
                    if isFromCode {
                        Label(ContactCodeTexts.requestMark, systemImage: "qrcode")
                            .font(.caption)
                            .foregroundColor(.blue)
                            .accessibilityIdentifier("dashpay.request.fromCode")
                    }
                }
                Spacer()
            }

            // The texts above the buttons: a row at the lower edge of the screen
            // would hide what came of a tap under them.
            if let running = state.running {
                Text(running)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("dashpay.request.running")
            }

            if let message = state.message {
                Text(message)
                    .font(.caption)
                    .foregroundColor(state.mark.tint)
                    .accessibilityIdentifier("dashpay.request.message")
            }

            if state.isBusy {
                // Both buttons replaced by a spinner while the
                // accept/ignore round-trips.
                HStack {
                    Spacer()
                    ProgressView()
                        .accessibilityIdentifier("dashpay.request.busy")
                    Spacer()
                }
            } else {
                Toggle("Don't allow shielded payments", isOn: $noShieldedAddress)
                    .font(.caption)
                    .controlSize(.small)
                    .accessibilityIdentifier("dashpay.request.noShieldedAddress")
                HStack(spacing: 12) {
                    Button("Accept", action: onAccept)
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)
                        .accessibilityIdentifier("dashpay.request.accept")
                    Button("Ignore", action: onIgnore)
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .tint(.red)
                        .accessibilityIdentifier("dashpay.request.ignore")
                }
            }

            if state.offersRetry {
                if let retryAnswer = state.retryAnswer {
                    Text(retryAnswer)
                        .font(.caption)
                        .foregroundColor(state.retryMark.tint)
                        .accessibilityIdentifier("dashpay.request.retryAnswer")
                }
                HeldRequestRetryButton(identifier: "dashpay.request.retryHeld", onConfirm: onRetryHeld)
                    .buttonStyle(.bordered)
                    .controlSize(.small)
            }
        }
        .padding(.vertical, 4)
    }
}

// MARK: - Outgoing row

struct OutgoingRequestRow: View {
    let displayName: String
    let avatarUrl: String?
    /// `nil` for synthetic optimistic rows (no persisted timestamp yet).
    let createdAtMillis: UInt64?

    var body: some View {
        HStack(spacing: 10) {
            DashPayAvatarView(avatarUrl: avatarUrl, displayName: displayName)
            VStack(alignment: .leading, spacing: 2) {
                Text(displayName)
                    .font(.headline)
                if let millis = createdAtMillis {
                    RelativeTimestampText(millis: millis)
                        .font(.caption2)
                        .foregroundColor(.secondary)
                } else {
                    Text("Just now")
                        .font(.caption2)
                        .foregroundColor(.secondary)
                }
            }
            Spacer()
            Text("Pending")
                .font(.caption)
                .fontWeight(.medium)
                .foregroundColor(.orange)
                .padding(.horizontal, 8)
                .padding(.vertical, 2)
                .background(Color.orange.opacity(0.15))
                .cornerRadius(4)
                .accessibilityIdentifier("dashpay.request.outgoingPending")
        }
        .padding(.vertical, 4)
    }
}

/// "3 min. ago"-style relative timestamp from a Unix-millis value;
/// falls back to "—" for the zero sentinel. Re-renders every 30 seconds so
/// a row left on screen does not keep the age it had when first drawn.
struct RelativeTimestampText: View {
    let millis: UInt64

    var body: some View {
        if millis > 0 {
            let date = Date(timeIntervalSince1970: TimeInterval(millis) / 1000)
            // The formatter measures against the current time each time the
            // closure runs, which the timeline does on every tick.
            TimelineView(.periodic(from: .now, by: 30)) { _ in
                Text(date.formatted(.relative(presentation: .named)))
            }
        } else {
            Text("—")
        }
    }
}
