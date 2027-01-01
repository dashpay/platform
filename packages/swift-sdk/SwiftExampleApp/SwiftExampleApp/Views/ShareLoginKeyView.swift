import SwiftData
import SwiftDashSDK
import SwiftUI

/// Hand a browser a bounded login key over Bluetooth LE.
///
/// The user picks how long the key lives and how many credits it may
/// spend, the phone advertises the `BrowserLoginKeyProtocol` service,
/// and once a browser writes its request the user compares the pairing
/// code on both screens and confirms. The phone then:
///
///   1. draws a random login key and derives the AUTHENTICATION key
///      the browser will use from it (`HKDF(loginKey, identityId, "auth")`),
///   2. registers the `ECDSA_SECP256K1` key `authPub` as a HIGH key
///      carrying the chosen `totalBudget` and `expiresAt` through
///      `wallet.updateIdentity(addPublicKeys:externalKeyIds:)`, signed
///      by the identity's MASTER key from the Keychain and, to prove who
///      holds it, by the new key itself,
///   3. encrypts the login key to the browser's ephemeral public key
///      and exposes it on the response characteristic.
///
/// The login key is never stored on the phone: it exists only in this
/// view's memory until the response is served, and the identity key it
/// controls can only sign Batch transitions within its budget until it
/// expires. The new key's private key is lent to the signer in memory
/// for the one update (`KeychainSigner.withAdditionalSigningKeys`) and
/// zeroed when the update ends, however it ends; it is never written to
/// the Keychain.
///
/// The app keeps a shared login key within the bounds the network sets
/// for a temporary key, which Rust reports
/// (`wallet.temporaryClassicalKeyBounds()`): only lifetimes and spend
/// limits within them are offered, and sharing does not start until they
/// are read. This is the app's own caution for a key handed to another
/// device. The network does not hold an `ECDSA_SECP256K1` key to those
/// bounds.
struct ShareLoginKeyView: View {
    let identity: PersistentIdentity

    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    @StateObject private var peripheral = BrowserLoginPeripheral(localName: "Dash Wallet")

    enum Phase: Equatable {
        case configuring
        case advertising
        case awaitingConfirmation
        case registering
        case delivered
        case failed(String)
    }

    /// How long the browser's key stays valid.
    enum Lifetime: String, CaseIterable, Identifiable {
        case oneHour = "1 hour"
        case oneDay = "24 hours"
        case oneWeek = "7 days"
        case oneMonth = "30 days"

        var id: String { rawValue }

        var seconds: TimeInterval {
            switch self {
            case .oneHour: return 3_600
            case .oneDay: return 86_400
            case .oneWeek: return 7 * 86_400
            case .oneMonth: return 30 * 86_400
            }
        }

        var milliseconds: UInt64 { UInt64(seconds) * 1000 }
    }

    /// How many credits the browser's key may spend in total.
    enum Budget: String, CaseIterable, Identifiable {
        case milliDash = "0.001 DASH"
        case centiDash = "0.01 DASH"
        case deciDash = "0.1 DASH"
        case oneDash = "1 DASH"

        var id: String { rawValue }

        /// 1 DASH = 100 000 000 duffs = 100 000 000 000 credits.
        var credits: UInt64 {
            switch self {
            case .milliDash: return 100_000_000
            case .centiDash: return 1_000_000_000
            case .deciDash: return 10_000_000_000
            case .oneDash: return 100_000_000_000
            }
        }
    }

    /// The terms on offer, once Rust's bounds are read.
    enum TermsLoad: Equatable {
        case loading
        case loaded(LoginKeyTermOptions, boundsSentence: String?)
        case failed(String)
    }

    @State private var phase: Phase = .configuring
    @State private var termsLoad: TermsLoad = .loading
    @State private var lifetime: Lifetime = .oneDay
    @State private var budget: Budget = .centiDash
    @State private var request: BrowserLoginKeyProtocol.BrowserLoginRequest?
    @State private var registeredKeyId: UInt32?

