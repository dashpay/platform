import Foundation

enum DashSdkIdentifier {
    static func bytes(base58: String) -> Data? {
        guard let bytes = Data.identifier(fromBase58: base58), bytes.count == 32 else { return nil }
        return bytes
    }
}
