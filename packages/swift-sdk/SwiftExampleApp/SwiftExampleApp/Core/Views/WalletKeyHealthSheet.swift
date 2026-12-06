import SwiftUI
import SwiftData
import SwiftDashSDK

// MARK: - Reports

/// Per-key diagnosis. Status drives the row's icon, the parent identity's
/// re-derive offer, and the one per-key action: deleting a stored copy Rust
/// refused, in a slot this wallet claimed.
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

    enum Status: Equatable {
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
        /// derivation path), and no private key is stored on this device for
        /// the key. A per-key diagnosis: the breadcrumb is wrong for this key
        /// or the key came from elsewhere. Nothing is offered: there is no
        /// stored copy to remove, and the identity is never offered for
        /// deletion over one key.
        case slotMismatch(reason: String)
        /// A private key is stored on this device for the key, and Rust finds
        /// it is not the key's private key (another key's, or of the wrong
        /// size). `canDeleteStoredCopy` is true only when this wallet claimed
        /// the slot: then the sheet offers to delete that one stored copy,
        /// never the identity, its rows, or any other key's stored copy.
        /// Without the claim the copy is reported and kept.
        case storedKeyRefused(reason: String, canDeleteStoredCopy: Bool)
        /// A key the recovery phrase cannot recreate: the wallet derives
        /// another key of its type at the slot, but a private key stored on
        /// this device is the key's (Rust matches it, for every key type,
        /// EdDSA included), or this wallet never claimed the slot and nothing
        /// is stored for it, for example a key imported with its private key
        /// or added by another client. Offers neither repair nor deletion.
        case external(reason: String)
        /// The comparison could not run (the wallet's recovery phrase could
        /// not be read, the derivation failed for another reason, or Rust
        /// cannot check the stored private key against the key), so it
        /// neither confirms nor rules out that the key belongs to this
        /// wallet. No repair, no deletion.
        case unverified(reason: String)
        /// The key's type (or an unreadable stored type) is one the
        /// wallet does not derive (Rust refuses it: BLS, ML-KEM, ECDSA
        /// P-384, ML-DSA-65 ECDSA P-384, a script hash), so the diagnostic
        /// can neither confirm nor rule out that the key belongs to this
        /// wallet. No repair, no deletion. The ECDSA, EdDSA and
        /// post-quantum signature types are derived by type and compared.
        case notSupported(reason: String)
    }

    var iconName: String {
        switch status {
        case .healthy: return "checkmark.circle.fill"
        case .needsRederive: return "exclamationmark.triangle.fill"
        case .slotMismatch: return "xmark.circle"
        case .storedKeyRefused: return "xmark.circle.fill"
        case .external: return "key.fill"
        case .unverified: return "exclamationmark.circle"
        case .notSupported: return "questionmark.circle.fill"
        }
    }

    var iconColor: Color {
        switch status {
        case .healthy: return .green
        case .needsRederive: return .orange
        case .slotMismatch: return .orange
        case .storedKeyRefused: return .red
        case .external: return .blue
        case .unverified: return .secondary
        case .notSupported: return .secondary
        }
    }

    var statusLabel: String {
        switch status {
        case .healthy: return "Healthy"
        case .needsRederive(let reason): return "Needs re-derive — \(reason)"
        case .slotMismatch(let reason): return "Not this wallet's key: \(reason)"
        case .storedKeyRefused(let reason, _): return "Stored private key is wrong: \(reason)"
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

    /// The wallet's slot does not hold this key, or the private key stored
    /// for it is not its own: a per-key diagnosis, counted on its own.
    var isMismatch: Bool {
        switch status {
        case .slotMismatch, .storedKeyRefused: true
        default: false
        }
    }

    /// Whether the sheet offers to delete this key's stored private key: Rust
    /// refused the stored copy, in a slot this wallet claimed.
    var offersStoredCopyDeletion: Bool {
        if case .storedKeyRefused(_, true) = status { true } else { false }
    }

    var purposeName: String {
        KeyPurpose(rawValue: purposeRaw)?.name ?? "Purpose \(purposeRaw)"
    }

    var securityLevelName: String {
        SecurityLevel(rawValue: securityLevelRaw)?.name ?? "Level \(securityLevelRaw)"
    }
}

/// Per-identity rollup. It drives one action only, re-deriving the keys the
/// wallet can restore: a key in `needsRederive` makes the identity need it.
/// No key status makes the whole identity a deletion candidate: a slot
/// mismatch or a refused stored copy is a diagnosis of that one key (shown in
/// its row, with the deletion of that key's stored copy where it applies),
/// and an `external`, `unverified` or `notSupported` key has nothing to
/// repair.
struct WalletIdentityKeyHealthReport: Identifiable {
    let id: Data  // identity id bytes
    let identityIdBase58: String
    let identityIndex: UInt32
    let keys: [WalletKeyHealth]
    let identityRow: PersistentIdentity

    enum Severity { case healthy, needsRederive }

    var severity: Severity {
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

/// The key health check. The derivations and Rust's match checks run off the
/// main actor over snapshots of the rows (`snapshots(of:walletId:)` then
/// `classify(_:walletIdHex:probes:)`); the reports are built back on the main
/// actor around the rows (`reports(identities:outcomes:)`).
enum WalletKeyHealthChecker {

    /// Whether this wallet claimed the key's slot: the row carries this
    /// wallet's derivation breadcrumb (its `walletId` and a derivation path).
    /// Registration and identity updates stamp the slot of an ECDSA or EdDSA
    /// key they added by its type; a post-quantum key has one only once Rust
    /// derived it there and found it is the key (discovery, loading).
    static func walletClaimedSlot(of row: PersistentPublicKey, walletId: Data) -> Bool {
        guard let rowWalletId = row.walletId, rowWalletId == walletId,
              let path = row.identityDerivationPath, !path.isEmpty
        else {
            return false
        }
        return true
    }

    /// The status of a key whose slot derivation answered `notFound` (the
    /// wallet derives another key of its type at the slot), from Rust's
    /// verdict on the private key stored on this device for it
    /// (`KeychainSigner.storedPrivateKeyMatch`) and whether this wallet
    /// claimed the slot. `description` says which key and slot.
    ///
    /// - `matches`: external, whatever the breadcrumb (a key the recovery
    ///   phrase cannot recreate, usable from its stored copy).
    /// - `cannotCheck`: not checked; nothing is offered.
    /// - `doesNotMatch`: the stored copy is wrong. Its deletion is offered
    ///   only when this wallet claimed the slot; otherwise it is reported and
    ///   kept.
    /// - `absent`: a claimed slot is a mismatch diagnosis with nothing to
    ///   offer; an unclaimed one is external.
    ///
    /// No outcome offers anything for the identity as a whole.
    static func statusForKeyNotDerivedAtItsSlot(
        storedCopy: KeychainSigner.StoredPrivateKeyMatch,
        walletClaimedSlot: Bool,
        description: String
    ) -> WalletKeyHealth.Status {
        switch storedCopy {
        case .matches:
            return .external(
                reason: "\(description); the private key stored on this device is the key's, "
                    + "so it is a key the recovery phrase cannot recreate"
            )
        case .cannotCheck:
            return .unverified(
                reason: "\(description); a private key is stored for it, but it can't be checked "
                    + "against the key"
            )
        case .doesNotMatch:
            return .storedKeyRefused(
                reason: walletClaimedSlot
                    ? "\(description); the private key stored for it on this device is not its "
                        + "private key"
                    : "\(description); the private key stored for it on this device is not its "
                        + "private key, and this wallet never claimed the slot, so the copy is kept",
                canDeleteStoredCopy: walletClaimedSlot
            )
        case .absent:
            if walletClaimedSlot {
                return .slotMismatch(
                    reason: "\(description), and no private key for it is stored on this device"
                )
            }
            return .external(
                reason: "\(description); this wallet never claimed the slot, so it is a key the "
                    + "recovery phrase cannot recreate (no private key for it is stored on this device)"
            )
        }
    }

    /// What the check reads of one key row, copied off the SwiftData row on
    /// the main actor so the derivation and the match check can run off it.
    struct KeySnapshot: Sendable {
        let keyId: UInt32
        let keyType: KeyType?
        /// The stored type as text, for a type this build cannot read.
        let keyTypeLabel: String
        let publicKeyData: Data
        let walletClaimedSlot: Bool
    }

    /// The keys of one identity, sorted by key id, and its identity index.
    struct IdentitySnapshot: Sendable {
        let identityIndex: UInt32
        let keys: [KeySnapshot]
    }

    /// The check's verdict for one key, in snapshot order.
    struct KeyOutcome: Sendable, Equatable {
        let status: WalletKeyHealth.Status
        let derivedPublicKeyHex: String
    }

    /// The calls the check makes: the wallet's typed, checked derive at a
    /// slot; Rust's verdict on the private key stored for a key; and the
    /// Keychain bytes at an account. Each is synchronous and safe off the
    /// main actor. `production(wallet:network:signer:)` wires the real ones;
    /// tests inject their own.
    struct Probes: Sendable {
        let deriveAtSlot: @Sendable (
            _ identityIndex: UInt32,
            _ keyId: UInt32,
            _ keyType: KeyType,
            _ expectedPublicKeyData: Data
        ) throws -> ManagedPlatformWallet.DerivedIdentityKey
        let storedPrivateKeyMatch: @Sendable (
            _ publicKey: Data,
            _ keyType: KeyType
        ) -> KeychainSigner.StoredPrivateKeyMatch
        let keychainBytes: @Sendable (_ account: String) -> Data?

        /// The wallet's derive, the signer's match check (which finds the
        /// stored copy as signing does), and the shared Keychain. The wallet
        /// and the signer are held by the closures for as long as the check
        /// runs; each derive keeps its own mnemonic resolver alive across
        /// its FFI call.
        @MainActor
        static func production(
            wallet: ManagedPlatformWallet,
            network: Network,
            signer: KeychainSigner
        ) -> Probes {
            let keychain = KeychainManager.shared
            return Probes(
                deriveAtSlot: { identityIndex, keyId, keyType, expected in
                    try wallet.deriveIdentityAuthKeyAtSlot(
                        identityIndex: identityIndex,
                        keyId: keyId,
                        keyType: keyType,
                        expectedPublicKeyData: expected,
                        network: network
                    )
                },
                storedPrivateKeyMatch: { publicKey, keyType in
                    signer.storedPrivateKeyMatch(publicKey: publicKey, keyType: keyType.rawValue)
                },
                keychainBytes: { account in
                    keychain.retrieveKeyData(identifier: account)
                }
            )
        }
    }

    /// Copies what the check reads off `identities`' rows. Main actor: the
    /// rows belong to the view's model context.
    @MainActor
    static func snapshots(of identities: [PersistentIdentity], walletId: Data) -> [IdentitySnapshot] {
        identities.map { identity in
            IdentitySnapshot(
                identityIndex: identity.identityIndex,
                keys: identity.publicKeys.sorted { $0.keyId < $1.keyId }.map { row in
                    KeySnapshot(
                        keyId: UInt32(bitPattern: row.keyId),
                        keyType: row.keyTypeEnum,
                        keyTypeLabel: row.keyTypeEnum?.name ?? "type \(row.keyType)",
                        publicKeyData: row.publicKeyData,
                        walletClaimedSlot: walletClaimedSlot(of: row, walletId: walletId)
                    )
                }
            )
        }
    }

    /// Derive each key's slot key from the wallet's mnemonic and classify it
    /// against the stored row and the private key stored on this device.
    /// Pure read; runs off the main actor (the derivations, and for an
    /// SLH-DSA key the match check, are slow). Returns one outcome per key,
    /// in snapshot order.
    static func classify(
        _ identities: [IdentitySnapshot],
        walletIdHex: String,
        probes: Probes
    ) -> [[KeyOutcome]] {
        identities.map { identity in
            identity.keys.map { key in
                classify(key, identityIndex: identity.identityIndex, walletIdHex: walletIdHex, probes: probes)
            }
        }
    }

    private static func classify(
        _ key: KeySnapshot,
        identityIndex: UInt32,
        walletIdHex: String,
        probes: Probes
    ) -> KeyOutcome {
        let label = key.keyTypeLabel
        // A stored type string this build cannot read names no type to derive.
        guard let keyType = key.keyType else {
            return KeyOutcome(
                status: .notSupported(
                    reason: "Key type \(label) can't be read, so it can't be compared with a derived key"
                ),
                derivedPublicKeyHex: ""
            )
        }
        // Rust derives the key of the stored key's type at the slot and hands
        // it back only when it is the stored key (its data is the row's,
        // whatever form the type stores: a compressed pubkey, a HASH160, a
        // post-quantum key or its hash). A type the wallet does not derive
        // (BLS, ML-KEM, a script hash) is refused, so the diagnostic can
        // neither confirm nor rule out that the key belongs to this wallet.
        let derived: ManagedPlatformWallet.DerivedIdentityKey
        do {
            derived = try probes.deriveAtSlot(identityIndex, key.keyId, keyType, key.publicKeyData)
        } catch PlatformWalletError.notFound {
            let storedHex = key.publicKeyData.toHexString()
            return KeyOutcome(
                status: statusForKeyNotDerivedAtItsSlot(
                    storedCopy: probes.storedPrivateKeyMatch(key.publicKeyData, keyType),
                    walletClaimedSlot: key.walletClaimedSlot,
                    description: "Stored \(storedHex.prefix(12))… isn't the \(label) key this wallet derives at (\(identityIndex), \(key.keyId))"
                ),
                derivedPublicKeyHex: ""
            )
        } catch PlatformWalletError.invalidParameter(let message, _) {
            return KeyOutcome(
                status: .notSupported(
                    reason: "The wallet does not derive \(label) keys, so this one can't be compared with a derived key: \(message)"
                ),
                derivedPublicKeyHex: ""
            )
        } catch {
            // The resolver could not read the recovery phrase, or the
            // derivation failed: nothing was compared.
            return KeyOutcome(
                status: .unverified(
                    reason: "The wallet could not derive the \(label) key to compare with: \(error.localizedDescription)"
                ),
                derivedPublicKeyHex: ""
            )
        }
        // The key is this wallet's → look up the keychain bytes at the
        // expected walletId-namespaced account.
        //
        // We intentionally DON'T fall back to the metadata-scan lookup
        // (`retrieveIdentityPrivateKey(publicKeyHex:)`) here: that path also
        // finds legacy (non-namespaced) entries, which would mask migration
        // debt. Reporting legacy-only keys as "needsRederive" surfaces them in
        // the sheet so the user can migrate them explicitly.
        let expectedAccount = namespacedKeychainAccount(
            walletIdHex: walletIdHex,
            derivationPath: derived.derivationPath
        )
        let status: WalletKeyHealth.Status
        if let kcBytes = probes.keychainBytes(expectedAccount) {
            status = kcBytes == derived.privateKeyData
                ? .healthy
                : .needsRederive(
                    reason: "Keychain bytes at \(expectedAccount.suffix(40)) don't match the derived private key"
                )
        } else {
            status = .needsRederive(
                reason: "No new-format Keychain entry (legacy-only entries don't count)"
            )
        }
        return KeyOutcome(status: status, derivedPublicKeyHex: derived.publicKeyHex)
    }

    /// The reports for `identities` from `outcomes`, which `classify` gave
    /// for `snapshots(of: identities, ...)`. Main actor: the reports hold the
    /// rows for the repair actions.
    @MainActor
    static func reports(
        identities: [PersistentIdentity],
        outcomes: [[KeyOutcome]]
    ) -> [WalletIdentityKeyHealthReport] {
        zip(identities, outcomes).map { identity, keyOutcomes in
            let rows = identity.publicKeys.sorted { $0.keyId < $1.keyId }
            let keys = zip(rows, keyOutcomes).map { row, outcome in
                WalletKeyHealth(
                    id: row.keyId,
                    keyId: UInt32(bitPattern: row.keyId),
                    purposeRaw: UInt8(row.purpose) ?? 0,
                    securityLevelRaw: UInt8(row.securityLevel) ?? 0,
                    storedPublicKeyHex: row.publicKeyData.toHexString(),
                    derivedPublicKeyHex: outcome.derivedPublicKeyHex,
                    status: outcome.status,
                    row: row
                )
            }
            return WalletIdentityKeyHealthReport(
                id: identity.identityId,
                identityIdBase58: identity.identityIdBase58,
                identityIndex: identity.identityIndex,
                keys: keys,
                identityRow: identity
            )
        }
    }

    /// What deleting `key`'s stored private key asks the signer for (the
    /// key's data and type), or `nil` when the check offered no deletion for
    /// it: only a key whose stored copy Rust refused, in a slot this wallet
    /// claimed. The signer
    /// (`KeychainSigner.deleteStoredPrivateKeyThatDoesNotMatch`) checks the
    /// copy with Rust again and deletes that one Keychain item only while it
    /// is still refused. Nothing else is touched: no row, no other key's
    /// stored copy, no key Rust could not check. Main actor: it reads the row.
    @MainActor
    static func storedCopyDeletion(for key: WalletKeyHealth) -> (publicKey: Data, keyType: UInt8)? {
        guard key.offersStoredCopyDeletion, let keyType = key.row.keyTypeEnum else {
            return nil
        }
        return (key.row.publicKeyData, keyType.rawValue)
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
}

// MARK: - View

/// Modal sheet that runs the health check on appear and renders the
/// per-identity / per-key result, with its repair actions: re-deriving the
/// keys the wallet restores, and deleting one key's stored private key where
/// Rust refused it in a slot this wallet claimed. It never offers to delete
/// an identity.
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

    @State private var reports: [WalletIdentityKeyHealthReport] = []
    @State private var isRunning = false
    @State private var actionMessage: String?
    @State private var errorMessage: String?
    @State private var pendingStoredCopyDelete: WalletKeyHealth?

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
                "Delete Stored Private Key",
                isPresented: Binding(
                    get: { pendingStoredCopyDelete != nil },
                    set: { if !$0 { pendingStoredCopyDelete = nil } }
                )
            ) {
                Button("Cancel", role: .cancel) { pendingStoredCopyDelete = nil }
                Button("Delete", role: .destructive) {
                    if let key = pendingStoredCopyDelete {
                        deleteStoredCopy(of: key)
                        pendingStoredCopyDelete = nil
                    }
                }
            } message: {
                if let key = pendingStoredCopyDelete {
                    Text(
                        "The private key stored on this device for key #\(key.keyId) is not that key's private key. "
                            + "Deleting it removes only this one stored copy from the Keychain. "
                            + "The identity, its other keys and their stored private keys, and the key on Platform are unaffected."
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
            let mismatchedKeys = reports.reduce(0) { $0 + $1.keys.filter(\.isMismatch).count }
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
            // Keys, not identities: a key that does not match is a diagnosis
            // of that key, never of its identity.
            HStack {
                Label("Keys that don't match", systemImage: "xmark.circle.fill")
                    .foregroundColor(.red)
                Spacer()
                Text("\(mismatchedKeys)").foregroundColor(.secondary)
            }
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
                    if key.offersStoredCopyDeletion {
                        Button(role: .destructive) {
                            pendingStoredCopyDelete = key
                        } label: {
                            Label("Delete this key's stored private key", systemImage: "trash")
                                .font(.caption)
                        }
                        .buttonStyle(.borderless)
                    }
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
        }
    }

    private func severityIcon(_ s: WalletIdentityKeyHealthReport.Severity) -> String {
        switch s {
        case .healthy: return "checkmark.circle.fill"
        case .needsRederive: return "exclamationmark.triangle.fill"
        }
    }

    private func severityColor(_ s: WalletIdentityKeyHealthReport.Severity) -> Color {
        switch s {
        case .healthy: return .green
        case .needsRederive: return .orange
        }
    }

    // MARK: Actions

    /// The signer the app signs with: it finds a key's stored private key as
    /// signing does, and asks Rust whether it is the key's.
    private func makeSigner() -> KeychainSigner {
        KeychainSigner(modelContainer: modelContext.container, network: network)
    }

    /// Runs the check: snapshots the rows here, derives and asks Rust off the
    /// main actor, and publishes the reports back here.
    @MainActor
    private func runCheck() async {
        isRunning = true
        defer { isRunning = false }
        actionMessage = nil
        errorMessage = nil
        let snapshots = WalletKeyHealthChecker.snapshots(of: identities, walletId: walletId)
        let probes = WalletKeyHealthChecker.Probes.production(
            wallet: wallet,
            network: network,
            signer: makeSigner()
        )
        let walletIdHex = walletId.toHexString()
        let outcomes = await Task.detached(priority: .userInitiated) {
            WalletKeyHealthChecker.classify(snapshots, walletIdHex: walletIdHex, probes: probes)
        }.value
        reports = WalletKeyHealthChecker.reports(identities: identities, outcomes: outcomes)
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

    /// Deletes `key`'s stored private key, off the main actor: the signer
    /// checks the stored copy with Rust again and deletes that one Keychain
    /// item only while Rust still refuses it. Then re-runs the check.
    private func deleteStoredCopy(of key: WalletKeyHealth) {
        guard let request = WalletKeyHealthChecker.storedCopyDeletion(for: key) else { return }
        let signer = makeSigner()
        let keyId = key.keyId
        Task { @MainActor in
            let deleted = await Task.detached(priority: .userInitiated) {
                signer.deleteStoredPrivateKeyThatDoesNotMatch(
                    publicKey: request.publicKey,
                    keyType: request.keyType
                )
            }.value
            await runCheck()
            if deleted {
                actionMessage = "Deleted the stored private key of key #\(keyId)"
            } else {
                errorMessage = "Kept the stored private key of key #\(keyId): it is no longer one Rust refuses, "
                    + "or the Keychain did not delete it"
            }
        }
    }
}
