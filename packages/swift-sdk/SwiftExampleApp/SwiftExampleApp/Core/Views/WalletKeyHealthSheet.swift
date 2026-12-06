import SwiftUI
import SwiftData
import SwiftDashSDK

// MARK: - Reports

/// Per-key diagnosis. Status drives the row's icon + the parent
/// identity's roll-up severity.
struct WalletKeyHealth: Identifiable {
    let id: Int32  // keyId (stable per identity)
    let keyId: UInt32
    let purposeRaw: UInt8
    let securityLevelRaw: UInt8
    let storedPublicKeyHex: String
    let derivedPublicKeyHex: String
    let status: Status
    /// Held so the re-derive action can write the new pkid back.
    let row: PersistentPublicKey

    enum Status {
        /// Stored pubkey matches the wallet's derivation AND the
        /// Keychain entry holds matching private bytes.
        case healthy
        /// Stored pubkey matches the derivation but the Keychain
        /// entry is missing or holds different bytes — a re-derive
        /// will repair it.
        case needsRederive(reason: String)
        /// The wallet derives another key of the key's type at
        /// `(identityIndex, keyId)`, this wallet claimed that slot (the row
        /// carries this wallet's derivation breadcrumb: its `walletId` and a
        /// derivation path), and no private key stored on this device signs
        /// for the key. The identity row belongs to a different wallet (or a
        /// stale mnemonic). Repair is destructive: only delete-identity.
        case orphan(reason: String)
        /// A key the recovery phrase cannot recreate: the wallet derives
        /// another key of its type at the slot, but a private key stored on
        /// this device signs for it (Rust accepts it as the key's), or this
        /// wallet never claimed the slot (no breadcrumb of this wallet), for
        /// example a key imported with its private key or added by another
        /// client. Proves nothing against the identity, so it never raises
        /// the identity's severity and offers neither repair nor deletion.
        case external(reason: String)
        /// The comparison could not run (the wallet's recovery phrase could
        /// not be read, or the derivation failed for another reason), so it
        /// neither confirms nor rules out that the key belongs to this
        /// wallet. Non-destructive like `external`: no repair, no deletion,
        /// no effect on the identity's severity.
        case unverified(reason: String)
        /// The key's type (or an unreadable stored type) is one the
        /// wallet does not derive (Rust refuses it: BLS, ML-KEM, a
        /// script hash), so the diagnostic can neither confirm nor rule
        /// out that the key belongs to this wallet. Kept apart from
        /// `orphan` because an identity derived from this wallet can
        /// still carry such a key (for example an ML-KEM key added by
        /// another client), and an unverifiable key must not offer the
        /// identity for deletion. No repair. The ECDSA and post-quantum
        /// signature types are derived by type and compared.
        case notSupported(reason: String)
    }

    var iconName: String {
        switch status {
        case .healthy: return "checkmark.circle.fill"
        case .needsRederive: return "exclamationmark.triangle.fill"
        case .orphan: return "xmark.circle.fill"
        case .external: return "key.fill"
        case .unverified: return "exclamationmark.circle"
        case .notSupported: return "questionmark.circle.fill"
        }
    }

    var iconColor: Color {
        switch status {
        case .healthy: return .green
        case .needsRederive: return .orange
        case .orphan: return .red
        case .external: return .blue
        case .unverified: return .secondary
        case .notSupported: return .secondary
        }
    }

    var statusLabel: String {
        switch status {
        case .healthy: return "Healthy"
        case .needsRederive(let reason): return "Needs re-derive — \(reason)"
        case .orphan(let reason): return "Orphan — \(reason)"
        case .external(let reason): return "External key: \(reason)"
        case .unverified(let reason): return "Not checked: \(reason)"
        case .notSupported(let reason): return "Not verified: \(reason)"
        }
    }

    var isExternal: Bool {
        if case .external = status { true } else { false }
    }

    var isUnverified: Bool {
        if case .unverified = status { true } else { false }
    }

    var purposeName: String {
        KeyPurpose(rawValue: purposeRaw)?.name ?? "Purpose \(purposeRaw)"
    }

    var securityLevelName: String {
        SecurityLevel(rawValue: securityLevelRaw)?.name ?? "Level \(securityLevelRaw)"
    }
}

