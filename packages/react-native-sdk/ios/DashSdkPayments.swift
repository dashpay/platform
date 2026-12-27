import Foundation

/// What a paying call failed with, and whether the SDK's call had been made by
/// then (`DashSdkPayments`).
struct DashSdkPaymentFailure: Error {
    let error: Error
    let mayHavePaid: Bool
}

/// `DashSdkCalls` for a method whose SDK call pays, so that a rejection always
/// says whether something may have been sent. Until that call is made nothing
/// was: an argument that does not convert, a manager or a wallet that is not
/// there, a read of the wallet, whatever class Rust gives that. From the call
/// on, the class is the SDK's, and an error with none may have been sent: the
/// Swift SDK does not say when it starts to pay, so its own checks before that
/// count too.
enum DashSdkPayments {
    /// `DashSdkCalls.read`.
    static func read<Input>(_ reject: DashSdkReject, _ body: () throws -> Input) -> Input? {
        DashSdkCalls.read(reject) {
            do {
                return try body()
            } catch {
                throw DashSdkPaymentFailure(error: error, mayHavePaid: false)
            }
        }
    }

    /// `DashSdkCalls.run`. `body` calls its argument right before the SDK's
    /// call. Nothing can fail once that returned: the module only names its
    /// outcome, and a handle is released by its `deinit`, which throws nothing.
    static func run(
        _ resolve: @escaping DashSdkResolve,
        _ reject: @escaping DashSdkReject,
        _ body: @escaping @Sendable @MainActor (_ willPay: () -> Void) async throws -> Any?
    ) {
        DashSdkCalls.run(resolve, reject) {
            var mayHavePaid = false
            do {
                return try await body { mayHavePaid = true }
            } catch {
                throw DashSdkPaymentFailure(error: error, mayHavePaid: mayHavePaid)
            }
        }
    }

    /// The fields of a rejection (`DashSdkErrors.fields(of:)`) with the
    /// delivery that follows from whether the call was made.
    static func classed(_ fields: [String: Any], mayHavePaid: Bool) -> [String: Any] {
        var fields = fields
        if !mayHavePaid {
            fields["delivery"] = "notSent"
            fields["platformRefusal"] = false
        } else if !(fields["delivery"] is String) {
            fields["delivery"] = "maybeSent"
        }
        return fields
    }
}
