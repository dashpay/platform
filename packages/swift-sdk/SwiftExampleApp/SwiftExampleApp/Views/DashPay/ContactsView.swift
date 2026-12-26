import SwiftUI
import SwiftData
import Combine
import SwiftDashSDK

/// Established-contacts list for the DashPay tab.
///
/// `@Query`-driven: a contact is *established* when both direction
/// rows exist for the same `(owner, contact)` pair — the Rust
/// `established` map projects both the sent and the incoming
/// request, so the join on `contactIdentityId` is the local
/// equivalent of that map (see the persister's upsert notes on
/// `PersistentDashpayContactRequest`).
struct ContactsView: View {
    let identity: PersistentIdentity

    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var contactMeta: DashPayContactMetaStore
    @ObservedObject private var reads = ContactRequestReads.shared

    /// Every contact-request row owned by this identity, both
    /// directions. Grouped into established pairs in `contacts`.
    @Query private var requestRows: [PersistentDashpayContactRequest]

    @State private var searchText = ""

    init(identity: PersistentIdentity) {
        self.identity = identity
        _requestRows = Query(
            filter: PersistentDashpayContactRequest.predicate(
                ownerIdentityId: identity.identityId
            )
        )
    }

    /// One row per established contact. Alias / hidden come off the
    /// contact rows themselves (contactInfo-backed since M3, so they
    /// re-render reactively through the `requestRows` query); the
    /// DPNS hint stays in the meta store (add-time UI hint, not
    /// protocol state); profile display joins the wallet cache. ORs
    /// the pair's `paymentChannelBroken` flags.
    private var contacts: [EstablishedContactItem] {
        // DPNS hints still read through the meta store — tie the
        // computation to its published `version` for those edits.
        _ = contactMeta.version
        let byContact = Dictionary(grouping: requestRows, by: \.contactIdentityId)
        return byContact.compactMap { contactId, rows -> EstablishedContactItem? in
            guard rows.contains(where: { $0.isOutgoing }),
                  rows.contains(where: { !$0.isOutgoing }) else {
                return nil
            }
            // contactInfo displayHidden — hidden contacts stay
            // established (and payable) but leave the list.
            guard !rows.contains(where: \.contactHidden) else {
                return nil
            }
            let profile = cachedProfile(contactId)
            let dpnsHint = contactMeta.dpnsHint(
                network: identity.network,
                owner: identity.identityId,
                contact: contactId
            )
            let name = dashPayContactDisplayName(
                contactId: contactId,
                alias: rows.compactMap(\.contactAlias).first,
                profileDisplayName: profile?.displayName,
                dpnsLabel: dpnsHint
            )
            return EstablishedContactItem(
                contactId: contactId,
                displayName: name,
                avatarUrl: profile?.avatarUrl,
                dpnsName: dpnsHint,
                paymentChannelBroken: rows.contains(where: \.paymentChannelBroken)
            )
        }
        .sorted {
            $0.displayName.localizedCaseInsensitiveCompare($1.displayName)
                == .orderedAscending
        }
    }

