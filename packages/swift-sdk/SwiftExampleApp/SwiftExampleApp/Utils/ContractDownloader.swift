import Foundation
import SwiftData
import SwiftDashSDK

/// A contract opened from a search result and not saved on this device.
/// Saving it fetches it again (`SDK.saveDataContract`).
///
/// `contract` and its tokens and document types live in a throwaway store
/// (`ContractDownloader.previewStore(sdkGeneration:)`). Every screen below the
/// preview follows one rule about the two stores:
///
/// - The environment is the app's store, as on every other screen: `@Query`
///   and `modelContext` find the wallets, identities and keys.
/// - The previewed rows are handed on to be read. What a screen changes about
///   the contract (a token's pause flag or balances, a new configuration) goes
///   to the store the row is in: `PersistentModel.ownContext(or:)`.
/// - No row of one store is linked to a row of the other or used in the
///   other's context. What crosses over is an id.
public struct ContractPreviewState: Identifiable {
    /// `Identifiable` conformance for `.sheet(item:)`. The base58 id
    /// is unique per contract.
    public var id: String { contractIdBase58 }
    /// Base58 form of the contract id, retained so the parent view
    /// can dedupe / look up the corresponding saved row.
    public let contractIdBase58: String
    /// The parsed contract row, in the throwaway store.
    public let contract: PersistentDataContract
    /// `AppState.sdkGeneration` of the SDK the contract was fetched
    /// through. The moderation hub opened from the preview is scoped
    /// to it, so after an SDK rebuild the hub asks the user to reopen
    /// rather than act on the new connection for a contract read from
    /// the old one.
    public let sdkGeneration: Int
}

extension PersistentModel {
    /// Whether this row is in the store `context` works on. False for a row of
    /// a contract preview when `context` is the app's.
    func isStored(in context: ModelContext) -> Bool {
        modelContext?.container === context.container
    }

    /// The context to change this row, or what belongs to it, in. `appContext`
    /// stands in for a row that was deleted meanwhile.
    func ownContext(or appContext: ModelContext) -> ModelContext {
        modelContext ?? appContext
    }
}

/// The app's own uses of the SDK's contract store: a preview that never
/// reaches the on-disk store, and what a token configuration update did.
/// Fetching a contract and saving it is `SDK.saveDataContract`.
@MainActor
public enum ContractDownloader {
    private static var previewStores: [Int: ModelContainer] = [:]

    /// The in-memory store that holds the contracts previewed through the
    /// connection `sdkGeneration` (``AppState/sdkGeneration``).
    ///
    /// It is kept until the app ends. SwiftData ends the app when a row is
    /// read after its container is gone, and a request a screen started may
    /// still come back to its token after the preview was closed.
    /// One per connection, because a store keeps one row per contract id, and
    /// another network can have another contract, or an older version, under
    /// the same id.
    static func previewStore(sdkGeneration: Int) throws -> ModelContainer {
        if let store = previewStores[sdkGeneration] { return store }
        let store = try DashModelContainer.createInMemory()
        previewStores[sdkGeneration] = store
        return store
    }

    /// Fetch the data contract `contractId` (base58) for preview into the
    /// throwaway store. The caller is expected to present
    /// `DataContractDetailsView` with the returned row so the entire detail UI
    /// (tokens, document types + indexes, groups) is reused as-is for
    /// previews, under the name the saved row would get.
    ///
    /// No on-disk state is touched, and the contract is not put in the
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
        let saved = try DataContractStore.save(
            fetched,
            contractId: contractIdData,
            network: sdk.network,
            in: previewStore(sdkGeneration: sdkGeneration).mainContext
        )
        return ContractPreviewState(
            contractIdBase58: contractId,
            contract: saved.contract,
            sdkGeneration: sdkGeneration
        )
    }

    /// Store the version `preview` shows over `saved`, the copy just saved from
    /// it, when that is older: the node may not have an update made from the
    /// preview yet, or the update was confirmed while the save was fetching.
    /// `register` puts a contract in the SDK's context
    /// (`SDK.loadKnownContracts`), which got the older version from the save.
    static func bringUpToDate(
        _ saved: PersistentDataContract,
        with preview: PersistentDataContract,
        in modelContext: ModelContext,
        register: (_ contractIdBase58: String, _ serialization: Data) throws -> Void
    ) throws {
        guard (preview.version ?? 0) > (saved.version ?? 0) else { return }
        if let serialization = preview.binarySerialization {
            try register(preview.idBase58, serialization)
        }
        _ = try DataContractStore.save(
            DataContractWithSerialization(
                json: String(decoding: preview.serializedContract, as: UTF8.self),
                binarySerialization: preview.binarySerialization
            ),
            contractId: preview.id,
            network: preview.network,
            in: modelContext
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
    /// It is stored where `token`, the updated one, is: an update made from a
    /// preview does not save the contract on the device. When the user saved
    /// it meanwhile, the saved copy in `appContext` is updated too.
    /// - Returns: nil when the stored contract is current, otherwise why it
    ///   still has the old configuration (the update itself is confirmed
    ///   either way).
    static func storeConfigUpdateOutcome(
        _ outcome: TokenConfigUpdateOutcome,
        contractId: Data,
        network: Network,
        token: PersistentToken,
        appContext: ModelContext
    ) -> String? {
        switch outcome {
        case .pending:
            return nil
        case .appliedNotRefreshed(_, let reason):
            return reason
        case .applied(let contractJSON, let serialization):
            do {
                let updated = DataContractWithSerialization(
                    json: String(decoding: contractJSON, as: UTF8.self),
                    binarySerialization: serialization
                )
                var contexts = [token.ownContext(or: appContext)]
                if !token.isStored(in: appContext) {
                    let networkRaw = network.rawValue
                    let saved = try appContext.fetchCount(
                        FetchDescriptor<PersistentDataContract>(
                            predicate: #Predicate { $0.id == contractId && $0.networkRaw == networkRaw }
                        )
                    )
                    if saved > 0 { contexts.append(appContext) }
                }
                for context in contexts {
                    _ = try DataContractStore.save(
                        updated, contractId: contractId, network: network, in: context)
                }
                return nil
            } catch {
                return error.localizedDescription
            }
        }
    }
}
