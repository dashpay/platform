import DashShieldedFFI
import Foundation

/// A call the library answered with a failure. The code is the library's class of it, as in
/// `src/errors.ts`.
struct LibraryFailure: Error {
    let code: String
    let reason: String
}

/// The result in what a call of `libdashshielded` answered, as the values React Native hands to
/// JavaScript: dictionaries, arrays, strings and numbers, and `nil` for a call without a result.
/// Frees the answer.
///
/// The calls are the C functions of `packages/rs-shielded-wallet-ffi/src/c_api.rs`. Each blocks until
/// it returns.
func jsValue(of answer: DashShieldedAnswer) throws -> Any? {
    defer { dash_shielded_answer_free(answer) }
    let text = String(cString: answer.text)
    if let code = answer.code {
        throw LibraryFailure(code: String(cString: code), reason: text)
    }
    let value = try JSONSerialization.jsonObject(with: Data(text.utf8), options: .fragmentsAllowed)
    return value is NSNull ? nil : value
}
