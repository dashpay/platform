import Foundation
import SwiftData
import SwiftDashSDK

/// Throwaway in-memory representation of a fetched contract used by
/// the search-result preview path. Carries everything the preview UI
/// renders; saving the contract fetches it again
/// (`SDK.saveDataContract`).
///
/// Intentionally not a SwiftData model — closing the preview drops it,
/// which is the whole point of the "view without saving" flow.
public struct ContractPreviewState: Identifiable {
    /// `Identifiable` conformance for `.sheet(item:)`. The base58 id
    /// is unique per contract.
    public var id: String { contractIdBase58 }
    /// Base58 form of the contract id, retained so the parent view
    /// can dedupe / look up the corresponding saved row.
    public let contractIdBase58: String
    /// The parsed contract row, owned by `container`. Hand this to
    /// `DataContractDetailsView` as its `contract` argument.
    public let contract: PersistentDataContract
    /// In-memory container backing `contract`. The caller MUST keep
    /// this alive for the lifetime of the preview sheet — dropping it
    /// invalidates the row.
    public let container: ModelContainer
    /// `AppState.sdkGeneration` of the SDK the contract was fetched
    /// through. The moderation hub opened from the preview is scoped
    /// to it, so after an SDK rebuild the hub asks the user to reopen
    /// rather than act on the new connection for a contract read from
    /// the old one.
    public let sdkGeneration: Int
}

/// The app's own uses of the SDK's contract store: a preview that never
/// reaches the on-disk store, and what a token configuration update did.
/// Fetching a contract and saving it is `SDK.saveDataContract`.
@MainActor
public enum ContractDownloader {
    /// Fetch the data contract `contractId` (base58) for preview and store it
    /// in a brand-new in-memory `ModelContainer`. The caller is expected to
    /// present `DataContractDetailsView` against the returned row so the
    /// entire detail UI (tokens, document types + indexes, groups) is reused
    /// as-is for previews, under the name the saved row would get.
    ///
    /// The in-memory container is returned alongside the row so the
    /// caller can keep it alive for the lifetime of the preview
    /// sheet — when the caller drops `ContractPreviewState`, the
    /// container deallocates and every preview-only row goes with
    /// it. No on-disk state is touched, and the contract is not put in the
    /// SDK's context, so a previewed-but-not-saved contract never leaks into
    /// transition validation.
    /// `sdkGeneration` is `AppState.sdkGeneration` of `sdk`, kept on the
    /// returned preview.
    public static func previewContractInMemory(
        contractId: String,
        sdk: SDK,
        sdkGeneration: Int
    ) async throws -> ContractPreviewState {
        guard let contractIdData = Data.identifier(fromBase58: contractId) else {
            throw SDKError.invalidParameter("The contract id is not base58")
        }
        let fetched = try await sdk.dataContractGetWithSerialization(id: contractId)
        let container = try DashModelContainer.createInMemory()
        let saved = try DataContractStore.save(
            fetched,
            contractId: contractIdData,
            network: sdk.network,
            in: container.mainContext
        )
        return ContractPreviewState(
            contractIdBase58: contractId,
            contract: saved.contract,
            container: container,
            sdkGeneration: sdkGeneration
        )
    }

    /// Store what a token configuration update did to contract `contractId`
    /// (`ManagedPlatformWallet.tokenUpdateConfig`) on `network`.
    ///
    /// An applied update comes with the contract it produced, which Rust
    /// fetched and proved from the update's block or later: it is saved
    /// through `DataContractStore.save`, so the stored version, tokens and
    /// groups advance together. A pending group action changes nothing.
    ///
    /// The contract is not registered with the SDK here: the wallet runs on
    /// the app's SDK and registered the contract with its context provider
    /// before returning it.
    ///
    /// - Returns: nil when the stored contract is current, otherwise why it
    ///   still has the old configuration (the update itself is confirmed
    ///   either way).
    static func storeConfigUpdateOutcome(
        _ outcome: TokenConfigUpdateOutcome,
        contractId: Data,
        network: Network,
        modelContext: ModelContext
    ) -> String? {
        switch outcome {
        case .pending:
            return nil
        case .appliedNotRefreshed(_, let reason):
            return reason
        case .applied(let contractJSON, let serialization):
            do {
                _ = try DataContractStore.save(
                    DataContractWithSerialization(
                        json: String(decoding: contractJSON, as: UTF8.self),
                        binarySerialization: serialization
                    ),
                    contractId: contractId,
                    network: network,
                    in: modelContext
                )
                return nil
            } catch {
                return error.localizedDescription
            }
        }
    }
}