    private func filtered(_ contacts: [EstablishedContactItem]) -> [EstablishedContactItem] {
        let trimmed = searchText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return contacts }
        return contacts.filter { contact in
            contact.displayName.localizedCaseInsensitiveContains(trimmed)
                || (contact.dpnsName?.localizedCaseInsensitiveContains(trimmed) ?? false)
                || contact.contactId.toHexString().hasPrefix(trimmed.lowercased())
        }
    }

    /// Whether this identity has any hidden established contact — gates
    /// the "Hidden contacts" recovery link (the only in-app way back to
    /// a hidden contact's detail view, where the hide toggle lives).
    private var hasHiddenContacts: Bool {
        let byContact = Dictionary(grouping: requestRows, by: \.contactIdentityId)
        return byContact.contains { _, rows in
            rows.contains(where: { $0.isOutgoing })
                && rows.contains(where: { !$0.isOutgoing })
                && rows.contains(where: \.contactHidden)
        }
    }

    var body: some View {
        // Derive the (filtered) row list once per body evaluation — the
        // profile cascade behind `contacts` is expensive, so re-deriving
        // it for the empty check, the header count, and the ForEach would
        // triple the cost on every keystroke.
        let rows = filtered(contacts)
        let isEmpty = rows.isEmpty && searchText.isEmpty && !hasHiddenContacts
        let readState = reads.state(of: identity.persistentModelID)
        // One list whatever it holds, so that the refresh control stays while
        // the refresh fills it
        return List {
            ContactRequestReadSection(state: readState, isListEmpty: isEmpty) {
                Task { await refreshContactRequests(of: identity, walletManager: walletManager) }
            }
            if isEmpty {
                if readState == .complete {
                    DashPayListEmptyRow(
                        icon: "person.2.slash",
                        title: "No contacts yet",
                        message: "Add your first contact to send Dash by username."
                    )
                }
            } else {
                Section {
                    searchField
                    ForEach(rows) { contact in
                        NavigationLink {
                            ContactDetailView(
                                identity: identity,
                                contactId: contact.contactId
                            )
                        } label: {
                            ContactListRow(contact: contact)
                        }
                        .accessibilityIdentifier(
                            "dashpay.contact.\(contact.contactId.toBase58String())"
                        )
                    }
                } header: {
                    Text("Contacts (\(rows.count))")
                }

                if hasHiddenContacts {
                    Section {
                        NavigationLink(
                            value: DashPayHiddenContactsRoute(
                                ownerIdentityId: identity.identityId
                            )
                        ) {
                            Label("Hidden contacts", systemImage: "eye.slash")
                        }
                        .accessibilityIdentifier("dashpay.openHidden")
                    }
                }
            }
        }
        .listStyle(.insetGrouped)
        .refreshable { await refreshContactRequests(of: identity, walletManager: walletManager) }
    }

    private var searchField: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass")
                .foregroundColor(.secondary)
            TextField("Search contacts", text: $searchText)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .accessibilityIdentifier("dashpay.search")
            if !searchText.isEmpty {
                Button {
                    searchText = ""
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundColor(.secondary)
                }
                .buttonStyle(.borderless)
                .accessibilityIdentifier("dashpay.search.clear")
            }
        }
    }

    /// Cache-only profile read off the wallet handle (no network).
    /// Misses are common — contacts' profiles only populate after a
    /// profile sync has seen them.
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

// MARK: - Pull-to-refresh sync attach

/// Single sync-in-progress signal: a pull-to-refresh during an
/// in-flight sync *attaches* to it (waits for `dashPaySyncIsSyncing`
/// to clear) instead of double-firing; otherwise it starts one pass.
/// Shared by ContactsView and ContactRequestsView.
///
/// Returns whether a pass of its own ran and succeeded for every wallet. How one
/// it attached to ended is not known.
@MainActor
@discardableResult
func attachOrStartSync(_ walletManager: PlatformWalletManager) async -> Bool {
    if walletManager.dashPaySyncIsSyncing {
        for await syncing in walletManager.$dashPaySyncIsSyncing.values where !syncing {
            break
        }
        return false
    }
    guard let pass = try? await walletManager.dashPaySyncNow() else { return false }
    return pass.syncUnixSeconds > 0 && pass.errors == 0
}

/// Fire-and-forget kick of a DashPay sync pass after a local mutation
/// (send request / accept / pay). It pulls the counterparty's state and
/// promotes the established pair without waiting for the next background
/// poll tick — so the user isn't left staring at a stale list right
/// after acting. Non-blocking: callers dismiss/continue immediately and
/// the Rust manager folds an in-flight pass into a no-op.
@MainActor
func kickDashPaySync(_ walletManager: PlatformWalletManager) {
    Task { _ = try? await walletManager.dashPaySyncNow() }
}