/// Per-identity rollup. Severity is the highest-severity child key
/// status; drives which repair action is offered (re-derive vs
/// delete-identity). Only an `orphan` key makes the identity an orphan.
/// An `external`, `unverified` or `notSupported` key has nothing to repair
/// and does not raise the severity: an identity whose other keys are
/// healthy reads as healthy, and such a key stays visible in its per-key
/// row with the reason (and external keys in the summary's own count).
struct WalletIdentityKeyHealthReport: Identifiable {
    let id: Data  // identity id bytes
    let identityIdBase58: String
    let identityIndex: UInt32
    let keys: [WalletKeyHealth]
    /// Held so the delete-identity action can cascade-remove the row.
    let identityRow: PersistentIdentity

    enum Severity { case healthy, needsRederive, orphan }

    var severity: Severity {
        if keys.contains(where: { if case .orphan = $0.status { true } else { false } }) {
            return .orphan
        }
        if keys.contains(where: { if case .needsRederive = $0.status { true } else { false } }) {
            return .needsRederive
        }
        return .healthy
    }
}

// MARK: - Checker / repair

/// Construct the new (walletId-namespaced) keychain account name a
/// key SHOULD be stored under. Mirrors `KeychainManager.storeIdentityPrivateKey`.
/// Pulled out here so the health check can do strict direct lookups
/// instead of falling through to the metadata-scan path that also
/// matches legacy entries.
fileprivate func namespacedKeychainAccount(walletIdHex: String, derivationPath: String) -> String {
    "identity_privkey.\(walletIdHex).\(derivationPath)"
}

/// Best-effort delete of the legacy (no-walletId) keychain entry for
/// `derivationPath`, gated on its metadata's `walletId` matching the
/// wallet we just migrated from. Delegates to
/// `KeychainManager.deleteLegacyKeychainEntryIfOwnedByWallet` so the
/// "don't clobber data we don't own" safety check is centralized —
/// shared with `KeychainManager.deleteIdentityPrivateKey`'s sweep.
///
/// Called after a successful re-derive in
/// `WalletKeyHealthChecker.rederive` so the keychain ends up with a
/// single new-format entry per `(wallet, path)`.
@MainActor
fileprivate func cleanupLegacyKeychainEntry(walletIdHex: String, derivationPath: String) {
    _ = KeychainManager.shared.deleteLegacyKeychainEntryIfOwnedByWallet(
        walletIdHex: walletIdHex,
        derivationPath: derivationPath
    )
}

/// Pure helpers — no UI state. Constructed lazily inside the sheet's
/// `.task { … }` so the heavy derivation + Keychain scans happen on a
/// background context.
enum WalletKeyHealthChecker {

    /// Whether this wallet claimed the key's slot: the row carries this
    /// wallet's derivation breadcrumb (its `walletId` and a derivation path).
    /// Registration and identity updates stamp the slot of an ECDSA key they
    /// added; a post-quantum key has one only once Rust derived it there and
    /// found it is the key (discovery, loading).
    static func walletClaimedSlot(of row: PersistentPublicKey, walletId: Data) -> Bool {
        guard let rowWalletId = row.walletId, rowWalletId == walletId,
              let path = row.identityDerivationPath, !path.isEmpty
        else {
            return false
        }
        return true
    }

    /// The status of a key whose slot derivation answered `notFound` (the
    /// wallet derives another key of its type at the slot). That alone does
    /// not make the identity an orphan: a key with a usable stored private
    /// key (`hasUsableStoredPrivateKey`, Rust accepts it as the key's) is
    /// external, and so is one whose slot the wallet never claimed. Only a
    /// key in a slot this wallet claimed, with no usable stored private key,
    /// is an orphan. `description` says which key and slot.
    static func statusForKeyNotDerivedAtItsSlot(
        hasUsableStoredPrivateKey: Bool,
        walletClaimedSlot: Bool,
        description: String
    ) -> WalletKeyHealth.Status {
        if hasUsableStoredPrivateKey {
            return .external(
                reason: "\(description); a private key stored on this device signs for it, "
                    + "so it is a key the recovery phrase cannot recreate"
            )
        }
        if walletClaimedSlot {
            return .orphan(reason: description)
        }
        return .external(
            reason: "\(description); this wallet never claimed the slot, so it is a key the "
                + "recovery phrase cannot recreate (no private key stored on this device signs for it)"
        )
    }

