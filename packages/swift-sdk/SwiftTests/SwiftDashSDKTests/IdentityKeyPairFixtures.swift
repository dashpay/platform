import DashSDKFFI
import Foundation
import XCTest

@testable import SwiftDashSDK

/// The key data an identity holds for `privateKey` as a key of `keyType`, as
/// Rust derives it (`dash_sdk_public_key_data_from_private_key_data`): the
/// compressed public key, its HASH160, the ML-DSA-65 or SLH-DSA-SHA2-128s
/// public key, or the hash of the ML-DSA-65 one. A test stores it next to the
/// private key so the signer's check that the private key is the key's
/// passes.
func identityKeyData(privateKey: Data, keyType: KeyType, network: Network = .testnet) throws -> Data {
    let result = privateKey.toHexString().withCString { hex in
        dash_sdk_public_key_data_from_private_key_data(hex, keyType.rawValue, network.ffiValue)
    }
    if let error = result.error {
        let sdkError = SDKError.fromDashSDKError(error.pointee)
        dash_sdk_error_free(error)
        throw sdkError
    }
    let hex = try XCTUnwrap(result.data).assumingMemoryBound(to: CChar.self)
    defer { dash_sdk_string_free(hex) }
    return try XCTUnwrap(Data(hexString: String(cString: hex)))
}

/// Asserts that `result` is Rust's refusal to sign with the stored private
/// key because it is not the key's (`NotFound`, which the signer reports as
/// `storedPrivateKeyUnusable` for `keyType`, the requested type), and that
/// the sign trampoline completes it as `SigningKeyUnavailable`.
func assertStoredPrivateKeyUnusable(
    _ result: Result<Data, KeychainSigner.Error>,
    keyType: UInt8,
    file: StaticString = #filePath,
    line: UInt = #line
) {
    guard case .failure(let error) = result,
        case .storedPrivateKeyUnusable(let refusedKeyType, _) = error
    else {
        return XCTFail("expected storedPrivateKeyUnusable, got \(result)", file: file, line: line)
    }
    XCTAssertEqual(refusedKeyType, keyType, file: file, line: line)
    XCTAssertEqual(
        keychainSignerCompletionErrorCode(for: error),
        KeychainSignerCompletionErrorCode.signingKeyUnavailable,
        file: file,
        line: line
    )
}
