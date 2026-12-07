import Foundation
import SwiftDashSDK
import SwiftUI

/// ViewModel for the Get Address Info query view.
@MainActor
final class GetAddressInfoViewModel: BaseViewModel {

  @Published var addressInput = ""
  @Published var result: PlatformAddressInfo?
  /// The network whose HRP labels `result`, chosen from the input that was
  /// queried: the field stays editable while the query runs, so the live
  /// text may name another network by the time the result shows.
  @Published var resultNetwork: Network = .testnet

  static let testBech32m = "tdash1kzdl4c3apkekqevkqrzctgagv2v2ng5hysegt5x4"
  // Hex field feeds the FFI directly, which expects the storage-form type byte
  // (0x00 = P2PKH), not the user-facing bech32m byte (0xb0).
  static let testAddressHex = "00" + "1234567890abcdef1234567890abcdef12345678"

  var isFormValid: Bool { !addressInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

  /// What Rust reads from the input when it looks like a bech32m address:
  /// the address's storage bytes, of any type, or Rust's refusal. `nil` for
  /// any other input.
  var bech32mDecoding: Result<Data, Error>? {
    let trimmed = addressInput.trimmingCharacters(in: .whitespacesAndNewlines)
    guard Bech32m.looksLikePlatformAddress(trimmed) else { return nil }
    return Result { try PlatformAddressText.storageBytes(fromBech32m: trimmed) }
  }

  var detectedFormat: (icon: String, color: Color, description: String) {
    let trimmed = addressInput.trimmingCharacters(in: .whitespacesAndNewlines)
    switch bech32mDecoding {
    case .success(let bytes)?:
      return ("checkmark.circle.fill", .green, "Valid bech32m address (\(bytes.count) storage bytes)")
    case .failure?:
      return ("xmark.circle.fill", .red, "Invalid bech32m address")
    case nil:
      break
    }
    // Hex of the storage bytes; which lengths form an address is Rust's to judge.
    if !trimmed.isEmpty && trimmed.count % 2 == 0 && trimmed.allSatisfy({ $0.isHexDigit }) {
      return ("number.circle", .blue, "Hex (\(trimmed.count / 2) bytes)")
    } else if !trimmed.isEmpty {
      return ("questionmark.circle", .orange, "Unknown format")
    }
    return ("circle", .gray, "")
  }

  override func reset() {
    super.reset()
    addressInput = ""
    result = nil
  }

  func fetchAddressInfo(sdk: SDK) async {
    isLoading = true
    errorMessage = nil
    result = nil
    showResult = false

    let queried = addressInput
    do {
      let info = try await sdk.addresses.getInfo(address: queried)
      resultNetwork =
        queried.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
          .hasPrefix(Bech32m.platformHrpMainnet + "1")
        ? .mainnet
        : .testnet
      result = info
      showResult = true
    } catch {
      errorMessage = error.localizedDescription
      showResult = true
    }
    isLoading = false
  }
}
