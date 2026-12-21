import SwiftDashSDK
import SwiftUI

struct KeysListView: View {
  struct IdentifiableInt: Identifiable { let id: Int }
  let identity: PersistentIdentity
  @Environment(\.modelContext) private var modelContext
  @EnvironmentObject var appState: AppState
  @EnvironmentObject var walletManager: PlatformWalletManager
  @State private var showingPrivateKey: IdentifiableInt? = nil
  @State private var copiedKeyId: Int? = nil
  /// Drives the Add-Key sheet. Bool flag rather than presentation
  /// state because the sheet's content is parameter-free — the
  /// view binds to the surrounding `identity` directly.
  @State private var showingAddKey = false
  /// The key the user swiped to disable, pending confirmation. Drives
  /// a value-based `.confirmationDialog`. The canonical disable home is
  /// `KeyDetailView`; this swipe action is a shortcut that also reaches
  /// keys whose row taps into `PrivateKeyView` instead of the detail.
  @State private var pendingDisableKey: IdentityPublicKey?
  @State private var isDisabling = false
  @State private var disableError: String?
  /// The wallet's verdict for disabling each enabled key alone, refreshed
  /// whenever the key set or the wallet's presence changes. Absent while
  /// loading.
  @State private var ruleVerdicts: [UInt32: KeyDisableGate.RuleVerdict] = [:]
  /// What Platform says is left of each budgeted key, fetched once for the
  /// whole list. Absent while loading or when the query failed.
  @State private var remainingBudgets: [UInt32: (forTotal: UInt64, remaining: UInt64?)] = [:]
  /// The key the user swiped to raise the limits of. Leading edge, away
  /// from Disable; the same sheet `KeyDetailView` opens, reachable here
  /// for keys whose row taps into `PrivateKeyView`.
  @State private var limitsKey: IdentifiableInt?

  private var publicKeys: [IdentityPublicKey] {
    identity.identityPublicKeys
  }

  /// The loaded wallet this identity belongs to, if any.
  private var identityWallet: ManagedPlatformWallet? {
    (identity.wallet?.walletId).flatMap { walletManager.wallet(for: $0) }
  }

  /// Changes whenever a key is added or disabled or the wallet finishes
  /// loading, so the verdicts are re-asked.
  private var ruleVerdictInputs: [String] {
    publicKeys.map { "\($0.id):\(String(describing: $0.disabledAt))" }
      + ["walletLoaded:\(identityWallet != nil)"]
  }

  private func ruleVerdict(for publicKey: IdentityPublicKey) -> KeyDisableGate.RuleVerdict {
    ruleVerdicts[publicKey.id]
      ?? .unavailable(reason: "Checking whether this key may be disabled…")
  }

  private var privateKeysAvailableCount: Int {
    publicKeys.filter { publicKey in
      hasPrivateKey(for: publicKey)
    }.count
  }

  var body: some View {
    List {
      // Public Keys Section
      Section("Public Keys") {
        ForEach(publicKeys.sorted(by: { $0.id < $1.id }), id: \.id) { publicKey in
          if hasPrivateKey(for: publicKey) {
            // For keys with private keys, use a button instead of NavigationLink
            Button(action: {
              print("🔑 View Private button pressed for key \(publicKey.id)")
              showingPrivateKey = IdentifiableInt(id: Int(publicKey.id))
            }) {
              KeyRowView(
                publicKey: publicKey,
                privateKeyAvailable: true,
                remainingBudget: remainingBudget(for: publicKey)
              )
            }
            .foregroundColor(.primary)
            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
              disableSwipeButton(for: publicKey)
            }
            .swipeActions(edge: .leading, allowsFullSwipe: false) {
              updateLimitsSwipeButton(for: publicKey)
            }
          } else {
            // For keys without private keys, use NavigationLink
            NavigationLink(destination: KeyDetailView(identity: identity, publicKey: publicKey)) {
              KeyRowView(
                publicKey: publicKey,
                privateKeyAvailable: false,
                remainingBudget: remainingBudget(for: publicKey)
              )
            }
            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
              disableSwipeButton(for: publicKey)
            }
            .swipeActions(edge: .leading, allowsFullSwipe: false) {
              updateLimitsSwipeButton(for: publicKey)
            }
          }
        }
      }

