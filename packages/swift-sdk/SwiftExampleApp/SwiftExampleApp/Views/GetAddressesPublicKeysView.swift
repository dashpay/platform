import SwiftDashSDK
import SwiftUI

/// The public keys some Platform addresses have stored
/// (`Addresses.getPublicKeys(addressesBytesList:)`).
struct GetAddressesPublicKeysView: View {
  @EnvironmentObject var appState: AppState
  @StateObject private var viewModel = GetAddressesPublicKeysViewModel()

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        VStack(alignment: .leading, spacing: 8) {
          Text("Get Addresses Public Keys")
            .font(.title2)
            .fontWeight(.bold)

          Text(
            "Query the public keys Platform addresses have stored (protocol version 16). Enter one address per line, as bech32m (tdash1.../dash1...) or as the hex of its storage bytes: 21 bytes for P2PKH or P2SH, 33 for P2PQKH or P2PQSH."
          )
          .font(.body)
          .foregroundColor(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        VStack(alignment: .leading, spacing: 8) {
          Text("Addresses (one per line, bech32m or hex)")
            .font(.subheadline)
            .fontWeight(.medium)

          PlainTextEditor(text: $viewModel.addressesText, monospaced: true)
            .frame(height: 120)
            .overlay(
              RoundedRectangle(cornerRadius: 8)
                .stroke(Color.gray.opacity(0.3), lineWidth: 1)
            )
            .accessibilityIdentifier("addressPublicKeys.addressesInput")

          HStack {
            Button("Use Bech32m Test") {
              viewModel.addressesText = GetAddressesPublicKeysViewModel.testBech32mAddresses
            }
            .font(.caption)
            .foregroundColor(.blue)

            Text("•")
              .foregroundColor(.secondary)

            Button("Use Hex Test") {
              viewModel.addressesText = GetAddressesPublicKeysViewModel.testHexAddresses
            }
            .font(.caption)
            .foregroundColor(.blue)
          }
        }
        .padding(.horizontal)

        Button {
          guard let sdk = appState.sdk else { return }
          Task { await viewModel.fetchPublicKeys(sdk: sdk) }
        } label: {
          HStack {
            if viewModel.isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
                .scaleEffect(0.8)
            } else {
              Image(systemName: "magnifyingglass")
            }
            Text(viewModel.isLoading ? "Fetching..." : "Fetch Public Keys")
              .fontWeight(.semibold)
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(viewModel.isLoading || !viewModel.isFormValid ? Color.gray : Color.blue)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(viewModel.isLoading || !viewModel.isFormValid || appState.sdk == nil)
        .accessibilityIdentifier("addressPublicKeys.fetchButton")
        .padding(.horizontal)

        if viewModel.showResult {
          VStack(alignment: .leading, spacing: 12) {
            Text("Result")
              .font(.headline)

            if let error = viewModel.errorMessage {
              HStack {
                Image(systemName: "xmark.circle.fill")
                  .foregroundColor(.red)
                Text(error)
                  .foregroundColor(.red)
              }
              .padding()
              .background(Color.red.opacity(0.1))
              .cornerRadius(8)
              .accessibilityIdentifier("addressPublicKeys.error")
            } else if let entries = viewModel.result {
              ForEach(Array(entries.enumerated()), id: \.offset) { index, entry in
                AddressPublicKeyRow(entry: entry)
                  .accessibilityIdentifier("addressPublicKeys.row.\(index)")
              }
            }
          }
          .padding()
        }

        Spacer()
      }
    }
    .navigationTitle("Get Addresses Public Keys")
    .navigationBarTitleDisplayMode(.inline)
  }
}

private struct AddressPublicKeyRow: View {
  let entry: AddressPublicKeyEntry

  var body: some View {
    VStack(alignment: .leading, spacing: 4) {
      HStack {
        Image(systemName: entry.publicKey == nil ? "minus.circle" : "key.fill")
          .foregroundColor(entry.publicKey == nil ? .secondary : .green)
        Text(entry.addressBytes.toHexString())
          .font(.caption)
          .monospaced()
          .lineLimit(1)
          .truncationMode(.middle)
      }
      if let publicKey = entry.publicKey {
        Text("\(publicKey.keyType?.name ?? "Key type \(publicKey.keyTypeRawValue)"), \(publicKey.data.count) bytes")
          .font(.caption)
        Text(publicKey.data.toHexString())
          .font(.caption2)
          .monospaced()
          .lineLimit(2)
          .truncationMode(.middle)
          .foregroundColor(.secondary)
      } else {
        Text("No stored key")
          .font(.caption)
          .foregroundColor(.secondary)
      }
    }
    .padding(8)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(entry.publicKey == nil ? Color.gray.opacity(0.05) : Color.green.opacity(0.05))
    .cornerRadius(6)
  }
}