/// The wallet's two holds on `identityId`'s pairs with `contactIds`, one
/// read of each per contact: held for a private request, as a send decides
/// it (`ManagedPlatformWallet.privatePairHeld`: a private request in flight,
/// paid and not yet read back, or kept by the shielded store's journal), with
/// whether it is one through a key exchange
/// (`ManagedIdentity.isKeyExchangeRequestPending`), and
/// held for a public request whose broadcast may have been delivered
/// (`ManagedPlatformWallet.publicContactRequestUnconfirmed`), which a DashPay
/// sync settles. While either holds a pair, Rust refuses another send or
/// reply to it, so the views offer neither. Empty when the wallet does not
/// manage the identity, as it then holds nothing for it. Nil when the wallet
/// could not be read (no loaded wallet, or a read failed), which the views
/// keep apart from "nothing held" (`PrivateRepliesPendingSnapshot`).
@MainActor
func contactRequestHolds(
    wallet: ManagedPlatformWallet?,
    identityId: Data,
    contactIds: [Data]
) -> ContactRequestHolds? {
    guard !contactIds.isEmpty else { return ContactRequestHolds() }
    guard let wallet else { return nil }
    return contactRequestHolds(
        contactIds: contactIds,
        privatePairHeld: { try wallet.privatePairHeld(senderId: identityId, recipientId: $0) },
        keyExchangePending: {
            // A new snapshot of the identity for each read
            try wallet.managedIdentity(identityId: identityId)
                .isKeyExchangeRequestPending(contactId: $0)
        },
        publicUnconfirmed: {
            try wallet.publicContactRequestUnconfirmed(senderId: identityId, recipientId: $0)
        }
    )
}

/// The holds on `contactId` as the wallet has them at this moment. For what is
/// decided once a send ended: the screen that started it may be gone, and with
/// it the holds it last read.
@MainActor
func contactHoldsNow(
    wallet: ManagedPlatformWallet?,
    identityId: Data,
    contactId: Data
) -> PrivateRepliesPendingSnapshot {
    var holds = PrivateRepliesPendingSnapshot()
    holds.record(
        contactRequestHolds(wallet: wallet, identityId: identityId, contactIds: [contactId]),
        for: [contactId])
    return holds
}

/// Whether `identityId`'s latest request to `contactId` went through a key
/// exchange, as the wallet tracks it. Only such a one can be followed by a
/// rotation. Nil when it could not be read.
@MainActor
func sentThroughKeyExchange(
    wallet: ManagedPlatformWallet?,
    identityId: Data,
    contactId: Data
) -> Bool? {
    do {
        guard let managed = try wallet?.managedIdentity(identityId: identityId) else { return nil }
        let request = try managed.getEstablishedContact(contactId: contactId)?.getOutgoingRequest()
            ?? managed.getSentContactRequest(recipientId: contactId)
        return try request?.cameThroughKeyExchange() ?? false
    } catch {
        return nil
    }
}

/// Whether `contactId`'s latest request to `identityId` came through a key
/// exchange, as the wallet tracks it: it refuses a Core payment to such a
/// contact. Nil when it could not be read.
@MainActor
func cameThroughKeyExchange(
    wallet: ManagedPlatformWallet?,
    identityId: Data,
    contactId: Data
) -> Bool? {
    do {
        guard let managed = try wallet?.managedIdentity(identityId: identityId) else { return nil }
        let request = try managed.getEstablishedContact(contactId: contactId)?.getIncomingRequest()
            ?? managed.getIncomingContactRequest(senderId: contactId)
        return try request?.cameThroughKeyExchange()
    } catch {
        return nil
    }
}

/// The wallet's readiness for `identityId`'s contact requests and, when it
/// flags a failed restoration, why it failed; a nil readiness when it could
/// not be read (`PrivateRepliesPendingSnapshot.recordReadiness` keeps the
/// last one then).
@MainActor
func privateContactReadiness(
    wallet: ManagedPlatformWallet?,
    identityId: Data
) -> (readiness: PrivateContactReadiness?, restoreFailure: String?) {
    guard let readiness = try? wallet?.privateContactReadiness(identityId: identityId) else {
        return (nil, nil)
    }
    guard readiness.privatePaymentsRestoreFailed else { return (readiness, nil) }
    let reason = (try? wallet?.privatePaymentsRestoreFailure(identityId: identityId)) ?? nil
    return (readiness, reason)
}

