import Foundation
import SwiftDashSDK
import SwiftUI

/// ViewModel for the Get Addresses Public Keys query view.
@MainActor
final class GetAddressesPublicKeysViewModel: BaseViewModel {

  @Published var addressesText = ""
  @Published var result: [AddressPublicKeyEntry]?

  // Hex of the storage bytes: type byte then the hash. A P2PQKH address
  // (0x02) and a P2PKH one (0x00); Rust decodes them.
  static let testHexAddresses = """
    02\(String(repeating: "11", count: 32))
    00\(String(repeating: "22", count: 20))
    """

  private var lines: [String] {
    addressesText
      .components(separatedBy: .newlines)
      .map { $0.trimmingCharacters(in: .whitespaces) }
      .filter { !$0.isEmpty }
  }

  var isFormValid: Bool { !lines.isEmpty }

  override func reset() {
    super.reset()
    addressesText = ""
    result = nil
  }

  func fetchPublicKeys(sdk: SDK) async {
    isLoading = true
    errorMessage = nil
    result = nil
    showResult = false

    var addresses: [Data] = []
    for (index, line) in lines.enumerated() {
      guard let bytes = Data(hexString: line), bytes.count * 2 == line.count else {
        errorMessage = "Line \(index + 1) is not hex"
        showResult = true
        isLoading = false
        return
      }
      addresses.append(bytes)
    }

    do {
      result = try await sdk.addresses.getPublicKeys(addressesBytesList: addresses)
    } catch {
      errorMessage = error.localizedDescription
    }
    showResult = true
    isLoading = false
  }
}
