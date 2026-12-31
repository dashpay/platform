import Foundation
import DashSDKFFI

// MARK: - Contract fee shares: the reads (protocol version 16)
//
// Thin bridges over the `dash_sdk_contract_get_fee_share_*` functions of
// `rs-sdk-ffi`, which call `dash_sdk::platform::contract_fee_shares`. rs-sdk
// decides everything: the page caps, the cursor of the next page, which
// offer is a seller's own. These wrappers marshal arguments in and decode
// the JSON out; a page's cursor is passed back as it came, and no page is
// sorted here.
//
// Every read parks its thread inside Rust until DAPI answers, so it runs on
// the shared Platform query queue (``SDK/performBlockingQuery(_:)``) and the
// caller only awaits. Below protocol version 16 no request is sent: the
// SDK's protocol gate refuses it first and every method below throws, as the
// contract moderation reads do below 14 (see `SDK+ContractModeration.swift`
// for telling the causes apart).
//
// The names follow the JavaScript SDK's `sdk.contracts.feeShareHolding`,
// `feeShareHolders`, `feeShareOffers` and `feeShareOffer`.

extension SDK {

    /// What one identity holds of a contract's fee shares, with the credits
    /// in the contract's owner fee pot and what the holders were paid out of
    /// it (`dash_sdk_contract_get_fee_share_holding`).
    ///
    /// - Parameters:
    ///   - contractId: The contract's id, base58.
    ///   - identityId: The identity's id, base58. It need not exist: one that
    ///     does not holds none.
    /// - Returns: The state, or `nil` when the FFI returns no data. A contract
    ///   the network does not hold is an error on the node.
    /// - Throws: The FFI's `SDKError`; below protocol version 16 a refusal of
    ///   the SDK's protocol gate, before any request.
    public nonisolated func contractFeeShareHolding(
        contractId: String,
        identityId: String
    ) async throws -> ContractFeeShareHoldingState? {
        try await performBlockingQuery { handle in
            let result = try withDecisionProposalCString(
                contractId, field: "contractId", invalid: SDKError.invalidParameter
            ) { contractPtr in
                try withDecisionProposalCString(
                    identityId, field: "identityId", invalid: SDKError.invalidParameter
                ) { identityPtr in
                    dash_sdk_contract_get_fee_share_holding(handle, contractPtr, identityPtr)
                }
            }
            return try ContractModerationFFI.decode(ContractFeeShareHoldingState.self, result)
        }
    }

    /// One page of the holders of a contract's fee shares, in identity id
    /// order (`dash_sdk_contract_get_fee_share_holders`).
    ///
    /// - Parameters:
    ///   - contractId: The contract's id, base58.
    ///   - startAfter: The previous page's
    ///     ``ContractFeeShareHoldersPage/nextStartAfter``; `nil` for the first
    ///     page. A page without a cursor is the last; one with a cursor may
    ///     still be followed by an empty page.
    ///   - limit: The most holders to return, passed as it is (0 included,
    ///     which the node judges); `nil` for the page cap of the network
    ///     queried.
    /// - Returns: The page. A contract that declares no fee shares has an
    ///   empty one.
    /// - Throws: The FFI's `SDKError`; below protocol version 16 a refusal of
    ///   the SDK's protocol gate, before any request.
    public nonisolated func contractFeeShareHolders(
        contractId: String,
        startAfter: String? = nil,
        limit: UInt32? = nil
    ) async throws -> ContractFeeShareHoldersPage? {
        try await performBlockingQuery { handle in
            let result = try withDecisionProposalCString(
                contractId, field: "contractId", invalid: SDKError.invalidParameter
            ) { contractPtr in
                try withDecisionProposalCString(
                    startAfter, field: "startAfter", invalid: SDKError.invalidParameter
                ) { startAfterPtr in
                    withContractModerationLimit(limit) { limitPtr in
                        dash_sdk_contract_get_fee_share_holders(
                            handle, contractPtr, startAfterPtr, limitPtr)
                    }
                }
            }
            return try ContractModerationFFI.decode(ContractFeeShareHoldersPage.self, result)
        }
    }

    /// One page of the open offers of a contract's fee shares for sale, in
    /// seller id order (`dash_sdk_contract_get_fee_share_offers`).
    ///
    /// Seller id order is the only order the offers are stored in: the page
    /// is not sorted by price, so the cheapest offer is found by reading
    /// every page.
    ///
    /// - Parameters:
    ///   - contractId: The contract's id, base58.
    ///   - startAfter: The previous page's
    ///     ``ContractFeeShareOffersPage/nextStartAfter``; `nil` for the first
    ///     page.
    ///   - limit: The most offers to return, passed as it is (0 included,
    ///     which the node judges); `nil` for the page cap of the network
    ///     queried.
    /// - Returns: The page. A contract that declares no fee shares, and one
    ///   nobody sells shares of, have an empty one.
    /// - Throws: The FFI's `SDKError`; below protocol version 16 a refusal of
    ///   the SDK's protocol gate, before any request.
    public nonisolated func contractFeeShareOffers(
        contractId: String,
        startAfter: String? = nil,
        limit: UInt32? = nil
    ) async throws -> ContractFeeShareOffersPage? {
        try await performBlockingQuery { handle in
            let result = try withDecisionProposalCString(
                contractId, field: "contractId", invalid: SDKError.invalidParameter
            ) { contractPtr in
                try withDecisionProposalCString(
                    startAfter, field: "startAfter", invalid: SDKError.invalidParameter
                ) { startAfterPtr in
                    withContractModerationLimit(limit) { limitPtr in
                        dash_sdk_contract_get_fee_share_offers(
                            handle, contractPtr, startAfterPtr, limitPtr)
                    }
                }
            }
            return try ContractModerationFFI.decode(ContractFeeShareOffersPage.self, result)
        }
    }

    /// The offer one identity has open of a contract's fee shares, proved
    /// either way (`dash_sdk_contract_get_fee_share_offer`).
    ///
    /// The offer is what the network held when it answered. Whoever buys from
    /// it names the price it agrees to itself
    /// (`ManagedPlatformWallet.purchaseFeeShares`): nothing agrees to a price
    /// in its name.
    ///
    /// - Parameters:
    ///   - contractId: The contract's id, base58.
    ///   - sellerId: The id of the identity whose offer is asked for, base58.
    /// - Returns: The offer, or `nil` when the seller has none.
    /// - Throws: The FFI's `SDKError`; below protocol version 16 a refusal of
    ///   the SDK's protocol gate, before any request.
    public nonisolated func contractFeeShareOffer(
        contractId: String,
        sellerId: String
    ) async throws -> ContractFeeShareOpenOffer? {
        try await performBlockingQuery { handle in
            let result = try withDecisionProposalCString(
                contractId, field: "contractId", invalid: SDKError.invalidParameter
            ) { contractPtr in
                try withDecisionProposalCString(
                    sellerId, field: "sellerId", invalid: SDKError.invalidParameter
                ) { sellerPtr in
                    dash_sdk_contract_get_fee_share_offer(handle, contractPtr, sellerPtr)
                }
            }
            return try ContractModerationFFI.decode(ContractFeeShareOpenOffer.self, result)
        }
    }
}