      // Summary Section
      Section("Key Summary") {
        HStack {
          Label("Total Public Keys", systemImage: "key")
          Spacer()
          Text("\(publicKeys.count)")
            .foregroundColor(.secondary)
        }

        HStack {
          Label("Private Keys Available", systemImage: "key.fill")
          Spacer()
          Text("\(privateKeysAvailableCount)")
            .foregroundColor(.green)
        }

        if identity.votingPrivateKeyIdentifier != nil {
          HStack {
            Label("Voting Key", systemImage: "hand.raised.fill")
            Spacer()
            Text("Available")
              .foregroundColor(.green)
          }
        }

        if identity.ownerPrivateKeyIdentifier != nil {
          HStack {
            Label("Owner Key", systemImage: "person.badge.key.fill")
            Spacer()
            Text("Available")
              .foregroundColor(.green)
          }
        }
      }
    }
    .navigationTitle("Identity Keys")
    // Keyed on each budgeted key's total too: a raise makes the old
    // readings wrong, so they are read again.
    .task(id: publicKeys.compactMap { key in key.totalBudget.map { "\(key.id):\($0)" } }) {
      await loadRemainingBudgets()
    }
    .task(id: ruleVerdictInputs) {
      var verdicts: [UInt32: KeyDisableGate.RuleVerdict] = [:]
      for publicKey in publicKeys where publicKey.disabledAt == nil {
        verdicts[publicKey.id] = await KeyDisableGate.ruleVerdict(
          wallet: identityWallet,
          identityId: identity.identityId,
          keyId: publicKey.id
        )
      }
      // A newer key set or wallet superseded this check; don't let its answer
      // clobber the fresher one.
      guard !Task.isCancelled else { return }
      ruleVerdicts = verdicts
    }
    .navigationBarTitleDisplayMode(.inline)
    .toolbar {
      ToolbarItem(placement: .navigationBarTrailing) {
        Button {
          showingAddKey = true
        } label: {
          Label("Add Key", systemImage: "plus")
        }
        .accessibilityLabel("Add Identity Key")
      }
    }
    .sheet(isPresented: $showingAddKey) {
      AddIdentityKeyView(identity: identity)
    }
    .sheet(item: $limitsKey) { selected in
      if let key = publicKeys.first(where: { $0.id == UInt32(selected.id) }) {
        // No reload from here: the remaining-budget task is keyed on each
        // key's total, so the raised total that reaches the row starts it.
        UpdateKeyLimitsView(identity: identity, publicKey: key)
      }
    }
    .sheet(item: $showingPrivateKey) { keyId in
      PrivateKeyView(
        identity: identity,
        keyId: UInt32(keyId.id),
        onCopy: { keyId in
          copiedKeyId = keyId
          DispatchQueue.main.asyncAfter(deadline: .now() + 2) {
            copiedKeyId = nil
          }
        }
      )
    }
    .overlay(alignment: .bottom) {
      if let copiedId = copiedKeyId {
        CopiedToast(message: "Private key #\(copiedId) copied")
          .transition(.move(edge: .bottom).combined(with: .opacity))
      }
    }
    .confirmationDialog(
      pendingDisableKey.map { "Disable Key #\($0.id)?" } ?? "Disable Key?",
      isPresented: Binding(
        get: { pendingDisableKey != nil },
        set: { if !$0 { pendingDisableKey = nil } }
      ),
      titleVisibility: .visible
    ) {
      if let key = pendingDisableKey {
        Button("Disable Key", role: .destructive) {
          Task { await disableKey(key) }
        }
      }
      Button("Cancel", role: .cancel) { pendingDisableKey = nil }
    } message: {
      if let key = pendingDisableKey {
        Text("This permanently and irreversibly disables key #\(key.id) on-chain. It can never be re-enabled — you would have to add a new key instead.")
      }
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

  /// Trailing-edge swipe button for a row. Only shown for keys that
  /// pass the disable gate; already-disabled or gate-failing keys get
  /// no swipe action (the full reason is surfaced in `KeyDetailView`).
  @ViewBuilder
  private func disableSwipeButton(for publicKey: IdentityPublicKey) -> some View {
    if case .allowed = KeyDisableGate.evaluate(
      target: publicKey,
      ruleVerdict: ruleVerdict(for: publicKey)
    ) {
      Button(role: .destructive) {
        pendingDisableKey = publicKey
      } label: {
        Label("Disable", systemImage: "xmark.circle")
      }
      .disabled(isDisabling)
    }
  }

  /// Leading-edge swipe button opening `UpdateKeyLimitsView`, on keys that
  /// carry limits. Whether they can be raised is Rust's answer, shown in
  /// the sheet.
  @ViewBuilder
  private func updateLimitsSwipeButton(for publicKey: IdentityPublicKey) -> some View {
    if publicKey.hasLimits {
      Button {
        limitsKey = IdentifiableInt(id: Int(publicKey.id))
      } label: {
        Label("Limits", systemImage: "arrow.up.circle")
      }
      .tint(.blue)
      .accessibilityIdentifier("keyLimits.update.swipe.\(publicKey.id)")
    }
  }

  /// Submit an `IdentityUpdate` disabling `publicKey`, mirroring
  /// `KeyDetailView.disableKey()` / `AddIdentityKeyView.submit()`: same
  /// wallet + signer resolution, same `_ = signer` keepalive, same
  /// post-submit key refresh so the disabled badge appears.
  @MainActor
  private func disableKey(_ publicKey: IdentityPublicKey) async {
    pendingDisableKey = nil

    // Re-check the gate at submit time, with a fresh verdict — the key
    // set could have changed since the swipe (background sync, a sibling
    // disable).
    let verdict = await KeyDisableGate.ruleVerdict(
      wallet: identityWallet,
      identityId: identity.identityId,
      keyId: publicKey.id
    )
    ruleVerdicts[publicKey.id] = verdict
    switch KeyDisableGate.evaluate(target: publicKey, ruleVerdict: verdict) {
    case .allowed:
      break
    case .alreadyDisabled:
      return
    case .forbidden(let reason):
      disableError = reason
      return
    }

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
    defer { isDisabling = false }

    do {
      let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
      try await wallet.updateIdentity(
        identityId: identity.identityId,
        addPublicKeys: [],
        disablePublicKeyIds: [publicKey.id],
        signer: signer
      )
      _ = signer  // keepalive: see KeychainSigner lifetime contract.

      try? await IdentityKeyRefresher.refreshBalanceAndKeys(
        identity: identity,
        wallet: identity.wallet.flatMap { walletManager.wallet(for: $0.walletId) },
        sdk: sdk,
        modelContext: modelContext
      )
    } catch {
      disableError = error.localizedDescription
    }
  }

  /// One remaining-budgets query for every key that carries a budget.
  @MainActor
  private func loadRemainingBudgets() async {
    // The total each budgeted key shows now; each reading is stored with
    // it and shown only while the row still shows that total.
    let totals = Dictionary(
      publicKeys.compactMap { key in key.totalBudget.map { (key.id, $0) } },
      uniquingKeysWith: { first, _ in first }
    )
    guard !totals.isEmpty, let sdk = appState.sdk else {
      remainingBudgets = [:]
      return
    }
    // Drop the previous reading first: after a raise it no longer matches
    // the totals on the rows, and a failed read must not leave it in place.
    remainingBudgets = [:]
    do {
      let budgets = try await sdk.fetchKeysRemainingBudgets(
        identityId: identity.identityIdBase58,
        keyIds: Array(totals.keys)
      )
      // A newer load (the totals changed) replaced this one: do not publish.
      guard !Task.isCancelled else { return }
      var readings: [UInt32: (forTotal: UInt64, remaining: UInt64?)] = [:]
      for (keyId, total) in totals {
        if let remaining = budgets[keyId] {
          readings[keyId] = (forTotal: total, remaining: remaining)
        }
      }
      remainingBudgets = readings
    } catch {
      print("🔑 KeysListView: remaining budgets unavailable: \(error.localizedDescription)")
    }
  }

  /// What is left of `publicKey`'s budget, only when it was read for the
  /// total the row shows. Platform's answer may lag a block behind that
  /// total, so the row shows it as reported and derives nothing from it.
  private func remainingBudget(for publicKey: IdentityPublicKey) -> UInt64? {
    guard let total = publicKey.totalBudget,
          let reading = remainingBudgets[publicKey.id],
          reading.forTotal == total else { return nil }
    return reading.remaining
  }

  private func hasPrivateKey(for publicKey: IdentityPublicKey) -> Bool {
    // Two private-key storage schemes coexist on the device. The
    // legacy scheme is keyed by `(identityId, keyIndex)`; the new
    // wallet-derived scheme is keyed by `identity_privkey.<derivation
    // path>` with the public-key hex carried in metadata. Wallet-
    // derived keys (the modern flow) only show up under the second
    // scheme — checking only the first produces a confusing "we
    // definitely have them but the UI says we don't" diagnostic
    // mismatch.
    let km = KeychainManager.shared
    if km.hasPrivateKey(identityId: identity.identityId, keyIndex: Int32(bitPattern: publicKey.id)) {
      return true
    }
    let publicKeyHex = publicKey.data.toHexString()
    return km.hasIdentityPrivateKey(publicKeyHex: publicKeyHex)
  }
}

