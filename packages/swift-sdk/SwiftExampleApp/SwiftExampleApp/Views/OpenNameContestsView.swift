import SwiftDashSDK
import SwiftUI

/// Every username contest that is still open, with who asked for the name, as
/// each of them typed it, the votes and the end time (DPNS-16). With an
/// identity id, only the contests that identity takes part in.
struct OpenNameContestsView: View {
    @EnvironmentObject private var appState: AppState
    @State private var identityId = ""
    /// `nil` until a read returned.
    @State private var contests: [DPNSContest]?
    @State private var errorText: String?
    @State private var isLoading = false
    @State private var submissions = InputBoundSubmissions()

    var body: some View {
        List {
            Section {
                TextField("Identity id (optional)", text: $identityId)
                    .machineTextEntry()
                    .accessibilityIdentifier("openNameContests.identityId")
                Button(identityId.isEmpty ? "List All Open Contests" : "List This Identity's Contests") {
                    Task { await load() }
                }
                .disabled(isLoading)
                .accessibilityIdentifier("openNameContests.load")
                if isLoading { ProgressView() }
                if let errorText {
                    Text(errorText)
                        .font(.caption)
                        .foregroundColor(.red)
                        .accessibilityIdentifier("openNameContests.error")
                }
            } footer: {
                Text("A contest whose votes could not be read is left out, so an empty or short list does not prove that there are no others.")
            }
            if let contests {
                if contests.isEmpty {
                    Text("No open contests were found")
                        .foregroundColor(.secondary)
                        .accessibilityIdentifier("openNameContests.empty")
                }
                ForEach(contests) { contestSection($0) }
            }
        }
        .navigationTitle("Open Name Contests")
        .navigationBarTitleDisplayMode(.inline)
        .task(id: appState.sdkGeneration) { await load() }
        .refreshable { await load() }
        .onChange(of: identityId) { _, _ in
            submissions.invalidate()
            isLoading = false
            contests = nil
            errorText = nil
        }
    }

    private func contestSection(_ contest: DPNSContest) -> some View {
        Section {
            LabeledContent("Ends", value: OpenNameContestText.end(contest))
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("openNameContests.\(contest.normalizedLabel).end")
            LabeledContent("Abstain", value: "\(contest.abstainVotes)")
            LabeledContent("Lock", value: "\(contest.lockVotes)")
            ForEach(contest.contenders) { contender in
                VStack(alignment: .leading, spacing: 2) {
                    HStack {
                        Text(contender.displayLabel ?? "Requested name not known")
                            .font(.headline)
                        Spacer()
                        Text(OpenNameContestText.votes(contender.voteTally))
                    }
                    Text(contender.identityId)
                        .font(.system(.caption2, design: .monospaced))
                        .foregroundColor(.secondary)
                    Text("Asked \(AppDate.formatted(optional: contender.createdAt, placeholder: "at an unknown time"))")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier(
                    "openNameContests.\(contest.normalizedLabel).contender.\(contender.identityId)")
            }
        } header: {
            Text(contest.normalizedLabel)
                .textCase(nil)
                .accessibilityIdentifier("openNameContests.\(contest.normalizedLabel)")
        }
    }

    private func load() async {
        Keyboard.close()
        guard let sdk = appState.sdk else {
            errorText = "SDK not initialized"
            return
        }
        let submission = submissions.submit(connection: appState.sdkGeneration)
        let identity = identityId.trimmingCharacters(in: .whitespacesAndNewlines)
        isLoading = true
        errorText = nil
        let result: Result<[DPNSContest], Error>
        do {
            if identity.isEmpty {
                // 0: no cap, so a busy network's list is not cut short.
                result = .success(try await sdk.dpnsActiveContests(limit: 0))
            } else {
                result = .success(try await sdk.dpnsOpenContests(contendedBy: identity))
            }
        } catch {
            result = .failure(error)
        }
        guard submissions.isCurrent(submission) else { return }
        isLoading = false
        guard submissions.isCurrent(submission, connection: appState.sdkGeneration) else { return }
        switch result {
        case .success(let read):
            contests = read
        case .failure(let error) where error is CancellationError:
            break
        case .failure(let error):
            contests = nil
            errorText = "The contests could not be read: \(PlatformRefusalText.describe(error))"
        }
    }
}

enum OpenNameContestText {
    static func votes(_ tally: UInt32) -> String { tally == 1 ? "1 vote" : "\(tally) votes" }

    static func end(_ contest: DPNSContest) -> String {
        if contest.hasWinner { return "Decided" }
        return AppDate.formatted(optional: contest.endTime, placeholder: "Not known")
    }
}