    /// Derive each PersistentPublicKey's canonical key from the
    /// wallet's mnemonic and classify against the stored row +
    /// Keychain bytes. Pure read — does not mutate state.
    ///
    /// `storedPrivateKeySigns` answers whether a private key stored on this
    /// device signs for a key of the given type (production:
    /// `KeychainSigner.hasUsableStoredPrivateKey(publicKey:keyType:)`); it
    /// is asked only for a key the wallet derives another key in place of.
    @MainActor
    static func runCheck(
        wallet: ManagedPlatformWallet,
        walletId: Data,
        identities: [PersistentIdentity],
        network: Network,
        storedPrivateKeySigns: (PersistentPublicKey, KeyType) -> Bool
    ) -> [WalletIdentityKeyHealthReport] {
        var reports: [WalletIdentityKeyHealthReport] = []
        for identity in identities {
            let sortedKeys = identity.publicKeys.sorted { $0.keyId < $1.keyId }
            var keyHealths: [WalletKeyHealth] = []
            for row in sortedKeys {
                let kid = UInt32(bitPattern: row.keyId)
                let purposeRaw = UInt8(row.purpose) ?? 0
                let levelRaw = UInt8(row.securityLevel) ?? 0
                let storedHex = row.publicKeyData.toHexString()

                let status: WalletKeyHealth.Status
                let derivedHex: String
                let label = row.keyTypeEnum?.name ?? "type \(row.keyType)"

                // Rust derives the key of the stored key's type at the slot
                // and hands it back only when it is the stored key (its data
                // is `row.publicKeyData`, whatever form the type stores: a
                // compressed pubkey, a HASH160, a post-quantum key or its
                // hash). A type the wallet does not derive (BLS, ML-KEM, a
                // script hash) is refused, so the diagnostic can neither
                // confirm nor rule out that the key belongs to this wallet.
                if let keyType = row.keyTypeEnum {
                    do {
                        let derived = try wallet.deriveIdentityAuthKeyAtSlot(
                            identityIndex: identity.identityIndex,
                            keyId: kid,
                            keyType: keyType,
                            expectedPublicKeyData: row.publicKeyData,
                            network: network
                        )
                        derivedHex = derived.publicKeyHex
                        // The key is this wallet's → look up the keychain
                        // bytes at the expected walletId-namespaced account.
                        //
                        // We intentionally DON'T fall back to the
                        // metadata-scan lookup
                        // (`retrieveIdentityPrivateKey(publicKeyHex:)`)
                        // here — that path also finds legacy
                        // (non-namespaced) entries, which would
                        // mask migration debt. Reporting legacy-only
                        // keys as "needsRederive" surfaces them in
                        // the sheet so the user can migrate them
                        // explicitly.
                        let expectedAccount = namespacedKeychainAccount(
                            walletIdHex: walletId.toHexString(),
                            derivationPath: derived.derivationPath
                        )
                        if let kcBytes = KeychainManager.shared
                            .retrieveKeyData(identifier: expectedAccount)
                        {
                            if kcBytes == derived.privateKeyData {
                                status = .healthy
                            } else {
                                status = .needsRederive(
                                    reason: "Keychain bytes at \(expectedAccount.suffix(40)) don't match the derived private key"
                                )
                            }
                        } else {
                            status = .needsRederive(
                                reason: "No new-format Keychain entry (legacy-only entries don't count)"
                            )
                        }
                    } catch PlatformWalletError.notFound {
                        derivedHex = ""
                        status = statusForKeyNotDerivedAtItsSlot(
                            hasUsableStoredPrivateKey: storedPrivateKeySigns(row, keyType),
                            walletClaimedSlot: walletClaimedSlot(of: row, walletId: walletId),
                            description: "Stored \(storedHex.prefix(12))… isn't the \(label) key this wallet derives at (\(identity.identityIndex), \(kid))"
                        )
                    } catch PlatformWalletError.invalidParameter(let message, _) {
                        derivedHex = ""
                        status = .notSupported(
                            reason: "The wallet does not derive \(label) keys, so this one can't be compared with a derived key: \(message)"
                        )
                    } catch {
                        // The resolver could not read the recovery phrase,
                        // or the derivation failed: nothing was compared.
                        derivedHex = ""
                        status = .unverified(
                            reason: "The wallet could not derive the \(label) key to compare with: \(error.localizedDescription)"
                        )
                    }
                } else {
                    // A stored type string this build cannot read names no
                    // type to derive.
                    derivedHex = ""
                    status = .notSupported(
                        reason: "Key type \(label) can't be read, so it can't be compared with a derived key"
                    )
                }

                keyHealths.append(
                    WalletKeyHealth(
                        id: row.keyId,
                        keyId: kid,
                        purposeRaw: purposeRaw,
                        securityLevelRaw: levelRaw,
                        storedPublicKeyHex: storedHex,
                        derivedPublicKeyHex: derivedHex,
                        status: status,
                        row: row
                    )
                )
            }
            reports.append(
                WalletIdentityKeyHealthReport(
                    id: identity.identityId,
                    identityIdBase58: identity.identityIdBase58,
                    identityIndex: identity.identityIndex,
                    keys: keyHealths,
                    identityRow: identity
                )
            )
        }
        return reports
    }