struct KeyRowView: View {
  let publicKey: IdentityPublicKey
  let privateKeyAvailable: Bool
  /// What Platform says is left of the key's budget, when known.
  var remainingBudget: UInt64? = nil

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      // Key Header
      HStack {
        VStack(alignment: .leading, spacing: 2) {
          Text("Key #\(publicKey.id)")
            .font(.headline)
          Text(publicKey.purpose.name)
            .font(.caption)
            .foregroundColor(.secondary)
        }

        Spacer()

        VStack(alignment: .trailing, spacing: 2) {
          SecurityLevelBadge(level: publicKey.securityLevel)
          if privateKeyAvailable {
            Label("View Private", systemImage: "eye.fill")
              .font(.caption2)
              .foregroundColor(.blue)
          }
        }
      }

      // Key Type and Properties
      HStack(spacing: 12) {
        Label(publicKey.keyType.name, systemImage: "signature")
          .font(.caption2)

        if publicKey.readOnly {
          Label("Read Only", systemImage: "lock.fill")
            .font(.caption2)
            .foregroundColor(.orange)
        }

        if publicKey.disabledAt != nil {
          Label("Disabled", systemImage: "xmark.circle.fill")
            .font(.caption2)
            .foregroundColor(.red)
        }
      }

      // Limits and bounds (protocol 14)
      if publicKey.hasLimits || publicKey.contractBounds != nil {
        VStack(alignment: .leading, spacing: 2) {
          if let totalBudget = publicKey.totalBudget {
            Label(
              KeyLimitsFormatting.budget(total: totalBudget, remaining: remainingBudget),
              systemImage: "creditcard"
            )
            .font(.caption2)
            .foregroundColor(remainingBudget == 0 ? .red : .secondary)
          }
          if let expiresAt = publicKey.expiresAt {
            let expired = KeyLimitsFormatting.isExpired(expiresAt: expiresAt, now: Date())
            Label(
              KeyLimitsFormatting.expiryRelative(expiresAt, now: Date()),
              systemImage: expired ? "clock.badge.xmark" : "clock"
            )
            .font(.caption2)
            .foregroundColor(expired ? .red : .secondary)
          }
          if let bounds = publicKey.contractBounds {
            Label(KeyLimitsFormatting.bounds(bounds), systemImage: "doc.text")
              .font(.caption2)
              .foregroundColor(.secondary)
          }
        }
      }

