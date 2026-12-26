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

    /// Contact ids with an Ignore or an older accept in flight. The row's
    /// buttons are replaced by a `ProgressView` meanwhile, as during an accept
    /// through a key exchange (`activity`).
    @State private var inFlightIds: Set<Data> = []

    /// What an Ignore or an older accept that failed left to say on its row.
    @State private var rowErrors: [Data: String] = [:]

    /// Optimistic overlay for accept/reject: ids whose incoming
    /// row should stop rendering before the persister catches up.
    /// Pruned in `onChange(of: requestRows)` once the query reflects
    /// the change; fallback-cleared after the next completed sync
    /// pass so a lost callback can't hide a row forever.
    @State private var removedOverlayIds: Set<Data> = []

    /// The accepts through a key exchange running now, what the last ones left
    /// to say, and whom to ask about. Not state of this view: one takes a
    /// minute, goes on when the screen is left, and the screen may be back
    /// before it ends.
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

    /// Incoming-only pairs, minus the optimistic-removal overlay.
    private var incomingPending: [PersistentDashpayContactRequest] {
        // An accept that ended while this screen was left hid no row here
        let accepted = activity.successes(of: identity.identityId, at: .requests)
        return rowsByContact.compactMap { contactId, rows -> PersistentDashpayContactRequest? in
            guard !removedOverlayIds.contains(contactId), accepted[contactId] == nil,
                  !rows.contains(where: { $0.isOutgoing }),
                  let incoming = rows.first(where: { !$0.isOutgoing }) else {
                return nil
            }
            return incoming
        }
        .sorted { $0.createdAtMillis > $1.createdAtMillis }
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
                                isInFlight: isInFlight(row.contactIdentityId)
                                    || !offers(to: row.contactIdentityId).submit,
                                errorMessage: ContactRequestSubmissionOutcome.rowMessage(
                                    isSubmitting: activity.isRunning(pair(row.contactIdentityId)),
                                    pending: walletPending.isPending(row.contactIdentityId),
                                    keyExchangePending: walletPending.isKeyExchangePending(row.contactIdentityId),
                                    awaitingOutcome: walletPending.isAwaitingOutcome(row.contactIdentityId),
                                    restoring: walletPending.isRestoringPrivatePayments,
                                    restoreFailure: walletPending.restoreFailure,
                                    shieldedStoreFailure: shieldedStoreFailure,
                                    unavailable: walletPending.isUnavailable,
                                    error: inFlightText(of: row.contactIdentityId)
                                        ?? rowErrors[row.contactIdentityId]
                                        ?? ending(of: row.contactIdentityId)
                                ),
                                errorMark: errorMark(of: row.contactIdentityId),
                                runningMessage: activity.runningNote(of: pair(row.contactIdentityId)),
                                retryAnswer: retryAnswer(of: row.contactIdentityId).text,
                                retryMark: retryAnswer(of: row.contactIdentityId).mark,
                                onRetryHeld: offersRetry(to: row.contactIdentityId)
                                    ? { retryHeldRequest(contactId: row.contactIdentityId) }
                                    : nil,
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
                get: { contactToAskAbout != nil },
                set: { if !$0 { activity.endQuestion() } }
            ),
            presenting: contactToAskAbout
        ) { contactId in
            Button("Accept") { accept(contactId: contactId, confirmedKeyExchange: true) }
                .accessibilityIdentifier("dashpay.request.keyExchange.accept")
            Button("Cancel", role: .cancel) {}
                .accessibilityIdentifier("dashpay.request.keyExchange.cancel")
        } message: { contactId in
            Text("You answer \(nameInText(contactId)) with a private request. "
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
    /// payments stay unrestored.
    private func reloadPendingReplies() {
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

    /// The sender the user is to be asked about, while this screen can ask.
    private var contactToAskAbout: Data? {
        guard isShown, let question = activity.question,
              question.identityId == identity.identityId else { return nil }
        return question.contactId
    }

    /// Whether the request of `contactId` is being accepted or ignored. One
    /// through a key exchange also when another screen, or this one before it
    /// was left, started it.
    private func isInFlight(_ contactId: Data) -> Bool {
        inFlightIds.contains(contactId) || activity.isRunning(pair(contactId))
    }

    /// What the last accept through a key exchange left to say on its row. Of
    /// one that asked the wallet again it stands beside the pending text, which
    /// alone would not say that it was asked.
    private func ending(of contactId: Data) -> String? {
        activity.ending(of: pair(contactId), at: .requests)?.text
    }

    /// Keeps how an accept ended. `route` is the one it was called on: of an
    /// older one only this view knows (https://github.com/dashpay/platform/issues/7834).
    private func say(
        _ text: String, about contactId: Data, on route: ContactRequestRoute? = nil,
        isSuccess: Bool = false
    ) {
        if route == .classical {
            rowErrors[contactId] = text
        } else {
            activity.keep(
                .init(text: text, isSuccess: isSuccess), of: pair(contactId), at: .requests)
        }
    }

    private func forgetAttempts(on contactId: Data) {
        rowErrors[contactId] = nil
        activity.keep(nil, of: pair(contactId), at: .requests)
    }

    /// What to offer for `contactId`, an incoming row and so with no request of
    /// ours read yet.
    private func offers(to contactId: Data) -> ContactRequestOffers {
        activity.offers(pair(contactId), holds: walletPending, sentThroughKeyExchange: false)
    }

    private func notice(of contactId: Data) -> EarlierRequestNotice? {
        activity.notice(of: pair(contactId), holds: walletPending, sentThroughKeyExchange: false)
    }

    private func inFlightText(of contactId: Data) -> String? {
        guard case .inFlight(let text)? = notice(of: contactId) else { return nil }
        return text
    }

    /// What the wallet answered when it was last asked again, else why it was not
    /// asked.
    private func retryAnswer(of contactId: Data) -> (text: String?, mark: FailureMark) {
        if case .answer(let text)? = notice(of: contactId) { return (text, .unsettled) }
        return (ending(of: contactId), .failed)
    }

    /// How the row's text is marked: what the contact waits for may be paid for.
    /// Else it is how the last accept, or Ignore, ended.
    private func errorMark(of contactId: Data) -> FailureMark {
        if walletPending.wait(of: contactId, isSubmitting: false) != nil { return .unsettled }
        return inFlightText(of: contactId) == nil ? .failed : .unsettled
    }

    /// Whether the wallet may be asked again about the request `contactId` is held
    /// for, or that may be paid for.
    private func offersRetry(to contactId: Data) -> Bool {
        !isInFlight(contactId) && offers(to: contactId).retry
    }

    /// The request that `contactId` is held for once more, as it went out: the
    /// wallet decides whether anything is sent, as the user was told
    /// (`HeldRequestRetryButton`). It need not be an accept: theirs can have come
    /// after ours was sent.
    private func retryHeldRequest(contactId: Data) {
        guard offersRetry(to: contactId), let held = activity.heldSubmission(of: pair(contactId)) else { return }
        switch held.kind {
        case .request: sendAgain(held, to: contactId)
        case .reply: accept(contactId: contactId, confirmedKeyExchange: true, isRetry: true)
        }
    }

    /// The first request `held` once more.
    private func sendAgain(_ held: ContactRequestActivity.Submission, to contactId: Data) {
        guard activity.begin(pair(contactId), .sending(held)) else { return }
        forgetAttempts(on: contactId)
        Task { @MainActor in
            defer { activity.end(pair(contactId)) }
            // The route the send takes, once it is one
            var sendingOn: ContactRequestRoute?
            do {
                let wallet = try requireWallet()
                let route = try await contactRequestRoute(
                    wallet: wallet, identityId: identity.identityId, contactId: contactId)
                guard route == .keyExchange else {
                    say(route.note ?? ContactRequestRoute.changedMessage, about: contactId)
                    return
                }
                sendingOn = route
                // Sent now, or found: this app may have paid for it before
                _ = try await walletManager.sendContactRequestThroughKeyExchange(
                    wallet: wallet, from: identity.identityId, to: contactId, intent: .first,
                    accountLabel: held.accountLabel)
                say(held.sentText, about: contactId, isSuccess: true)
            } catch {
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: sendingOn)
                walletPending.recordOutcome(outcome, for: contactId)
                let now = contactHoldsNow(
                    wallet: try? requireWallet(), identityId: identity.identityId, contactId: contactId)
                activity.keepRefusal(outcome, error: error, of: pair(contactId), holds: now, isRetry: true)
                if outcome.mark == .failed { say(outcome.text(for: error), about: contactId) }
            }
            kickDashPaySync(walletManager)
            reloadPendingReplies()
        }
    }

    /// Accepts the way Rust says. A reply through a key exchange is paid for,
    /// so the user is asked first, and this runs again once they agreed
    /// (`confirmedKeyExchange`), with the route read again.
    private func accept(contactId: Data, confirmedKeyExchange: Bool = false, isRetry: Bool = false) {
        let reply = ContactRequestActivity.Submission(kind: .reply, contactName: nameInText(contactId))
        guard activity.begin(pair(contactId), confirmedKeyExchange ? .sending(reply) : .preparing) else { return }
        forgetAttempts(on: contactId)
        Task { @MainActor in
            // The route the accept takes, once it is one
            var acceptingOn: ContactRequestRoute?
            defer {
                if acceptingOn == .classical {
                    inFlightIds.remove(contactId)
                } else {
                    activity.end(pair(contactId))
                }
            }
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
                    activity.settle(pair(contactId))
                    if confirmedKeyExchange {
                        say(isRetry ? reply.sentText : reply.arrivedBeforeText, about: contactId, isSuccess: true)
                    }
                    removedOverlayIds.insert(contactId)
                    kickDashPaySync(walletManager)
                    return
                case .missing:
                    say("Request not in local state — pull to refresh", about: contactId)
                    return
                }
                switch route {
                case .keyExchangeKeysMissing, .classicalKeysMissing:
                    if let note = route.note { say(note, about: contactId) }
                    return
                case .keyExchange where !confirmedKeyExchange:
                    activity.ask(about: pair(contactId))
                    return
                case .classical where confirmedKeyExchange:
                    say(ContactRequestRoute.changedMessage, about: contactId)
                    return
                case .keyExchange:
                    acceptingOn = route
                case .classical:
                    acceptingOn = route
                    inFlightIds.insert(contactId)
                    activity.end(pair(contactId))
                }
                if route == .keyExchange {
                    try await walletManager.acceptThroughKeyExchange(
                        wallet: wallet, request: request, of: pair(contactId))
                    say(reply.sentText, about: contactId, isSuccess: true)
                } else {
                    let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
                    // The wallet replies the way the request came: privately
                    // (paid from the shielded balance) or with a document.
                    _ = try await walletManager.acceptContactRequestReplyingInKind(
                        walletId: wallet.walletId,
                        resolver: MnemonicResolver(),
                        request: request,
                        signer: signer
                    )
                }
                // Optimistic removal — the persister will promote the
                // pair to established shortly.
                removedOverlayIds.insert(contactId)
                kickDashPaySync(walletManager)
            } catch {
                let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: acceptingOn)
                walletPending.recordOutcome(outcome, for: contactId)
                switch outcome {
                case .mayHaveGoneThrough, .paidNotReadBack, .publicRequestUnconfirmed:
                    // As `SendViewModel` treats an unconfirmed spend: not a
                    // failure to retry. The wallet holds the pair (a private
                    // reply pending, or a public one awaiting its outcome, 76
                    // when an earlier one still does), and the row reads that;
                    // the sync settles it.
                    kickDashPaySync(walletManager)
                case .privateRequestPending, .keyExchangePending:
                    // Nothing was sent: the wallet holds the pair. The row
                    // stays pending until its per-contact read says free.
                    kickDashPaySync(walletManager)
                case .privatePaymentsNotRestored:
                    // The wallet is held until its private payments are
                    // restored; every row waits for the readiness to say so.
                    break
                case .privateStoreNotRead, .failed:
                    // Nothing is pending, and the user may accept again. After a
                    // read that did not finish, that continues it.
                    say(
                        outcome.textOfAccept(for: error, wasCalled: acceptingOn != nil),
                        about: contactId, on: acceptingOn)
                }
                reloadPendingReplies()
                let now = contactHoldsNow(
                    wallet: try? requireWallet(), identityId: identity.identityId, contactId: contactId)
                activity.keepRefusal(
                    outcome, error: error, of: pair(contactId), holds: now, isRetry: isRetry)
                if isRetry, outcome.mark == .failed { say(outcome.text(for: error), about: contactId) }
                return
            }
            reloadPendingReplies()
        }
    }

    private func ignore(contactId: Data) {
        forgetAttempts(on: contactId)
        inFlightIds.insert(contactId)
        Task { @MainActor in
            defer { inFlightIds.remove(contactId) }
            do {
                let wallet = try requireWallet()
                try await wallet.ignoreContactSender(
                    ourIdentityId: identity.identityId,
                    contactIdentityId: contactId
                )
                removedOverlayIds.insert(contactId)
            } catch {
                rowErrors[contactId] = "Ignore failed: \(error.localizedDescription)"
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
    let isInFlight: Bool
    let errorMessage: String?
    let errorMark: FailureMark
    /// What is being sent to the contact, while it is.
    let runningMessage: String?
    /// What the wallet answered when it was last asked again, while it still
    /// holds the contact.
    let retryAnswer: String?
    let retryMark: FailureMark
    /// Asks the wallet again about a held reply; nil when there is none to ask
    /// about.
    let onRetryHeld: (() -> Void)?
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
                }
                Spacer()
            }

            // The texts above the buttons: a row at the lower edge of the screen
            // would hide what came of a tap under them.
            if let runningMessage {
                Text(runningMessage)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("dashpay.request.running")
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundColor(errorMark.tint)
                    .accessibilityIdentifier("dashpay.request.message")
            }

            if isInFlight {
                // Both buttons replaced by a spinner while the
                // accept/ignore round-trips.
                HStack {
                    Spacer()
                    ProgressView()
                        .accessibilityIdentifier("dashpay.request.busy")
                    Spacer()
                }
            } else {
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

            if let onRetryHeld {
                if let retryAnswer {
                    Text(retryAnswer)
                        .font(.caption)
                        .foregroundColor(retryMark.tint)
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