    var body: some View {
        Form {
            Section("Identity") {
                LabeledContent("Identity", value: identity.alias ?? identity.dpnsName ?? shortId(identity.identityId))
                LabeledContent("Balance", value: identity.formattedBalance)
            }

            limitsSection

            Section("Bluetooth") {
                switch phase {
                case .configuring:
                    configuringRows
                case .advertising:
                    HStack {
                        ProgressView()
                        Text(radioText)
                    }
                    Text("In the browser, choose “Sign in with phone” and pick “Dash Wallet” from the Bluetooth list.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                case .awaitingConfirmation:
                    if let request {
                        LabeledContent("App", value: request.label)
                        LabeledContent("Contract", value: shortId(request.contractId))
                        LabeledContent("Network", value: String(describing: request.network.network))
                        VStack(alignment: .leading, spacing: 8) {
                            Text("Pairing code")
                                .font(.caption)
                                .foregroundColor(.secondary)
                            Text(request.pairingCode)
                                .font(.system(.largeTitle, design: .monospaced))
                                .fontWeight(.bold)
                            Text("Only confirm if the browser shows the same six digits.")
                                .font(.caption)
                                .foregroundColor(.secondary)
                        }
                        Button {
                            Task { await confirmAndRegister() }
                        } label: {
                            Label("Share a \(lifetime.rawValue) key limited to \(budget.rawValue)", systemImage: "checkmark.shield")
                        }
                        Button(role: .destructive) {
                            reject()
                        } label: {
                            Label("Decline", systemImage: "xmark")
                        }
                    }
                case .registering:
                    HStack {
                        ProgressView()
                        Text("Registering the key on Platform…")
                    }
                case .delivered:
                    Label("Login key delivered", systemImage: "checkmark.circle.fill")
                        .foregroundColor(.green)
                    if let registeredKeyId {
                        LabeledContent("Key id", value: "\(registeredKeyId)")
                    }
                    Text("The browser can now sign in. You can disable the key early from the key list.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Button("Done") { dismiss() }
                case .failed(let message):
                    Label(message, systemImage: "exclamationmark.triangle")
                        .foregroundColor(.red)
                    Button("Try again") {
                        request = nil
                        phase = .configuring
                        peripheral.stop()
                    }
                }
            }

            if let error = peripheral.lastError {
                Section {
                    Text(error).foregroundColor(.red)
                }
            }
        }
        .navigationTitle("Share Login Key")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear {
            peripheral.onRequest = { bytes in handle(requestBytes: bytes) }
        }
        .task { await loadTerms() }
        .onDisappear {
            peripheral.stop()
        }
    }

    // MARK: - Sections

    private var offeredTerms: LoginKeyTermOptions? {
        if case .loaded(let options, _) = termsLoad { return options }
        return nil
    }

    private var limitsSection: some View {
        Section {
            if let offeredTerms {
                Picker("Valid for", selection: $lifetime) {
                    ForEach(offeredTerms.lifetimes) { Text($0.rawValue).tag($0) }
                }
                .accessibilityIdentifier("shareLoginKey.lifetime")
                Picker("Spend limit", selection: $budget) {
                    ForEach(offeredTerms.budgets) { Text($0.rawValue).tag($0) }
                }
                .accessibilityIdentifier("shareLoginKey.budget")
            } else {
                termsLoadRows
            }
        } header: {
            Text("Limits")
        } footer: {
            Text(limitsFooter)
                .accessibilityIdentifier("shareLoginKey.limitsFooter")
        }
        .disabled(phase != .configuring)
    }

    /// What the Limits section shows until the bounds are read.
    @ViewBuilder
    private var termsLoadRows: some View {
        if case .failed(let message) = termsLoad {
            Label(
                "Could not read this network's bounds for a temporary key: \(message)",
                systemImage: "exclamationmark.triangle"
            )
            .foregroundColor(.red)
            .accessibilityIdentifier("shareLoginKey.boundsError")
            Button("Try again") {
                Task { await loadTerms() }
            }
            .accessibilityIdentifier("shareLoginKey.boundsRetry")
        } else {
            HStack {
                ProgressView()
                Text("Reading this network's bounds…")
            }
            .accessibilityIdentifier("shareLoginKey.boundsLoading")
        }
    }

    private var limitsFooter: String {
        var text = "The browser gets its own authentication key. Platform refuses anything it signs after "
            + "the key expires or once it has spent its limit, and the key can never change your identity's keys."
        if case .loaded(_, let sentence?) = termsLoad {
            text += " This app keeps a shared login key within the bounds the network sets for a "
                + "temporary key. \(sentence)"
        }
        return text
    }

    @ViewBuilder
    private var configuringRows: some View {
        Button {
            startAdvertising()
        } label: {
            Label("Start sharing", systemImage: "antenna.radiowaves.left.and.right")
        }
        .disabled(!canStart)
        .accessibilityIdentifier("shareLoginKey.start")
        if !hasLoadedWallet {
            Text("This identity's wallet is not loaded, so the phone cannot sign the key registration.")
                .font(.caption)
                .foregroundColor(.secondary)
        } else if !hasMasterKey {
            Text("This identity has no MASTER key on the phone, so it cannot add keys.")
                .font(.caption)
                .foregroundColor(.secondary)
        } else if let offeredTerms, offeredTerms.isEmpty {
            Text("None of this app's lifetimes and spend limits is within this network's bounds for a temporary key.")
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("shareLoginKey.noTerms")
        }
    }

    // MARK: - Derived state

    /// Sharing starts only once the bounds are read and a lifetime and a
    /// limit within them are on offer.
    private var canStart: Bool {
        guard hasLoadedWallet, hasMasterKey, let offeredTerms else { return false }
        return !offeredTerms.isEmpty
    }

    private var hasLoadedWallet: Bool {
        guard let walletId = identity.wallet?.walletId else { return false }
        return walletManager.wallet(for: walletId) != nil
    }

    private var hasMasterKey: Bool {
        identity.identityPublicKeys.contains {
            $0.purpose == .authentication && $0.securityLevel == .master && $0.disabledAt == nil
        }
    }

    private var radioText: String {
        switch peripheral.radioState {
        case .advertising: return "Waiting for a browser…"
        case .poweredOn: return "Publishing the service…"
        case .poweredOff: return "Bluetooth is off."
        case .unauthorized: return "Bluetooth permission was denied."
        case .unsupported: return "This device has no Bluetooth LE."
        case .unknown: return "Starting Bluetooth…"
        }
    }

    private func shortId(_ id: Data) -> String {
        let base58 = id.toBase58String()
        guard base58.count > 12 else { return base58 }
        return "\(base58.prefix(6))…\(base58.suffix(6))"
    }

    // MARK: - Flow

    /// Reads the bounds Rust reports for a temporary classical key and keeps
    /// the picked lifetime and limit among what is offered within them. The
    /// app applies them to the login key by its own choice.
    @MainActor
    private func loadTerms() async {
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            termsLoad = .failed("Wallet not loaded in the wallet manager.")
            return
        }
        termsLoad = .loading
        do {
            let bounds = try await wallet.temporaryClassicalKeyBounds()
            let options = LoginKeyTermOptions(bounds)
            if let offered = options.lifetime(preferring: lifetime) { lifetime = offered }
            if let offered = options.budget(preferring: budget) { budget = offered }
            termsLoad = .loaded(options, boundsSentence: TemporaryKeyBoundsText.sentence(bounds))
        } catch {
            termsLoad = .failed(PlatformRefusalText.describe(error))
        }
    }

    private func startAdvertising() {
        guard canStart else { return }
        phase = .advertising
        peripheral.start()
    }

    private func handle(requestBytes: Data) {
        guard phase == .advertising else { return }
        do {
            let parsed = try BrowserLoginKeyProtocol.BrowserLoginRequest.parse(requestBytes)
            guard parsed.network.network == identity.network else {
                peripheral.setStatus(.failed)
                phase = .failed("The browser asked for \(parsed.network.network) but this identity lives on \(identity.network).")
                return
            }
            request = parsed
            phase = .awaitingConfirmation
            peripheral.setStatus(.awaitingConfirmation)
        } catch {
            peripheral.setStatus(.failed)
            phase = .failed(error.localizedDescription)
        }
    }

    private func reject() {
        peripheral.setStatus(.rejected)
        request = nil
        phase = .configuring
        peripheral.stop()
    }

    @MainActor
    private func confirmAndRegister() async {
        guard let request else { return }
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            fail("Wallet not loaded in the wallet manager.")
            return
        }

        phase = .registering
        peripheral.setStatus(.registering)

        var loginKey = Data()
        var walletEphemeralPrivateKey = Data()
        defer {
            loginKey.resetBytes(in: 0..<loginKey.count)
            walletEphemeralPrivateKey.resetBytes(in: 0..<walletEphemeralPrivateKey.count)
        }

        do {
            loginKey = try BrowserLoginKeyProtocol.generateLoginKey()
            var authPrivateKey = try BrowserLoginKeyProtocol.deriveAuthPrivateKey(
                loginKey: loginKey,
                identityId: identity.identityId
            )
            defer { authPrivateKey.resetBytes(in: 0..<authPrivateKey.count) }
            let authPublicKey = try Secp256k1Primitives.compressedPublicKey(privateKey: authPrivateKey)

            let expiresAt = UInt64((Date().timeIntervalSince1970 + lifetime.seconds) * 1000)
            let keyId = (identity.identityPublicKeys.map { $0.id }.max() ?? 0) + 1
            let newKey = ManagedPlatformWallet.IdentityPubkey(
                keyId: keyId,
                keyType: .ecdsaSecp256k1,
                purpose: .authentication,
                securityLevel: .high,
                pubkeyBytes: authPublicKey,
                totalBudget: budget.credits,
                expiresAt: expiresAt
            )

            let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
            // A key of a signing type signs the update that adds it. The
            // signer holds the browser's private key in memory for this
            // call only and zeroes it when the scope ends, on every
            // outcome; nothing is written to the Keychain.
            try await signer.withAdditionalSigningKeys(
                [(publicKey: authPublicKey, privateKey: authPrivateKey)]
            ) {
                try await wallet.updateIdentity(
                    identityId: identity.identityId,
                    addPublicKeys: [newKey],
                    // The browser's key: this wallet does not derive it.
                    externalKeyIds: [keyId],
                    signer: signer
                )
            }
            _ = signer  // keepalive: see KeychainSigner lifetime contract.

            let ephemeral = try BrowserLoginKeyProtocol.generateEphemeralKeyPair()
            walletEphemeralPrivateKey = ephemeral.privateKey
            let encryptedPayload = try BrowserLoginKeyProtocol.seal(
                loginKey: loginKey,
                walletEphemeralPrivateKey: walletEphemeralPrivateKey,
                appEphemeralPublicKey: request.appEphemeralPublicKey
            )
            let response = BrowserLoginKeyProtocol.BrowserLoginResponse(
                identityId: identity.identityId,
                walletEphemeralPublicKey: ephemeral.publicKey,
                encryptedPayload: encryptedPayload,
                keyId: keyId,
                expiresAt: expiresAt,
                totalBudget: budget.credits
            )
            peripheral.deliver(response: response.serialized())
            registeredKeyId = keyId
            phase = .delivered

            if let sdk = appState.sdk {
                try? await IdentityKeyRefresher.refreshBalanceAndKeys(
                    identity: identity,
                    wallet: identity.wallet.flatMap { walletManager.wallet(for: $0.walletId) },
                    sdk: sdk,
                    modelContext: modelContext
                )
            }
        } catch {
            fail(PlatformRefusalText.describe(error))
        }
    }

    private func fail(_ message: String) {
        peripheral.setStatus(.failed)
        phase = .failed(message)
    }
}