      // Public Key Data
      VStack(alignment: .leading, spacing: 4) {
        Text("Public Key:")
          .font(.caption2)
          .fontWeight(.medium)
        Text(publicKey.data.toHexString())
          .font(.system(.caption2, design: .monospaced))
          .lineLimit(2)
          .truncationMode(.middle)
          .foregroundColor(.secondary)
      }
      .padding(.top, 4)
    }
    .padding(.vertical, 4)
  }
}

struct PrivateKeyView: View {
  let identity: PersistentIdentity
  let keyId: UInt32
  let onCopy: (Int) -> Void
  @Environment(\.dismiss) var dismiss
  @Environment(\.modelContext) private var modelContext
  @EnvironmentObject var appState: AppState
  @State private var showingPrivateKey = false
  @State private var showForgetKeyAlert = false
  /// Why forgetting the private key failed (for example a locked Keychain).
  @State private var forgetError: String?

  var body: some View {
    NavigationView {
      VStack(spacing: 20) {
        // Warning
        VStack(spacing: 12) {
          Image(systemName: "exclamationmark.triangle.fill")
            .font(.largeTitle)
            .foregroundColor(.orange)

          Text("Private Key Warning")
            .font(.headline)

          Text("Never share your private key with anyone. Anyone with access to this key can control your identity and spend your funds.")
            .multilineTextAlignment(.center)
            .font(.caption)
            .foregroundColor(.secondary)
        }
        .padding()
        .background(Color.orange.opacity(0.1))
        .cornerRadius(12)

        // Key Info
        VStack(alignment: .leading, spacing: 8) {
          HStack {
            Text("Key ID:")
            Spacer()
            Text("#\(keyId)")
              .fontWeight(.medium)
          }

          if let publicKey = identity.identityPublicKeys.first(where: { $0.id == keyId }) {
            HStack {
              Text("Purpose:")
              Spacer()
              Text(publicKey.purpose.name)
                .fontWeight(.medium)
            }

            HStack {
              Text("Type:")
              Spacer()
              Text(publicKey.keyType.name)
                .fontWeight(.medium)
            }
          }
        }
        .padding()
        .background(Color.gray.opacity(0.1))
        .cornerRadius(12)

        // Public Key — always visible, doesn't require the
        // "reveal" gate the private key hides behind. Helps the
        // user confirm which key the private bytes pair with
        // (e.g. when copying both into another tool that asks for
        // both halves).
        if let publicKey = identity.identityPublicKeys.first(where: { $0.id == keyId }) {
          VStack(alignment: .leading, spacing: 8) {
            Text("Public Key (Hex):")
              .font(.caption)
              .fontWeight(.medium)

            Text(publicKey.data.toHexString())
              .font(.system(.caption, design: .monospaced))
              .padding()
              .frame(maxWidth: .infinity, alignment: .leading)
              .background(Color.black.opacity(0.05))
              .cornerRadius(8)
              .textSelection(.enabled)
              .fixedSize(horizontal: false, vertical: true)

            Button(action: {
              UIPasteboard.general.string = publicKey.data.toHexString()
              onCopy(Int(keyId))
            }) {
              Label("Copy Public Key", systemImage: "doc.on.doc")
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.bordered)
          }
          .padding()
          .background(Color.gray.opacity(0.1))
          .cornerRadius(12)
        }

        // Private Key Display
        if showingPrivateKey {
          if let privateKeyData = getPrivateKey(for: keyId),
             let publicKey = identity.identityPublicKeys.first(where: { $0.id == keyId }) {
            VStack(alignment: .leading, spacing: 16) {
              // Hex Format
              VStack(alignment: .leading, spacing: 8) {
                Text("Private Key (Hex):")
                  .font(.caption)
                  .fontWeight(.medium)

                Text(privateKeyData.toHexString())
                  .font(.system(.caption, design: .monospaced))
                  .padding()
                  .frame(maxWidth: .infinity, alignment: .leading)
                  .background(Color.black.opacity(0.05))
                  .cornerRadius(8)
                  .textSelection(.enabled)
                  .fixedSize(horizontal: false, vertical: true)

                Button(action: {
                  UIPasteboard.general.string = privateKeyData.toHexString()
                  onCopy(Int(keyId))
                }) {
                  Label("Copy Hex", systemImage: "doc.on.doc")
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(.bordered)
              }

              // WIF Format - only for ECDSA key types
              if publicKey.keyType == .ecdsaSecp256k1 || publicKey.keyType == .ecdsaHash160 {
                VStack(alignment: .leading, spacing: 8) {
                  Text("Private Key (WIF):")
                    .font(.caption)
                    .fontWeight(.medium)

                  if let wif = getWIFForPrivateKey(privateKeyData) {
                    Text(wif)
                      .font(.system(.caption, design: .monospaced))
                      .padding()
                      .frame(maxWidth: .infinity, alignment: .leading)
                      .background(Color.black.opacity(0.05))
                      .cornerRadius(8)
                      .textSelection(.enabled)
                      .fixedSize(horizontal: false, vertical: true)

                    Button(action: {
                      UIPasteboard.general.string = wif
                      onCopy(Int(keyId))
                    }) {
                      Label("Copy WIF", systemImage: "doc.on.doc")
                        .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.bordered)
                  } else {
                    Text("Unable to encode to WIF format")
                      .foregroundColor(.red)
                      .font(.caption)
                  }
                }
              }

              Button(action: {
                dismiss()
              }) {
                Label("Done", systemImage: "checkmark.circle")
                  .frame(maxWidth: .infinity)
              }
              .buttonStyle(.borderedProminent)

              Button(action: {
                showForgetKeyAlert = true
              }) {
                Label("Forget Private Key", systemImage: "trash")
                  .frame(maxWidth: .infinity)
              }
              .buttonStyle(.bordered)
              .foregroundColor(.red)
            }
          } else {
            Text("Private key not available")
              .foregroundColor(.red)
          }
        } else {
          Button(action: {
            print("🔑 Reveal button pressed for keyId: \(keyId)")
            showingPrivateKey = true
          }) {
            Label("Reveal Private Key", systemImage: "eye.fill")
              .frame(maxWidth: .infinity)
          }
          .buttonStyle(.borderedProminent)
          .tint(.orange)
        }

        Spacer()
      }
      .padding()
      .navigationTitle("Private Key #\(keyId)")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .navigationBarTrailing) {
          Button("Done") {
            dismiss()
          }
        }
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
    }
  }

