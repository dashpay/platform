import SwiftDashSDK
import SwiftUI

/// Every public key of any identity as Platform proves it, with the time of
/// the block that proved it (ID-46). Read-only: the wallet's own copy, which
/// `KeysListView` shows, stays as it is.
struct ProvedIdentityKeysView: View {
    @EnvironmentObject private var appState: AppState
    @State private var identityId: String
    @State private var answer: FetchedIdentityPublicKeys?
    @State private var errorText: String?
    @State private var isReading = false
    @State private var submissions = InputBoundSubmissions()

    init(identityId: String) {
        _identityId = State(initialValue: identityId)
    }

    var body: some View {
        List {
            Section {
                TextField("Identity id", text: $identityId, axis: .vertical)
                    .machineTextEntry()
                    .font(.system(.footnote, design: .monospaced))
                    .accessibilityIdentifier("provedKeys.identityId")
                Button(action: read) {
                    HStack {
                        Text("Read From Platform")
                        Spacer()
                        if isReading { ProgressView() }
                    }
                }
                .disabled(isReading || identityId.isEmpty)
                .accessibilityIdentifier("provedKeys.read")
                if let errorText {
                    Text(errorText)
                        .font(.caption)
                        .foregroundColor(.red)
                        .accessibilityIdentifier("provedKeys.error")
                }
            }
            if let answer { answerSections(answer) }
        }
        .navigationTitle("Keys on Platform")
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: identityId) { _, _ in clear() }
    }

    @ViewBuilder
    private func answerSections(_ answer: FetchedIdentityPublicKeys) -> some View {
        Section {
            LabeledContent(
                "Block time", value: AppDate.formatted(answer.blockTime, timeStyle: .standard))
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("provedKeys.blockTime")
            LabeledContent("Keys", value: answer.keys.map { "\($0.count)" } ?? "No such identity")
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("provedKeys.count")
        } footer: {
            Text("Platform's time is at least this. A key marked expired can no longer sign.")
        }
        if let keys = answer.keys {
            Section("Keys") {
                ForEach(keys, id: \.key.keyId) { fetched in
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Key #\(fetched.key.keyId)").font(.headline)
                        ForEach(ProvedIdentityKeyText.lines(fetched), id: \.self) { line in
                            Text(line).font(.caption).foregroundColor(.secondary)
                        }
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("provedKeys.key.\(fetched.key.keyId)")
                }
            }
        }
    }

    private func clear() {
        submissions.invalidate()
        isReading = false
        answer = nil
        errorText = nil
    }

    private func read() {
        Keyboard.close()
        clear()
        let typed = identityId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let id = Data.identifier(fromBase58: typed) else {
            errorText = "This is not a base58 identity id."
            return
        }
        guard let sdk = appState.sdk else {
            errorText = "SDK not initialized"
            return
        }
        let submission = submissions.submit(connection: appState.sdkGeneration)
        isReading = true
        Task {
            let result: Result<FetchedIdentityPublicKeys, Error>
            do { result = .success(try await sdk.fetchIdentityPublicKeys(identityId: id)) } catch { result = .failure(error) }
            guard submissions.isCurrent(submission) else { return }
            isReading = false
            guard submissions.isCurrent(submission, connection: appState.sdkGeneration) else { return }
            switch result {
            case .success(let keys): answer = keys
            case .failure(let error): errorText = PlatformRefusalText.describe(error)
            }
        }
    }
}

/// The lines under one key of `ProvedIdentityKeysView`.
enum ProvedIdentityKeyText {
    static func lines(_ fetched: FetchedIdentityPublicKey) -> [String] {
        let key = fetched.key
        var lines = ["\(key.purpose.name), \(key.securityLevel.name), \(key.keyType.name)"]
        lines += expiry(key.expiresAt, expiredAtProofTime: fetched.expiredAtProofTime)
        if let budget = key.totalBudget {
            lines.append("Total budget \(KeyLimitsFormatting.dash(budget))")
        }
        if let disabledAt = key.disabledAt {
            lines.append("Disabled \(date(disabledAt))")
        }
        return lines
    }

    /// Whether the key had expired is the proof's answer, never this device's
    /// clock.
    static func expiry(_ expiresAt: Int64?, expiredAtProofTime: Bool) -> [String] {
        guard let expiresAt else { return [] }
        return [
            expiredAtProofTime ? "Expired at the block time" : "Not expired at the block time",
            "Expires \(date(expiresAt))",
        ]
    }

    private static func date(_ millis: Int64) -> String {
        AppDate.formatted(Date(timeIntervalSince1970: TimeInterval(millis) / 1000))
    }
}