/// Read DashPay's private contact request store (protocol version 15) for
/// `wallet`, returning why some may be missing, or nil.
/// Private requests reach the wallet only through this read, so it runs with
/// every pull-to-refresh of the request list. A network before protocol
/// version 15 does not serve the store yet, which is expected and quiet; any
/// other failure, or requests read but not saved, is reported.
@MainActor
func syncPrivateContactRequests(_ wallet: ManagedPlatformWallet) async -> ContactRequestReadIssue? {
    do {
        let result = try await wallet.syncPrivateContactRequests()
        return PrivateContactRefreshNotice.notice(
            unpersistedIdentityCount: result.unpersistedIdentityCount,
            isComplete: result.complete
        ).map(ContactRequestReadIssue.known)
    } catch {
        return ContactRequestReadIssue(error, reading: "Private requests")
    }
}

/// Read the contact requests written through a key exchange (protocol version
/// 16) for `wallet`, which tracks what it finds, so the lists show it from
/// their stored rows. Returns why some may be missing, or nil.
@MainActor
func syncKeyExchangeContactRequests(_ wallet: ManagedPlatformWallet) async -> ContactRequestReadIssue? {
    do {
        let result = try await ContactRequestReadCalls.readingNewerEntries(
            { try await wallet.syncKeyExchangeContactRequests(secretStore: KeyExchangeSecretStore()) },
            leftOnlyNewer: \.leftOnlyNewerEntries)
        return KeyExchangeContactRefreshNotice.notice(
            secureStoreLocked: result.wrappingKeyUnavailable,
            unpersistedIdentityCount: result.unpersistedIdentityCount,
            isComplete: result.isComplete
        ).map(ContactRequestReadIssue.known)
    } catch {
        return ContactRequestReadIssue(error)
    }
}

/// Read both private stores, the older one and the one of requests through a
/// key exchange, as another sync ends a pending request of each. Returns why
/// some may be missing.
@MainActor
func privateContactRequestIssues(_ wallet: ManagedPlatformWallet) async -> [ContactRequestReadIssue] {
    [
        await syncPrivateContactRequests(wallet),
        await syncKeyExchangeContactRequests(wallet),
    ].compactMap { $0 }
}

/// The same for a screen that has no list of them: what it should tell the
/// user, or nil.
@MainActor
func syncAllPrivateContactRequests(_ wallet: ManagedPlatformWallet) async -> String? {
    var texts: [String] = []
    for issue in await privateContactRequestIssues(wallet) where !texts.contains(issue.text) {
        texts.append(issue.text)
    }
    return texts.isEmpty ? nil : texts.joined(separator: "\n")
}

// MARK: - Row model + view

/// UI model for one established contact row, resolved from the
/// request-row pair + profile cache + local metadata.
struct EstablishedContactItem: Identifiable {
    let contactId: Data
    let displayName: String
    let avatarUrl: String?
    let dpnsName: String?
    let paymentChannelBroken: Bool

    var id: Data { contactId }
}

struct ContactListRow: View {
    let contact: EstablishedContactItem

    var body: some View {
        HStack(spacing: 10) {
            DashPayAvatarView(
                avatarUrl: contact.avatarUrl,
                displayName: contact.displayName
            )
            VStack(alignment: .leading, spacing: 2) {
                Text(contact.displayName)
                    .font(.headline)
                Text(contact.dpnsName
                    ?? String(contact.contactId.toHexString().prefix(12)) + "…")
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
            Spacer()
            if contact.paymentChannelBroken {
                // Broken payment channel — warning badge; the
                // detail view explains and disables Send Dash.
                Image(systemName: "exclamationmark.triangle.fill")
                    .foregroundColor(.orange)
                    .accessibilityLabel("Payment channel broken")
            }
        }
        .padding(.vertical, 4)
    }
}

// MARK: - Empty-row helper

/// Inline empty state rendered as a list row, shared by the
/// Contacts / Requests lists so pull-to-refresh keeps working on an
/// empty list (a bare VStack outside a List loses `.refreshable`).
struct DashPayListEmptyRow: View {
    let icon: String
    let title: String
    let message: String

    var body: some View {
        VStack(spacing: 12) {
            Image(systemName: icon)
                .font(.system(size: 40))
                .foregroundColor(.gray)
            Text(title)
                .font(.headline)
            Text(message)
                .font(.caption)
                .foregroundColor(.secondary)
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 24)
        .listRowBackground(Color.clear)
    }
}