  /// The SDK removes this key's stored private key under both storage
  /// schemes and clears the key row's Keychain reference.
  private func forgetPrivateKey() {
    let identityId = identity.identityId
    let keyId = self.keyId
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

  @MainActor
  private func getPrivateKey(for keyId: UInt32) -> Data? {
    // Two private-key storage schemes coexist on the device — see
    // `KeysListView.hasPrivateKey(for:)` for the long-form note.
    // Try the legacy `(identityId, keyIndex)` lookup first; if it
    // misses, fall back to the wallet-derived `identity_privkey.*`
    // scheme keyed by public-key hex.
    let km = KeychainManager.shared
    if let legacy = km.retrievePrivateKey(identityId: identity.identityId, keyIndex: Int32(bitPattern: keyId)) {
      print("🔑 Retrieved private key for keyId \(keyId) via legacy (id, index) scheme")
      return legacy
    }
    if let publicKey = identity.identityPublicKeys.first(where: { $0.id == keyId }) {
      let publicKeyHex = publicKey.data.toHexString()
      if let derived = km.retrieveIdentityPrivateKey(publicKeyHex: publicKeyHex) {
        print("🔑 Retrieved private key for keyId \(keyId) via wallet-derived (publicKeyHex) scheme")
        return derived
      }
    }
    print("🔑 No private key found for keyId \(keyId) under either scheme")
    return nil
  }

  private func getWIFForPrivateKey(_ privateKeyData: Data) -> String? {
    // Mainnet → `X…` compressed prefix; every other network → `c…`.
    // Fall back to testnet when the SDK isn't loaded so the call
    // still produces *some* WIF rather than `nil`.
    let network = appState.sdk?.network ?? .testnet
    return WIFParser.encodeToWIF(privateKeyData, network: network)
  }
}

struct SecurityLevelBadge: View {
  let level: SecurityLevel

  var body: some View {
    Text(level.name.uppercased())
      .font(.caption2)
      .padding(.horizontal, 8)
      .padding(.vertical, 2)
      .background(backgroundColor)
      .foregroundColor(.white)
      .cornerRadius(4)
  }

  private var backgroundColor: Color {
    switch level {
    case .master: return .red
    case .critical: return .orange
    case .high: return .blue
    case .medium: return .green
    }
  }
}

struct CopiedToast: View {
  let message: String

  var body: some View {
    Text(message)
      .font(.caption)
      .padding(.horizontal, 16)
      .padding(.vertical, 8)
      .background(Color.black.opacity(0.8))
      .foregroundColor(.white)
      .cornerRadius(20)
      .padding(.bottom, 50)
  }
}

// Int Identifiable workaround removed; using wrapper type instead
