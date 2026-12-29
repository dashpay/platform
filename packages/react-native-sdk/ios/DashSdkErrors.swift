import Foundation

/// `createWallet` created a wallet, could not store its mnemonic, and could
/// not remove the wallet again either. Reported as the storage error, with
/// the removal's failure added to its message: the wallet may remain on the
/// device without its mnemonic.
struct DashSdkWalletRemovalFailed: Error {
    let storageError: Error
    let removalError: Error
}

/// Builds the rejection every promise of the module uses: code
/// `DASH_SDK_ERROR` and an `NSError` whose `userInfo` holds the fields of
/// `DashSdkErrorInfo` in `src/types.ts`.
///
/// The fields are read off the SDK error unchanged: the Rust result code from
/// the error's `resultCode`, the consensus verdict from its `consensusError`,
/// the delivery (with the outpoint of a `lockHeld` one), the retry and the
/// Platform refusal marker from its own classification, and the message from
/// its description. Nothing is mapped or defaulted here.
enum DashSdkErrors {
    /// `NATIVE_ERROR_CODE` in `src/errors.ts`.
    static let rejectionCode = "DASH_SDK_ERROR"

    static func reject(_ error: Error, with reject: DashSdkReject) {
        let info = fields(of: error)
        let message = (info["message"] as? String) ?? String(describing: error)
        reject(
            rejectionCode,
            message,
            NSError(domain: "DashSdk", code: 0, userInfo: info)
        )
    }

    /// The `DashSdkErrorInfo` fields of `error`.
    static func fields(of error: Error) -> [String: Any] {
        switch error {
        case let error as DashSdkPaymentFailure:
            return DashSdkPayments.classed(fields(of: error.error), mayHavePaid: error.mayHavePaid)
        case let error as DashSdkWalletRemovalFailed:
            var info = fields(of: error.storageError)
            let stored = (info["message"] as? String) ?? String(describing: error.storageError)
            let removal = (fields(of: error.removalError)["message"] as? String)
                ?? String(describing: error.removalError)
            info["message"] = "\(stored). The wallet could not be removed again and may remain "
                + "without its mnemonic: \(removal)"
            return info
        case let error as PlatformWalletError:
            return info(
                domain: "wallet",
                code: NSNumber(value: error.resultCode.rawValue),
                consensus: error.consensusError,
                delivery: delivery(error.delivery),
                heldAssetLock: heldAssetLock(error.delivery),
                retryable: error.isRetryable,
                platformRefusal: error.isPlatformRefusal,
                message: error.localizedDescription
            )
        case let error as ShieldedIdentityCreateUnconfirmedError:
            return info(
                domain: "wallet",
                code: NSNumber(
                    value: PlatformWalletResultCode.errorShieldedBroadcastUnconfirmed.rawValue),
                consensus: error.consensusError,
                delivery: delivery(error.delivery),
                retryable: error.isRetryable,
                message: error.message
            )
        case let error as SDKError:
            // `SDKError` carries no retry or delivery classification.
            return info(
                domain: "sdk",
                code: error.resultCode.map { NSNumber(value: $0) },
                consensus: error.consensusError,
                delivery: nil,
                retryable: false,
                message: error.localizedDescription
            )
        case let error as WalletStorageError:
            return info(
                domain: "keystore", code: nil, consensus: nil, delivery: nil, retryable: false,
                message: error.localizedDescription)
        case let error as KeychainSigner.Error:
            return info(
                domain: "keystore", code: nil, consensus: nil, delivery: nil, retryable: false,
                message: error.localizedDescription)
        case let error as DashSdkBridgeError:
            return info(
                domain: "bridge", code: nil, consensus: nil, delivery: nil, retryable: false,
                message: error.message)
        case let error as BatchError:
            return batchFields(error)
        default:
            return info(
                domain: "bridge", code: nil, consensus: nil, delivery: nil, retryable: false,
                message: error.localizedDescription)
        }
    }

    private static func delivery(_ delivery: PlatformPaymentDelivery?) -> String? {
        switch delivery {
        case nil: return nil
        case .notSent?: return "notSent"
        case .maybeSent?: return "maybeSent"
        case .lockHeld?: return "lockHeld"
        }
    }

    /// `HeldAssetLock`: the outpoint `lockHeld` carries, `nil` under any
    /// other delivery. The txid in display order
    /// (`DashSdkMarshal.displayHex`), the output index and the stored
    /// outpoint text.
    private static func heldAssetLock(_ delivery: PlatformPaymentDelivery?) -> [String: Any]? {
        guard case .lockHeld(let outPoint)? = delivery else { return nil }
        return [
            "txid": DashSdkMarshal.displayHex(outPoint.txid),
            "vout": NSNumber(value: outPoint.vout),
            "outPointHex": outPoint.outPointHex,
        ]
    }