    /// Per-key result of a rederive pass. `success` is the count of
    /// keys whose Keychain entry was rewritten; `failures` lists each
    /// key the pass tried and couldn't fix, with a reason — useful so
    /// the sheet can show the user *which* key is stuck (not just
    /// "Re-derived 0 keys").
    struct RederiveOutcome {
        let success: Int
        /// `(keyId, reason)` for each `.needsRederive` key the loop
        /// touched but did not fix.
        let failures: [(UInt32, String)]
    }

    /// Re-derive every key in `report` whose status is
    /// `.needsRederive`, write fresh Keychain entries (at the new
    /// walletId-namespaced account), and update each
    /// `PersistentPublicKey.privateKeyKeychainIdentifier` to point
    /// at the new account.
    ///
    /// Returns a `RederiveOutcome` with both the count fixed and a
    /// per-key list of failures. Individual key failures are
    /// collected rather than thrown so one bad key doesn't block
    /// repair of the rest of the identity's keys; throws only when
    /// the whole batch is unrecoverable (e.g. the SwiftData save at
    /// the end fails).
    @MainActor
    static func rederive(
        report: WalletIdentityKeyHealthReport,
        wallet: ManagedPlatformWallet,
        walletId: Data,
        network: Network,
        modelContext: ModelContext
    ) throws -> RederiveOutcome {
        var fixed = 0
        var failures: [(UInt32, String)] = []
        for key in report.keys {
            guard case .needsRederive = key.status else { continue }
            guard let keyType = key.row.keyTypeEnum else {
                failures.append((key.keyId, "key type \(key.row.keyType) can't be read"))
                continue
            }
            let preview: ManagedPlatformWallet.DerivedIdentityKey
            do {
                // Only the stored key is re-stored: Rust refuses a derived
                // key that is not it.
                preview = try wallet.deriveIdentityAuthKeyAtSlot(
                    identityIndex: report.identityIndex,
                    keyId: key.keyId,
                    keyType: keyType,
                    expectedPublicKeyData: key.row.publicKeyData,
                    network: network
                )
            } catch {
                failures.append((key.keyId, "derivation failed: \(error.localizedDescription)"))
                continue
            }
            // Rust's hash of the key (dpp's `public_key_hash`), the one the
            // identity is found by: the typed preview's data is already the
            // HASH160 for an `ECDSA_HASH160` key, so hashing it here would
            // store a hash of the hash.
            let pubkeyHashHex = preview.publicKeyHashHex
            let metadata = IdentityPrivateKeyMetadata(
                identityId: report.identityIdBase58,
                keyId: key.keyId,
                walletId: walletId.toHexString(),
                identityIndex: report.identityIndex,
                keyIndex: key.keyId,
                derivationPath: preview.derivationPath,
                publicKey: preview.publicKeyHex,
                publicKeyHash: pubkeyHashHex,
                keyType: keyType.rawValue,
                purpose: key.purposeRaw,
                securityLevel: key.securityLevelRaw
            )
            guard let pkid = KeychainManager.shared.storeIdentityPrivateKey(
                preview.privateKeyData,
                derivationPath: preview.derivationPath,
                metadata: metadata
            ) else {
                failures.append((key.keyId, "Keychain write at \(preview.derivationPath) returned nil"))
                continue
            }
            key.row.privateKeyKeychainIdentifier = pkid

            // Sweep the legacy (no-walletId) account for the same
            // derivation path. Only delete if its metadata's
            // walletId matches THIS wallet — defensive guard against
            // ever clobbering another wallet's keys, in case a
            // future collision lands data we don't own at that
            // account.
            cleanupLegacyKeychainEntry(
                walletIdHex: walletId.toHexString(),
                derivationPath: preview.derivationPath
            )
            fixed += 1
        }
        if fixed > 0 {
            try modelContext.save()
        }
        return RederiveOutcome(success: fixed, failures: failures)
    }

