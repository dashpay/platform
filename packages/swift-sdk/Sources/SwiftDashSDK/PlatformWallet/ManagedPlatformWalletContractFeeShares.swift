import Foundation
import DashSDKFFI

// MARK: - Contract fee shares: the writes (protocol version 16)
//
// Handing fee shares on, offering them for sale, withdrawing the offer and
// buying from an offer are platform wallet operations
// (`platform_wallet_contract_fee_share_transfer`, `..._offer`,
// `..._withdraw_offer`, `..._purchase`, over
// `IdentityWallet::fee_share_*_with_external_signer`). rs-sdk, the wallet
// and Platform decide everything: the signing key, the number of shares and
// the price a transition may name, whether the network runs protocol version
// 16, and what a refusal is. These wrappers marshal the arguments in and the
// JSON out. They check no number: 0 shares, a price of 0, a transfer to the
// sender and a purchase from the buyer are refused by Rust, with dpp's
// consensus error, before anything is signed.
//
// What a holding earned is claimed with `claimContractFees(pot: .owner)`,
// and the holdings and the offers are read with `SDK.contractFeeShare*`.
//
// The names follow the JavaScript SDK's `sdk.contracts.transferFeeShares`,
// `offerFeeShares`, `withdrawFeeShareOffer` and `purchaseFeeShares`.
//
// Every result is the state the proof shows for the keys the transition
// names, at the proof's block. That is the affected state, not evidence that
// the transition executed. A failure after a transition was signed leaves
// its result open, and the error's payment class says so
// (`PlatformWalletError.delivery`): send no second one by itself. The holding
// and the balance read again show the state they are in, not whether this
// transition executed, so never decide from them that a purchase did not
// happen.