    private static func documentActionNotPermitted(_ refusal: DocumentActionNotPermitted?) -> [String: Any]? {
        guard let refusal,
              let document = DashSdkIdentifier.bytes(base58: refusal.documentId),
              let actor = DashSdkIdentifier.bytes(base58: refusal.actorId) else { return nil }
        return [
            "documentId": DashSdkMarshal.hex(document),
            "documentTypeName": refusal.documentTypeName,
            "action": refusal.action,
            "actorId": DashSdkMarshal.hex(actor),
            "reason": refusal.reason.rawValue,
        ]
    }

    /// `ConsensusErrorKind`. The Swift SDK reads no verdict of a family it
    /// does not name, so `unknown` never occurs here.
    private static func consensusKind(_ kind: PlatformConsensusError.Kind) -> String {
        switch kind {
        case .basic: return "basic"
        case .signature: return "signature"
        case .fee: return "fee"
        case .state: return "state"
        }
    }

    /// A failed batch call (`BatchError`), with the signed batch the error
    /// names (`batchIntent`) and its own `mayStillExecute`
    /// (`batchMayStillExecute`). A failed resolution carries the wallet's
    /// typed error, whose fields these are. Any other batch error keeps no
    /// Rust code and no delivery class (`wallet`, both `null`); a refusal's
    /// consensus code and family are the node's unproved hint, and a batch
    /// signed and never sent says itself whether its items may be signed
    /// again (`retryable`). The message is the batch error's own, which
    /// says when the batch may still execute.
    private static func batchFields(_ error: BatchError) -> [String: Any] {
        var out: [String: Any]
        switch error {
        case .resolutionFailed(let walletError, _):
            out = fields(of: walletError)
        case .refused(let refusal, _):
            out = info(domain: "wallet", code: nil, consensus: nil, delivery: nil, retryable: false, message: "")
            out["consensusCode"] = NSNumber(value: refusal.hint.consensusCode)
            out["consensusKind"] = refusal.hint.consensusKind ?? NSNull()
            out["documentActionNotPermitted"] = DashSdkMarshal.orNull(
                documentActionNotPermitted(refusal.hint.documentActionNotPermitted))
        case .signedNotSent(_, _, let isRetryable):
            out = info(domain: "wallet", code: nil, consensus: nil, delivery: nil, retryable: isRetryable, message: "")
        default:
            out = info(domain: "wallet", code: nil, consensus: nil, delivery: nil, retryable: false, message: "")
        }
        out["message"] = error.localizedDescription
        out["batchIntent"] = DashSdkMarshal.orNull(error.intent.map(DashSdkBatchMarshal.intent))
        out["batchMayStillExecute"] = error.mayStillExecute
        return out
    }

    private static func info(
        domain: String,
        code: NSNumber?,
        consensus: PlatformConsensusError?,
        delivery: String?,
        heldAssetLock: [String: Any]? = nil,
        retryable: Bool,
        platformRefusal: Bool = false,
        message: String
    ) -> [String: Any] {
        [
            "domain": domain,
            "code": code ?? NSNull(),
            "consensusCode": consensus.map { NSNumber(value: $0.code) } ?? NSNull(),
            "consensusKind": consensus.map { consensusKind($0.kind) } ?? NSNull(),
            "documentActionNotPermitted": DashSdkMarshal.orNull(
                documentActionNotPermitted(consensus?.documentActionNotPermitted)),
            "delivery": delivery ?? NSNull(),
            "heldAssetLock": DashSdkMarshal.orNull(heldAssetLock),
            "retryable": retryable,
            "platformRefusal": platformRefusal,
            "refusalReceipt": DashSdkMarshal.orNull(refusalReceipt(consensus?.receipt)),
            // The Swift SDK carries the pair, as the receipt, only with a settled refusal
            "refusalStateAroundBlock": DashSdkMarshal.orNull(
                consensus?.stateAroundBlock.map(DashSdkBatchMarshal.refusalStateAroundBlock)),
            "message": message,
            "batchIntent": NSNull(),
            "batchMayStillExecute": NSNull(),
        ]
    }

    /// `RefusalReceipt`: the receipt of a settled refusal
    /// (`PlatformConsensusError.receipt`), the block height and the fee as
    /// decimal strings and the code as a number. The Swift SDK carries no
    /// receipt for an unconfirmed outcome, so one never crosses here.
    private static func refusalReceipt(_ receipt: VerifiedTransactionReceipt?) -> [String: Any]? {
        receipt.map {
            [
                "blockHeight": String($0.blockHeight),
                "code": NSNumber(value: $0.code),
                "gasUsed": String($0.gasUsed),
            ]
        }
    }
}