    /// Outcome of a single `deleteOrphan` call. Decouples the
    /// SwiftData side of the delete (the bit that affects the
    /// reactive UI — `@Query` results, the report list) from the
    /// Keychain side (which is observability / cleanup, not UI-
    /// reactive). The caller can drop the row from the report
    /// list as long as `swiftDataDeleted == true`, even when
    /// `keychainError` is non-nil.
    struct OrphanDeleteOutcome {
        let swiftDataDeleted: Bool
        let keychainError: Error?
    }

    /// Cascade-delete an orphan identity from SwiftData AND wipe its
    /// associated Keychain entries.
    ///
    /// Ordering, so a failed delete cannot leave a listed identity
    /// whose keys are gone:
    ///  0. Remove the identity from the running wallets
    ///     (`removeFromLiveWallets`,
    ///     `PlatformWalletManager.removeIdentityFromLiveWallets`), so a
    ///     later sync cannot store its row again. A refusal throws
    ///     `IdentityLiveWalletRemovalRefused` and nothing is deleted.
    ///     Accepted, the persistence handler may already have deleted
    ///     the rows, so step 1 reads the row again by id.
    ///  1. Delete the identity's SwiftData rows children first
    ///     (`PersistentIdentity.deleteChildrenFirst`): the children
    ///     with a non-optional inverse to it are deleted and saved
    ///     before the identity, because SwiftData fatals in `save()`
    ///     when it has to null such an inverse. A failed save rolls
    ///     the context back and throws, and the Keychain is not
    ///     touched.
    ///  2. Only then wipe every private key of the identity from the
    ///     Keychain with `KeychainManager.deleteAllPrivateKeys(ofIdentityId:publicKeys:)`,
    ///     the same sweep Remove from Device runs: the direct
    ///     `privkey_*` / `specialkey_*` accounts (an imported key) and
    ///     the `identity_privkey.*` items whose metadata names the
    ///     identity, or is unattributed (owner `pending` or empty) with
    ///     one of its public keys. The sweep reads only
    ///     values captured before step 1, not the row.
    ///
    /// Returns a per-side outcome so the caller can distinguish
    /// "fully clean" from "SwiftData clean, Keychain warning";
    /// the latter shouldn't prevent the sheet from dropping the
    /// now-deleted row from its in-memory `reports` list.
    /// Genuine SwiftData failures still throw (they're the ones
    /// that keep the row visible and actionable).
    @MainActor
    static func deleteOrphan(
        identity: PersistentIdentity,
        modelContext: ModelContext,
        removeFromLiveWallets: (Data) throws -> Bool
    ) throws -> OrphanDeleteOutcome {
        // Snapshot the id and public keys BEFORE the delete: once the
        // row is removed its accessors are invalid.
        let identityId = identity.identityId
        let publicKeys = identity.publicKeys.map(\.publicKeyData)

        do {
            _ = try removeFromLiveWallets(identityId)
        } catch {
            throw IdentityLiveWalletRemovalRefused(reason: error)
        }
        // A failed lookup throws: the Keychain is only touched once the row
        // is known to be gone.
        try PersistentIdentity.deleteChildrenFirst(identityId: identityId, in: modelContext)

        var keychainError: Error?
        do {
            try KeychainManager.shared.deleteAllPrivateKeys(
                ofIdentityId: identityId,
                publicKeys: publicKeys
            )
        } catch {
            keychainError = error
        }

        return OrphanDeleteOutcome(
            swiftDataDeleted: true,
            keychainError: keychainError
        )
    }
}

// MARK: - View

/// Modal sheet that runs the health check on appear and renders the
/// per-identity / per-key result, with one-tap repair actions.
struct WalletKeyHealthSheet: View {
    let wallet: ManagedPlatformWallet
    let walletId: Data
    /// Snapshotted at construction so the sheet shows what was true
    /// when opened, not what changes underneath. Re-fetch by closing
    /// and re-opening.
    let identities: [PersistentIdentity]
    let network: Network

    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss
    @EnvironmentObject private var walletManager: PlatformWalletManager

    @State private var reports: [WalletIdentityKeyHealthReport] = []
    @State private var isRunning = false
    @State private var actionMessage: String?
    @State private var errorMessage: String?
    @State private var pendingOrphanDelete: WalletIdentityKeyHealthReport?