extension ManagedPlatformWallet {
    /// Hand `shares` of the fee shares `senderIdentityId` holds of
    /// `contractId` to `recipientIdentityId`.
    ///
    /// The wallet signs with a CRITICAL authentication or transfer key of
    /// the sender that `signer` holds. The sender keeps what the shares
    /// earned until now, to claim whenever it likes.
    ///
    /// Lifetime contract: the wallet and the `signer` are pinned with
    /// `withExtendedLifetime` across the synchronous FFI call (Rust holds a
    /// `passUnretained` ctx pointer to the signer).
    ///
    /// - Parameters:
    ///   - senderIdentityId: The 32-byte id of the identity that holds the
    ///     shares and signs, one this wallet holds.
    ///   - contractId: The contract's 32-byte id.
    ///   - recipientIdentityId: The 32-byte id of the identity that receives
    ///     them. It must exist.
    ///   - shares: How many shares move, passed on as it is.
    ///   - signer: Signs the transfer.
    /// - Returns: The state the proof shows: the holdings of both identities
    ///   and the sender's offer.
    /// - Throws: `PlatformWalletError.invalidParameter` for an id that is not
    ///   32 bytes; `PlatformWalletError.identityNotFound` when this wallet
    ///   holds no such signing identity; a refusal by Platform as
    ///   `PlatformWalletError.consensusRejection`, with its consensus code:
    ///   more shares than the sender holds (41127) or than its release rule
    ///   has freed (41129), a recipient that is no identity (40216), a
    ///   contract that declares no fee shares (41126) or is locked (41128).
    public func transferFeeShares(
        senderIdentityId: Identifier,
        contractId: Identifier,
        recipientIdentityId: Identifier,
        shares: UInt32,
        signer: KeychainSigner
    ) async throws -> ContractFeeShareTransferState {
        try await transferFeeShares(
            senderIdentityId: senderIdentityId, contractId: contractId,
            recipientIdentityId: recipientIdentityId, shares: shares, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``transferFeeShares(senderIdentityId:contractId:recipientIdentityId:shares:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// state the proof shows. Refuses, fails and succeeds exactly as the
    /// plain call does.
    ///
    /// Its one step, ``WalletWriteStep/feeShareTransfer``, always holds what
    /// the wait established: this write gives no absent reason.
    public func transferFeeSharesWithWaitResult(
        senderIdentityId: Identifier,
        contractId: Identifier,
        recipientIdentityId: Identifier,
        shares: UInt32,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<ContractFeeShareTransferState> {
        let (value, evidence) = try await transferFeeShares(
            senderIdentityId: senderIdentityId, contractId: contractId,
            recipientIdentityId: recipientIdentityId, shares: shares, signer: signer,
            waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func transferFeeShares<Evidence>(
        senderIdentityId: Identifier,
        contractId: Identifier,
        recipientIdentityId: Identifier,
        shares: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: ContractFeeShareTransferState, evidence: Evidence) {
        let senderBytes = try Self.feeShareIdBytes(senderIdentityId, "senderIdentityId")
        let contractBytes = try Self.feeShareIdBytes(contractId, "contractId")
        let recipientBytes = try Self.feeShareIdBytes(recipientIdentityId, "recipientIdentityId")
        let handle = self.handle
        let signerHandle = signer.handle
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: ContractFeeShareTransferState, evidence: Evidence) in
            var jsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = jsonPtr { platform_wallet_string_free(p) } }

            // Pin the wallet and `signer` for the whole FFI call: a wallet
            // deinit mid-call would destroy the handle the FFI is using.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    senderBytes.withUnsafeBufferPointer { senderBp in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            recipientBytes.withUnsafeBufferPointer { recipientBp in
                                platform_wallet_contract_fee_share_transfer_with_wait_result(
                                    handle,
                                    senderBp.baseAddress!,
                                    contractBp.baseAddress!,
                                    recipientBp.baseAddress!,
                                    shares,
                                    signerHandle,
                                    &jsonPtr,
                                    waitResultOut
                                )
                            }
                        }
                    }
                }
            }, value: {
                let json = try Self.feeShareWriteJSON(jsonPtr, "contract_fee_share_transfer")
                return try PlatformWalletError.readingPaidOutput {
                    try ContractFeeShareTransferState.decode(fromJSON: json)
                }
            })
        }.value
    }

    /// Offer `shares` of the fee shares `sellerIdentityId` holds of
    /// `contractId` for sale at `pricePerShare` credits each, in place of the
    /// offer it has: a seller has one offer for a contract.
    ///
    /// The wallet signs with a CRITICAL authentication key of the seller that
    /// `signer` holds. The offered shares stay in the seller's holding and
    /// keep earning until they are sold.
    ///
    /// - Parameters:
    ///   - sellerIdentityId: The 32-byte id of the identity that holds the
    ///     shares and signs, one this wallet holds.
    ///   - contractId: The contract's 32-byte id.
    ///   - shares: How many of its shares it offers, passed on as it is.
    ///   - pricePerShare: The credits a buyer pays for one share, passed on
    ///     as it is.
    ///   - signer: Signs the offer.
    /// - Returns: The state the proof shows: the seller's offer.
    /// - Throws: As ``transferFeeShares(senderIdentityId:contractId:recipientIdentityId:shares:signer:)``,
    ///   with Rust refusing no shares (10907) and no price (10909) before
    ///   anything is signed, and Platform more shares than the seller holds
    ///   (41127) or has free (41129).
    public func offerFeeShares(
        sellerIdentityId: Identifier,
        contractId: Identifier,
        shares: UInt32,
        pricePerShare: UInt64,
        signer: KeychainSigner
    ) async throws -> ContractFeeShareOfferState {
        try await offerFeeShares(
            sellerIdentityId: sellerIdentityId, contractId: contractId, shares: shares,
            pricePerShare: pricePerShare, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``offerFeeShares(sellerIdentityId:contractId:shares:pricePerShare:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// state the proof shows. Refuses, fails and succeeds exactly as the
    /// plain call does.
    ///
    /// Its one step, ``WalletWriteStep/feeShareOffer``, always holds what
    /// the wait established: this write gives no absent reason.
    public func offerFeeSharesWithWaitResult(
        sellerIdentityId: Identifier,
        contractId: Identifier,
        shares: UInt32,
        pricePerShare: UInt64,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<ContractFeeShareOfferState> {
        let (value, evidence) = try await offerFeeShares(
            sellerIdentityId: sellerIdentityId, contractId: contractId, shares: shares,
            pricePerShare: pricePerShare, signer: signer, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func offerFeeShares<Evidence>(
        sellerIdentityId: Identifier,
        contractId: Identifier,
        shares: UInt32,
        pricePerShare: UInt64,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: ContractFeeShareOfferState, evidence: Evidence) {
        let sellerBytes = try Self.feeShareIdBytes(sellerIdentityId, "sellerIdentityId")
        let contractBytes = try Self.feeShareIdBytes(contractId, "contractId")
        let handle = self.handle
        let signerHandle = signer.handle
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: ContractFeeShareOfferState, evidence: Evidence) in
            var jsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = jsonPtr { platform_wallet_string_free(p) } }

            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    sellerBytes.withUnsafeBufferPointer { sellerBp in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            platform_wallet_contract_fee_share_offer_with_wait_result(
                                handle,
                                sellerBp.baseAddress!,
                                contractBp.baseAddress!,
                                shares,
                                pricePerShare,
                                signerHandle,
                                &jsonPtr,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {
                let json = try Self.feeShareWriteJSON(jsonPtr, "contract_fee_share_offer")
                return try PlatformWalletError.readingPaidOutput {
                    try ContractFeeShareOfferState.decode(fromJSON: json)
                }
            })
        }.value
    }

    /// Withdraw the offer `sellerIdentityId` has of the fee shares of
    /// `contractId`.
    ///
    /// - Parameters:
    ///   - sellerIdentityId: The 32-byte id of the identity whose offer is
    ///     withdrawn and that signs, one this wallet holds.
    ///   - contractId: The contract's 32-byte id.
    ///   - signer: Signs the withdrawal.
    /// - Returns: The state the proof shows: the seller's offer, `nil` once
    ///   the withdrawal executed.
    /// - Throws: As ``transferFeeShares(senderIdentityId:contractId:recipientIdentityId:shares:signer:)``,
    ///   with Platform refusing the withdrawal of an offer the seller does
    ///   not have (41130).
    public func withdrawFeeShareOffer(
        sellerIdentityId: Identifier,
        contractId: Identifier,
        signer: KeychainSigner
    ) async throws -> ContractFeeShareOfferState {
        try await withdrawFeeShareOffer(
            sellerIdentityId: sellerIdentityId, contractId: contractId, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``withdrawFeeShareOffer(sellerIdentityId:contractId:signer:)`` with
    /// the evidence of its wait (``WalletWriteEvidence``) beside the state
    /// the proof shows. Refuses, fails and succeeds exactly as the plain
    /// call does.
    ///
    /// Its one step, ``WalletWriteStep/feeShareOfferWithdrawal``, always
    /// holds what the wait established: this write gives no absent reason.
    public func withdrawFeeShareOfferWithWaitResult(
        sellerIdentityId: Identifier,
        contractId: Identifier,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<ContractFeeShareOfferState> {
        let (value, evidence) = try await withdrawFeeShareOffer(
            sellerIdentityId: sellerIdentityId, contractId: contractId, signer: signer,
            waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func withdrawFeeShareOffer<Evidence>(
        sellerIdentityId: Identifier,
        contractId: Identifier,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: ContractFeeShareOfferState, evidence: Evidence) {
        let sellerBytes = try Self.feeShareIdBytes(sellerIdentityId, "sellerIdentityId")
        let contractBytes = try Self.feeShareIdBytes(contractId, "contractId")
        let handle = self.handle
        let signerHandle = signer.handle
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: ContractFeeShareOfferState, evidence: Evidence) in
            var jsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = jsonPtr { platform_wallet_string_free(p) } }

            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    sellerBytes.withUnsafeBufferPointer { sellerBp in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            platform_wallet_contract_fee_share_withdraw_offer_with_wait_result(
                                handle,
                                sellerBp.baseAddress!,
                                contractBp.baseAddress!,
                                signerHandle,
                                &jsonPtr,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {
                let json = try Self.feeShareWriteJSON(
                    jsonPtr, "contract_fee_share_withdraw_offer")
                return try PlatformWalletError.readingPaidOutput {
                    try ContractFeeShareOfferState.decode(fromJSON: json)
                }
            })
        }.value
    }

    /// Buy `shares` of the fee shares `sellerIdentityId` offers of
    /// `contractId`, for `buyerIdentityId` and for at most
    /// `totalAgreedPrice` credits in all.
    ///
    /// `totalAgreedPrice` is the caller's own limit, passed on as it is:
    /// nothing here, in the wallet or in rs-sdk reads the offer to fill it
    /// in. Read the offer with `SDK.contractFeeShareOffer`, let the user
    /// agree to a total, and pass that. Platform charges the seller's price
    /// when it comes to less, and refuses the purchase when it comes to more.
    /// A limit above the price shown is room for the seller to raise it.
    ///
    /// The wallet signs with a CRITICAL authentication key of the buyer that
    /// `signer` holds.
    ///
    /// - Parameters:
    ///   - buyerIdentityId: The 32-byte id of the identity that buys and
    ///     signs, one this wallet holds.
    ///   - contractId: The contract's 32-byte id.
    ///   - sellerIdentityId: The 32-byte id of the identity whose offer it
    ///     buys from.
    ///   - shares: How many of the offered shares it buys, passed on as it
    ///     is. Any part of an offer may be bought.
    ///   - totalAgreedPrice: The most credits the buyer agrees to pay for the
    ///     shares in all.
    ///   - signer: Signs the purchase.
    /// - Returns: The state the proof shows: the holdings and the balances of
    ///   both, and the seller's offer. It does not say what was charged.
    /// - Throws: As ``transferFeeShares(senderIdentityId:contractId:recipientIdentityId:shares:signer:)``,
    ///   with Rust refusing no shares (10907), a purchase from the buyer
    ///   itself (10911) and a total below one credit a share (10910) before
    ///   anything is signed, and Platform a seller without an offer (41130),
    ///   an offer of fewer shares (41131), a price above the total agreed
    ///   (41132) and a balance that does not cover the price (40210). A
    ///   failure after the purchase was signed leaves it open whether the
    ///   buyer paid: the error's `delivery` says so.
    public func purchaseFeeShares(
        buyerIdentityId: Identifier,
        contractId: Identifier,
        sellerIdentityId: Identifier,
        shares: UInt32,
        totalAgreedPrice: UInt64,
        signer: KeychainSigner
    ) async throws -> ContractFeeSharePurchaseState {
        try await purchaseFeeShares(
            buyerIdentityId: buyerIdentityId, contractId: contractId,
            sellerIdentityId: sellerIdentityId, shares: shares, totalAgreedPrice: totalAgreedPrice,
            signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``purchaseFeeShares(buyerIdentityId:contractId:sellerIdentityId:shares:totalAgreedPrice:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// state the proof shows. Refuses, fails and succeeds exactly as the
    /// plain call does.
    ///
    /// Its one step, ``WalletWriteStep/feeSharePurchase``, always holds what
    /// the wait established: this write gives no absent reason.
    public func purchaseFeeSharesWithWaitResult(
        buyerIdentityId: Identifier,
        contractId: Identifier,
        sellerIdentityId: Identifier,
        shares: UInt32,
        totalAgreedPrice: UInt64,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<ContractFeeSharePurchaseState> {
        let (value, evidence) = try await purchaseFeeShares(
            buyerIdentityId: buyerIdentityId, contractId: contractId,
            sellerIdentityId: sellerIdentityId, shares: shares, totalAgreedPrice: totalAgreedPrice,
            signer: signer, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func purchaseFeeShares<Evidence>(
        buyerIdentityId: Identifier,
        contractId: Identifier,
        sellerIdentityId: Identifier,
        shares: UInt32,
        totalAgreedPrice: UInt64,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: ContractFeeSharePurchaseState, evidence: Evidence) {
        let buyerBytes = try Self.feeShareIdBytes(buyerIdentityId, "buyerIdentityId")
        let contractBytes = try Self.feeShareIdBytes(contractId, "contractId")
        let sellerBytes = try Self.feeShareIdBytes(sellerIdentityId, "sellerIdentityId")
        let handle = self.handle
        let signerHandle = signer.handle
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: ContractFeeSharePurchaseState, evidence: Evidence) in
            var jsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = jsonPtr { platform_wallet_string_free(p) } }

            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    buyerBytes.withUnsafeBufferPointer { buyerBp in
                        contractBytes.withUnsafeBufferPointer { contractBp in
                            sellerBytes.withUnsafeBufferPointer { sellerBp in
                                platform_wallet_contract_fee_share_purchase_with_wait_result(
                                    handle,
                                    buyerBp.baseAddress!,
                                    contractBp.baseAddress!,
                                    sellerBp.baseAddress!,
                                    shares,
                                    totalAgreedPrice,
                                    signerHandle,
                                    &jsonPtr,
                                    waitResultOut
                                )
                            }
                        }
                    }
                }
            }, value: {
                let json = try Self.feeShareWriteJSON(jsonPtr, "contract_fee_share_purchase")
                return try PlatformWalletError.readingPaidOutput {
                    try ContractFeeSharePurchaseState.decode(fromJSON: json)
                }
            })
        }.value
    }

    /// The 32 bytes the FFI reads of `id`; any other length cannot be
    /// handed to it.
    private static func feeShareIdBytes(_ id: Identifier, _ field: String) throws -> [UInt8] {
        guard id.count == 32 else {
            throw PlatformWalletError.invalidParameter("\(field) must be exactly 32 bytes")
        }
        return [UInt8](id)
    }

    /// The JSON a fee share write returned, read after its call succeeded (a
    /// failed result has already thrown as it is classed by Rust). On success
    /// the Rust side always writes the JSON: a null pointer is an FFI contract
    /// violation after the transition was sent, so it is a handback failure.
    private static func feeShareWriteJSON(
        _ jsonPtr: UnsafeMutablePointer<CChar>?,
        _ call: String
    ) throws -> String {
        guard let jsonPtr else {
            throw PlatformWalletError.walletOperation(
                "\(call) returned no JSON",
                payment: .handbackFailure
            )
        }
        return String(cString: jsonPtr)
    }
}
