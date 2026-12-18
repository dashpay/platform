import Foundation

/// A failure of the module's own glue: an unknown manager id, a value from
/// JavaScript that does not convert (see `DashSdkMarshal`), or an SDK call
/// this version cannot make. Reported with domain `bridge` and no code.
struct DashSdkBridgeError: Error {
    let message: String

    init(_ message: String) {
        self.message = message
    }
}

/// Builds the rejection every promise of the module uses: code
/// `DASH_SDK_ERROR` and an `NSError` whose `userInfo` holds the fields of
/// `DashSdkErrorInfo` in `src/types.ts`.
///
/// The fields are read off the SDK error unchanged: the Rust result code from
/// the error's `resultCode`, the delivery and the retry from the error's own
/// classification, and the message from its description. Nothing is mapped
/// or defaulted here; an error that carries no Rust code reports `null`.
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
        case let error as PlatformWalletError:
            return info(
                domain: "wallet",
                code: NSNumber(value: error.resultCode.rawValue),
                delivery: delivery(error.delivery),
                retryable: error.isRetryable,
                message: error.localizedDescription
            )
        case let error as SDKError:
            // An SDK error that carries no Rust code (a consensus verdict
            // that replaced the coarse code, or a code this SDK does not
            // name) is reported as `bridge`, as `DashSdkErrorDomain` says.
            guard let code = error.resultCode else {
                return info(
                    domain: "bridge", code: nil, delivery: nil, retryable: false,
                    message: error.localizedDescription)
            }
            return info(
                domain: "sdk",
                code: NSNumber(value: code),
                delivery: nil,
                retryable: false,
                message: error.localizedDescription
            )
        case let error as WalletStorageError:
            return info(
                domain: "keystore", code: nil, delivery: nil, retryable: false,
                message: error.localizedDescription)
        case let error as KeychainSigner.Error:
            return info(
                domain: "keystore", code: nil, delivery: nil, retryable: false,
                message: error.localizedDescription)
        case let error as DashSdkBridgeError:
            return info(
                domain: "bridge", code: nil, delivery: nil, retryable: false,
                message: error.message)
        default:
            return info(
                domain: "bridge", code: nil, delivery: nil, retryable: false,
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

    private static func info(
        domain: String,
        code: NSNumber?,
        delivery: String?,
        retryable: Bool,
        message: String
    ) -> [String: Any] {
        [
            "domain": domain,
            "code": code ?? NSNull(),
            "delivery": delivery ?? NSNull(),
            "retryable": retryable,
            "message": message,
        ]
    }
}