    var body: some View {
        NavigationView {
            Form {
                if isRunning {
                    Section {
                        HStack {
                            ProgressView()
                            Text("Checking keys…")
                                .foregroundColor(.secondary)
                        }
                    }
                } else if reports.isEmpty {
                    Section {
                        Text("No identities to check.")
                            .foregroundColor(.secondary)
                    }
                } else {
                    summarySection
                    ForEach(reports) { report in
                        identitySection(report)
                    }
                }
                if let actionMessage {
                    Section {
                        Text(actionMessage)
                            .font(.caption)
                            .foregroundColor(.green)
                    }
                }
                if let errorMessage {
                    Section {
                        Text(errorMessage)
                            .font(.caption)
                            .foregroundColor(.red)
                    }
                }
            }
            .navigationTitle("Verify Identity Keys")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button("Done") { dismiss() }
                }
            }
            .task { await runCheck() }
            .alert(
                "Delete Identity",
                isPresented: Binding(
                    get: { pendingOrphanDelete != nil },
                    set: { if !$0 { pendingOrphanDelete = nil } }
                )
            ) {
                Button("Cancel", role: .cancel) { pendingOrphanDelete = nil }
                Button("Delete", role: .destructive) {
                    if let report = pendingOrphanDelete {
                        deleteIdentity(report)
                        pendingOrphanDelete = nil
                    }
                }
            } message: {
                if let report = pendingOrphanDelete {
                    Text(
                        "Identity \(report.identityIdBase58.prefix(12))… doesn't match this wallet's mnemonic. " +
                        "Deleting it removes the SwiftData row and all associated keys / DashPay state. " +
                        "The on-chain identity is unaffected."
                    )
                }
            }
        }
    }

    @ViewBuilder
    private var summarySection: some View {
        Section("Summary") {
            HStack {
                Text("Identities checked")
                Spacer()
                Text("\(reports.count)").foregroundColor(.secondary)
            }
            let healthy = reports.filter { $0.severity == .healthy }.count
            let needs = reports.filter { $0.severity == .needsRederive }.count
            let orphans = reports.filter { $0.severity == .orphan }.count
            let externalKeys = reports.reduce(0) { $0 + $1.keys.filter(\.isExternal).count }
            let uncheckedKeys = reports.reduce(0) { $0 + $1.keys.filter(\.isUnverified).count }
            HStack {
                Label("Healthy", systemImage: "checkmark.circle.fill")
                    .foregroundColor(.green)
                Spacer()
                Text("\(healthy)").foregroundColor(.secondary)
            }
            HStack {
                Label("Needs re-derive", systemImage: "exclamationmark.triangle.fill")
                    .foregroundColor(.orange)
                Spacer()
                Text("\(needs)").foregroundColor(.secondary)
            }
            HStack {
                Label("Orphan", systemImage: "xmark.circle.fill")
                    .foregroundColor(.red)
                Spacer()
                Text("\(orphans)").foregroundColor(.secondary)
            }
            // Keys, not identities: an external key never makes its
            // identity an orphan, so it is counted on its own.
            HStack {
                Label("External keys", systemImage: "key.fill")
                    .foregroundColor(.blue)
                Spacer()
                Text("\(externalKeys)").foregroundColor(.secondary)
            }
            if uncheckedKeys > 0 {
                HStack {
                    Label("Keys not checked", systemImage: "exclamationmark.circle")
                        .foregroundColor(.secondary)
                    Spacer()
                    Text("\(uncheckedKeys)").foregroundColor(.secondary)
                }
            }
        }
    }

    @ViewBuilder
    private func identitySection(_ report: WalletIdentityKeyHealthReport) -> some View {
        Section {
            ForEach(report.keys) { key in
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Image(systemName: key.iconName)
                            .foregroundColor(key.iconColor)
                        Text("Key #\(key.keyId) — \(key.purposeName), \(key.securityLevelName)")
                            .font(.subheadline)
                            .fontWeight(.medium)
                        Spacer()
                    }
                    Text(key.statusLabel)
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
                .padding(.vertical, 2)
            }
            actionRow(for: report)
        } header: {
            HStack {
                Image(systemName: severityIcon(report.severity))
                    .foregroundColor(severityColor(report.severity))
                Text("Identity \(report.identityIdBase58.prefix(12))… (idx \(report.identityIndex))")
            }
        }
    }

    @ViewBuilder
    private func actionRow(for report: WalletIdentityKeyHealthReport) -> some View {
        switch report.severity {
        case .healthy:
            EmptyView()
        case .needsRederive:
            Button {
                rederive(report)
            } label: {
                Label("Re-derive missing keys", systemImage: "arrow.triangle.2.circlepath")
                    .foregroundColor(.blue)
            }
        case .orphan:
            Button(role: .destructive) {
                pendingOrphanDelete = report
            } label: {
                Label("Delete this identity", systemImage: "trash")
            }
        }
    }

    private func severityIcon(_ s: WalletIdentityKeyHealthReport.Severity) -> String {
        switch s {
        case .healthy: return "checkmark.circle.fill"
        case .needsRederive: return "exclamationmark.triangle.fill"
        case .orphan: return "xmark.circle.fill"
        }
    }

    private func severityColor(_ s: WalletIdentityKeyHealthReport.Severity) -> Color {
        switch s {
        case .healthy: return .green
        case .needsRederive: return .orange
        case .orphan: return .red
        }
    }

    // MARK: Actions

    @MainActor
    private func runCheck() async {
        isRunning = true
        defer { isRunning = false }
        actionMessage = nil
        errorMessage = nil
        // The signer the app signs with: a key whose stored private key it
        // signs with is one this device can use, whatever the recovery
        // phrase derives at its slot.
        let signer = KeychainSigner(modelContainer: modelContext.container, network: network)
        reports = WalletKeyHealthChecker.runCheck(
            wallet: wallet,
            walletId: walletId,
            identities: identities,
            network: network,
            storedPrivateKeySigns: { row, keyType in
                signer.hasUsableStoredPrivateKey(publicKey: row.publicKeyData, keyType: keyType.rawValue)
            }
        )
    }

    private func rederive(_ report: WalletIdentityKeyHealthReport) {
        Task { @MainActor in
            do {
                let outcome = try WalletKeyHealthChecker.rederive(
                    report: report,
                    wallet: wallet,
                    walletId: walletId,
                    network: network,
                    modelContext: modelContext
                )
                let fixed = outcome.success
                var msg = "Re-derived \(fixed) key\(fixed == 1 ? "" : "s") for identity \(report.identityIdBase58.prefix(12))…"
                if !outcome.failures.isEmpty {
                    let detail = outcome.failures
                        .map { "kid \($0.0): \($0.1)" }
                        .joined(separator: "; ")
                    msg += " — \(outcome.failures.count) failed: \(detail)"
                }
                actionMessage = msg
                errorMessage = outcome.failures.isEmpty ? nil : msg
                // Re-run the check so the report reflects the new
                // state (formerly-orange rows should turn green).
                await runCheck()
            } catch {
                errorMessage = "Re-derive failed: \(error.localizedDescription)"
            }
        }
    }

    private func deleteIdentity(_ report: WalletIdentityKeyHealthReport) {
        do {
            let outcome = try WalletKeyHealthChecker.deleteOrphan(
                identity: report.identityRow,
                modelContext: modelContext,
                removeFromLiveWallets: { try walletManager.removeIdentityFromLiveWallets(identityId: $0) }
            )
            // SwiftData side succeeded → drop the now-deleted row
            // from the report list regardless of the keychain
            // side. Keeping it in `reports` after the SwiftData
            // delete leaves stale UI (the row's relationship
            // accessors are invalidated and any action against
            // them throws). A keychain-only failure becomes a
            // non-blocking warning instead of suppressing the
            // success state.
            if outcome.swiftDataDeleted {
                reports.removeAll { $0.id == report.id }
            }
            if let keychainError = outcome.keychainError {
                actionMessage = "Deleted orphan identity \(report.identityIdBase58.prefix(12))…"
                errorMessage = "Keychain cleanup warning: \(keychainError.localizedDescription). The identity was removed, but some of its private keys may still be in the Keychain."
            } else {
                actionMessage = "Deleted orphan identity \(report.identityIdBase58.prefix(12))…"
                errorMessage = nil
            }
        } catch let refusal as IdentityLiveWalletRemovalRefused {
            errorMessage = "Delete failed: \(refusal.reason.localizedDescription). Nothing was deleted."
        } catch {
            // SwiftData delete failed (the in-memory `reports`
            // list is still authoritative); surface as a hard
            // error and leave the row visible so the user can
            // retry or escalate.
            errorMessage = "Delete failed: \(error.localizedDescription)"
        }
    }
}
