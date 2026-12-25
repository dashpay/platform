import SwiftDashSDK
import SwiftData
import SwiftUI

struct AddressQueriesView: View {
  @EnvironmentObject var appState: AppState

  var body: some View {
    List {
      NavigationLink(destination: GetAddressInfoView()) {
        VStack(alignment: .leading, spacing: 4) {
          Text("Get Address Info")
            .font(.headline)
          Text("Fetch balance and nonce for a single Platform address")
            .font(.caption)
            .foregroundColor(.secondary)
            .lineLimit(2)
        }
        .padding(.vertical, 4)
      }
      .accessibilityIdentifier("addressQueries.getAddressInfo")

      NavigationLink(destination: GetAddressesInfosView()) {
        VStack(alignment: .leading, spacing: 4) {
          Text("Get Addresses Infos")
            .font(.headline)
          Text("Fetch balance and nonce for multiple Platform addresses")
            .font(.caption)
            .foregroundColor(.secondary)
            .lineLimit(2)
        }
        .padding(.vertical, 4)
      }
      .accessibilityIdentifier("addressQueries.getAddressesInfos")

      NavigationLink(destination: GetAddressesPublicKeysView()) {
        VStack(alignment: .leading, spacing: 4) {
          Text("Get Addresses Public Keys")
            .font(.headline)
          Text("Fetch the public keys Platform addresses have stored")
            .font(.caption)
            .foregroundColor(.secondary)
            .lineLimit(2)
        }
        .padding(.vertical, 4)
      }
      .accessibilityIdentifier("addressQueries.getAddressesPublicKeys")

      NavigationLink(destination: GetTrunkStateView()) {
        VStack(alignment: .leading, spacing: 4) {
          Text("Get Trunk State")
            .font(.headline)
          Text("Fetch address tree trunk state for privacy-preserving sync")
            .font(.caption)
            .foregroundColor(.secondary)
            .lineLimit(2)
        }
        .padding(.vertical, 4)
      }
      .accessibilityIdentifier("addressQueries.getAddressesTrunkState")

      NavigationLink(destination: GetBranchStateView()) {
        VStack(alignment: .leading, spacing: 4) {
          Text("Get Branch State")
            .font(.headline)
          Text("Query a specific branch of the address tree")
            .font(.caption)
            .foregroundColor(.secondary)
            .lineLimit(2)
        }
        .padding(.vertical, 4)
      }
      .accessibilityIdentifier("addressQueries.getAddressesBranchState")

      NavigationLink(destination: GetRecentBalanceChangesView()) {
        VStack(alignment: .leading, spacing: 4) {
          Text("Get Recent Balance Changes")
            .font(.headline)
          Text("Fetch address balance changes since a block height")
            .font(.caption)
            .foregroundColor(.secondary)
            .lineLimit(2)
        }
        .padding(.vertical, 4)
      }
      .accessibilityIdentifier("addressQueries.getRecentAddressBalanceChanges")

      NavigationLink(destination: GetCompactedBalanceChangesView()) {
        VStack(alignment: .leading, spacing: 4) {
          Text("Get Compacted Balance Changes")
            .font(.headline)
          Text("Fetch compacted (merged) address balance changes")
            .font(.caption)
            .foregroundColor(.secondary)
            .lineLimit(2)
        }
        .padding(.vertical, 4)
      }
      .accessibilityIdentifier("addressQueries.getRecentCompactedAddressBalanceChanges")
    }
    .navigationTitle("Address Operations")
    .navigationBarTitleDisplayMode(.inline)
  }
}

// MARK: - Get Address Info View

struct GetAddressInfoView: View {
  @EnvironmentObject var appState: AppState
  @StateObject private var viewModel = GetAddressInfoViewModel()

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Get Address Info")
            .font(.title2)
            .fontWeight(.bold)

          Text(
            "Query the balance and nonce for a Platform address of any type (P2PKH, P2SH, P2PQKH, P2PQSH). Enter it as bech32m (tdash1.../dash1...) or as the hex of its storage bytes."
          )
          .font(.body)
          .foregroundColor(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Input
        VStack(alignment: .leading, spacing: 8) {
          Text("Address")
            .font(.subheadline)
            .fontWeight(.medium)

          TextField("Enter bech32m or hex address", text: $viewModel.addressInput)
            .textFieldStyle(RoundedBorderTextFieldStyle())
            .autocapitalization(.none)
            .disableAutocorrection(true)

          HStack {
            Button("Use Bech32m Test") {
              viewModel.addressInput = GetAddressInfoViewModel.testBech32m
            }
            .font(.caption)
            .foregroundColor(.blue)

            Text("•")
              .foregroundColor(.secondary)

            Button("Use Hex Test") {
              viewModel.addressInput = GetAddressInfoViewModel.testAddressHex
            }
            .font(.caption)
            .foregroundColor(.blue)
          }

          // Format indicator
          if !viewModel.addressInput.isEmpty {
            VStack(alignment: .leading, spacing: 4) {
              HStack {
                Image(systemName: viewModel.detectedFormat.icon)
                  .foregroundColor(viewModel.detectedFormat.color)
                Text(viewModel.detectedFormat.description)
                  .font(.caption)
                  .foregroundColor(.secondary)
              }

              // The storage bytes Rust reads from a bech32m address
              switch viewModel.bech32mDecoding {
              case .success(let bytes)?:
                Text("Storage form: \(bytes.count) bytes")
                  .font(.caption2)
                  .foregroundColor(.secondary)
                Text("Hex: \(bytes.toHexString())")
                  .font(.caption2)
                  .foregroundColor(.secondary)
                  .lineLimit(1)
              case .failure(let error)?:
                Text("Error: \(error.localizedDescription)")
                  .font(.caption2)
                  .foregroundColor(.red)
              case nil:
                EmptyView()
              }
            }
          }
        }
        .padding(.horizontal)

        // Query Button
        Button {
          guard let sdk = appState.sdk else { return }
          Task { await viewModel.fetchAddressInfo(sdk: sdk) }
        } label: {
          HStack {
            if viewModel.isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
                .scaleEffect(0.8)
            } else {
              Image(systemName: "magnifyingglass")
            }
            Text(viewModel.isLoading ? "Fetching..." : "Fetch Address Info")
              .fontWeight(.semibold)
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(viewModel.isLoading || !viewModel.isFormValid ? Color.gray : Color.blue)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(
          viewModel.isLoading || !viewModel.isFormValid || appState.sdk == nil
        )
        .padding(.horizontal)

        // Result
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
            } else if let info = viewModel.result {
              VStack(alignment: .leading, spacing: 8) {
                let bech32mAddress = info.toBech32m(network: viewModel.resultNetwork) ?? info.addressHex

                ResultRow(label: "Address", value: bech32mAddress)
                BalanceRow(label: "Balance", credits: info.balance)
                ResultRow(label: "Nonce", value: "\(info.nonce)")
                ResultRow(label: "Found", value: info.isFound ? "Yes" : "No")
              }
              .padding()
              .background(Color.green.opacity(0.1))
              .cornerRadius(8)
            } else {
              HStack {
                Image(systemName: "questionmark.circle")
                  .foregroundColor(.orange)
                Text("Address not found on Platform")
                  .foregroundColor(.orange)
              }
              .padding()
              .background(Color.orange.opacity(0.1))
              .cornerRadius(8)
            }
          }
          .padding()
        }

        Spacer()
      }
    }
    .navigationTitle("Get Address Info")
    .navigationBarTitleDisplayMode(.inline)
  }
}

// MARK: - Get Addresses Infos View

struct GetAddressesInfosView: View {
  @EnvironmentObject var appState: AppState
  @StateObject private var viewModel = GetAddressesInfosViewModel()

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Get Addresses Infos")
            .font(.title2)
            .fontWeight(.bold)

          Text(
            "Query balance and nonce for multiple Platform addresses of any type. Enter one address per line, as bech32m or as the hex of its storage bytes (formats and types can be mixed)."
          )
          .font(.body)
          .foregroundColor(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Input
        VStack(alignment: .leading, spacing: 8) {
          Text("Addresses (one per line)")
            .font(.subheadline)
            .fontWeight(.medium)

          PlainTextEditor(text: $viewModel.addressesText, monospaced: false)
            .frame(height: 120)
            .overlay(
              RoundedRectangle(cornerRadius: 8)
                .stroke(Color.gray.opacity(0.3), lineWidth: 1)
            )

          HStack {
            Button("Use Bech32m Test") {
              viewModel.addressesText = GetAddressesInfosViewModel.testBech32mAddresses
            }
            .font(.caption)
            .foregroundColor(.blue)

            Text("•")
              .foregroundColor(.secondary)

            Button("Use Hex Test") {
              viewModel.addressesText = GetAddressesInfosViewModel.testHexAddresses
            }
            .font(.caption)
            .foregroundColor(.blue)
          }
        }
        .padding(.horizontal)

        // Query Button
        Button {
          guard let sdk = appState.sdk else { return }
          Task { await viewModel.fetchAddressesInfos(sdk: sdk) }
        } label: {
          HStack {
            if viewModel.isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
                .scaleEffect(0.8)
            } else {
              Image(systemName: "magnifyingglass")
            }
            Text(viewModel.isLoading ? "Fetching..." : "Fetch Addresses Infos")
              .fontWeight(.semibold)
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(viewModel.isLoading || !viewModel.isFormValid ? Color.gray : Color.blue)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(
          viewModel.isLoading || !viewModel.isFormValid || appState.sdk == nil
        )
        .padding(.horizontal)

        // Result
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
            } else if let result = viewModel.result {
              // The network of the SDK that ran the query, not the text typed
              let network = viewModel.resultNetwork

              VStack(alignment: .leading, spacing: 12) {
                HStack {
                  Text("Total: \(result.infos.count)")
                  Spacer()
                  Text("Found: \(result.foundAddresses.count)")
                    .foregroundColor(.green)
                  Text("Not Found: \(result.notFoundAddresses.count)")
                    .foregroundColor(.orange)
                }
                .font(.subheadline)
                .padding()
                .background(Color.gray.opacity(0.1))
                .cornerRadius(8)

                VStack(alignment: .leading, spacing: 4) {
                  Text("Total Balance")
                    .font(.subheadline)
                    .fontWeight(.medium)
                  Text("\(formatCredits(result.totalBalance)) credits")
                    .font(.caption)
                    .foregroundColor(.secondary)
                  Text("\(formatDash(result.totalBalance)) DASH")
                    .font(.caption)
                    .foregroundColor(.blue)
                }
                .padding(8)
                .background(Color.blue.opacity(0.05))
                .cornerRadius(6)

                ForEach(Array(result.infos.values), id: \.addressHex) { info in
                  let bech32mAddress = info.toBech32m(network: network) ?? info.addressHex

                  VStack(alignment: .leading, spacing: 4) {
                    HStack {
                      Image(
                        systemName: info.isFound ? "checkmark.circle.fill" : "questionmark.circle"
                      )
                      .foregroundColor(info.isFound ? .green : .orange)
                      Text(bech32mAddress)
                        .font(.caption)
                        .monospaced()
                        .lineLimit(1)
                    }
                    if info.isFound {
                      HStack {
                        VStack(alignment: .leading) {
                          Text("\(formatCredits(info.balance)) credits")
                          Text("\(formatDash(info.balance)) DASH")
                            .foregroundColor(.blue)
                        }
                        Spacer()
                        Text("Nonce: \(info.nonce)")
                      }
                      .font(.caption)
                      .foregroundColor(.secondary)
                    }
                  }
                  .padding(8)
                  .background(info.isFound ? Color.green.opacity(0.05) : Color.orange.opacity(0.05))
                  .cornerRadius(6)
                }
              }
            }
          }
          .padding()
        }

        Spacer()
      }
    }
    .navigationTitle("Get Addresses Infos")
    .navigationBarTitleDisplayMode(.inline)
  }
}

// MARK: - Get Trunk State View

struct GetTrunkStateView: View {
  @EnvironmentObject var appState: AppState
  @State private var isLoading = false
  @State private var result: PlatformTrunkState?
  @State private var errorMessage: String?
  @State private var showResult = false

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Get Trunk State")
            .font(.title2)
            .fontWeight(.bold)

          Text(
            "Fetch the trunk state of the address tree. This returns addresses at the top levels of the tree and leaf boundaries for subtrees that need further queries."
          )
          .font(.body)
          .foregroundColor(.secondary)

          Text("This is a low-level API used for privacy-preserving address synchronization.")
            .font(.caption)
            .foregroundColor(.orange)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Query Button
        Button(action: fetchTrunkState) {
          HStack {
            if isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
                .scaleEffect(0.8)
            } else {
              Image(systemName: "square.stack.3d.up")
            }
            Text(isLoading ? "Fetching..." : "Fetch Trunk State")
              .fontWeight(.semibold)
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(isLoading ? Color.gray : Color.blue)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(isLoading || appState.sdk == nil)
        .padding(.horizontal)

        // Result
        if showResult {
          VStack(alignment: .leading, spacing: 12) {
            Text("Result")
              .font(.headline)

            if let error = errorMessage {
              HStack {
                Image(systemName: "xmark.circle.fill")
                  .foregroundColor(.red)
                Text(error)
                  .foregroundColor(.red)
              }
              .padding()
              .background(Color.red.opacity(0.1))
              .cornerRadius(8)
            } else if let state = result {
              VStack(alignment: .leading, spacing: 16) {
                // Summary
                VStack(alignment: .leading, spacing: 8) {
                  HStack {
                    Label("Checkpoint Height", systemImage: "number.square")
                    Spacer()
                    Text("\(state.checkpointHeight)")
                      .fontWeight(.medium)
                  }

                  HStack {
                    Label("Elements", systemImage: "person.2")
                    Spacer()
                    Text("\(state.elements.count)")
                      .fontWeight(.medium)
                  }

                  HStack {
                    Label("Leaf Boundaries", systemImage: "leaf")
                    Spacer()
                    Text("\(state.leafBoundaries.count)")
                      .fontWeight(.medium)
                  }

                  if !state.elements.isEmpty {
                    VStack(alignment: .leading, spacing: 4) {
                      Text("Total Balance")
                        .font(.subheadline)
                      Text("\(formatCredits(state.totalBalance)) credits")
                        .fontWeight(.medium)
                      Text("\(formatDash(state.totalBalance)) DASH")
                        .foregroundColor(.blue)
                    }
                  }
                }
                .font(.subheadline)
                .padding()
                .background(Color.gray.opacity(0.1))
                .cornerRadius(8)

                // Elements section
                if !state.elements.isEmpty {
                  VStack(alignment: .leading, spacing: 8) {
                    Text("Elements (\(state.elements.count))")
                      .font(.subheadline)
                      .fontWeight(.semibold)

                    ForEach(Array(state.elements.enumerated()), id: \.offset) { index, element in
                      VStack(alignment: .leading, spacing: 4) {
                        Text("Key: \(element.keyHex.prefix(16))...")
                          .font(.caption)
                          .monospaced()
                        HStack {
                          Text("\(formatCredits(element.balance)) credits")
                          Spacer()
                          Text("Nonce: \(element.nonce)")
                        }
                        .font(.caption)
                        .foregroundColor(.secondary)
                      }
                      .padding(8)
                      .background(Color.green.opacity(0.05))
                      .cornerRadius(6)
                    }
                  }
                }

                // Leaf boundaries section
                if !state.leafBoundaries.isEmpty {
                  VStack(alignment: .leading, spacing: 8) {
                    Text("Leaf Boundaries (\(state.leafBoundaries.count)) - Tap to copy")
                      .font(.subheadline)
                      .fontWeight(.semibold)

                    Button(action: {
                      UIPasteboard.general.string = "\(state.checkpointHeight)"
                    }) {
                      HStack {
                        Text("Checkpoint Height: \(state.checkpointHeight)")
                          .font(.caption)
                        Image(systemName: "doc.on.doc")
                          .font(.caption2)
                      }
                    }
                    .buttonStyle(.plain)
                    .foregroundColor(.blue)

                    ForEach(Array(state.leafBoundaries.enumerated()), id: \.offset) {
                      index, boundary in
                      VStack(alignment: .leading, spacing: 6) {
                        HStack {
                          Text("Key:")
                            .font(.caption)
                            .frame(width: 40, alignment: .leading)
                          Button(action: {
                            UIPasteboard.general.string = boundary.keyHex
                          }) {
                            HStack(spacing: 4) {
                              Text(boundary.keyHex)
                                .font(.caption2)
                                .monospaced()
                                .lineLimit(1)
                                .truncationMode(.middle)
                              Image(systemName: "doc.on.doc")
                                .font(.caption2)
                            }
                          }
                          .buttonStyle(.plain)
                          .foregroundColor(.blue)
                        }

                        HStack {
                          Text("Hash:")
                            .font(.caption)
                            .frame(width: 40, alignment: .leading)
                          Button(action: {
                            UIPasteboard.general.string = boundary.hashHex
                          }) {
                            HStack(spacing: 4) {
                              Text(boundary.hashHex)
                                .font(.caption2)
                                .monospaced()
                                .lineLimit(1)
                                .truncationMode(.middle)
                              Image(systemName: "doc.on.doc")
                                .font(.caption2)
                            }
                          }
                          .buttonStyle(.plain)
                          .foregroundColor(.blue)
                        }

                        if boundary.estimatedCount > 0 {
                          Text("Est. count: \(boundary.estimatedCount)")
                            .font(.caption)
                            .foregroundColor(.secondary)
                        }

                        NavigationLink(
                          destination: GetBranchStateView(
                            keyHex: boundary.keyHex,
                            expectedHashHex: boundary.hashHex,
                            checkpointHeight: "\(state.checkpointHeight)",
                            depth: try? appState.sdk?.addresses.branchQueryDepth(
                              estimatedCount: boundary.estimatedCount
                            )
                          )
                        ) {
                          Label("Query this branch", systemImage: "arrow.branch")
                            .font(.caption)
                        }
                        .accessibilityIdentifier("addressQueries.trunk.queryBranch.\(index)")
                      }
                      .padding(8)
                      .frame(maxWidth: .infinity, alignment: .leading)
                      .background(Color.orange.opacity(0.05))
                      .cornerRadius(6)
                    }
                  }
                }
              }
            }
          }
          .padding()
        }

        Spacer()
      }
    }
    .navigationTitle("Get Trunk State")
    .navigationBarTitleDisplayMode(.inline)
  }

  private func fetchTrunkState() {
    guard let sdk = appState.sdk else { return }

    isLoading = true
    errorMessage = nil
    result = nil
    showResult = false

    Task {
      do {
        let trunkState = try sdk.addresses.getTrunkState()

        await MainActor.run {
          result = trunkState
          showResult = true
          isLoading = false
        }
      } catch {
        await MainActor.run {
          errorMessage = error.localizedDescription
          showResult = true
          isLoading = false
        }
      }
    }
  }
}

// MARK: - Get Branch State View

struct GetBranchStateView: View {
  @EnvironmentObject var appState: AppState
  @State private var keyHex: String = ""
  // The valid range comes from the platform version; the query rejects a
  // depth outside it.
  @State private var depth: String = "6"
  @State private var expectedHashHex: String = ""
  @State private var checkpointHeight: String = ""
  @State private var isLoading = false
  @State private var result: PlatformBranchState?
  @State private var errorMessage: String?
  @State private var showResult = false

  /// Empty fields (depth 6) by default; the trunk state view's "Query this
  /// branch" passes one leaf boundary's key and hash, the trunk's checkpoint
  /// height, and the depth Rust recommends for the boundary's estimated
  /// count, so nothing has to be copied by hand. Every field stays editable.
  init(
    keyHex: String = "",
    expectedHashHex: String = "",
    checkpointHeight: String = "",
    depth: UInt8? = nil
  ) {
    _keyHex = State(initialValue: keyHex)
    _expectedHashHex = State(initialValue: expectedHashHex)
    _checkpointHeight = State(initialValue: checkpointHeight)
    if let depth {
      _depth = State(initialValue: "\(depth)")
    }
  }

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Get Branch State")
            .font(.title2)
            .fontWeight(.bold)

          Text(
            "Query a specific branch of the address tree. Use leaf boundary info from a trunk state query."
          )
          .font(.body)
          .foregroundColor(.secondary)

          Text("This is a low-level API. Parameters come from trunk state leaf boundaries.")
            .font(.caption)
            .foregroundColor(.orange)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Inputs
        VStack(alignment: .leading, spacing: 16) {
          VStack(alignment: .leading, spacing: 4) {
            Text("Key (hex)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("Leaf boundary key from trunk state", text: $keyHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Depth")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("Query depth", text: $depth)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Expected Hash (hex, 64 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("Hash from leaf boundary info", text: $expectedHashHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Checkpoint Height")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("Height from trunk state", text: $checkpointHeight)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
          }
        }
        .padding(.horizontal)

        // Query Button
        Button(action: fetchBranchState) {
          HStack {
            if isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
                .scaleEffect(0.8)
            } else {
              Image(systemName: "arrow.branch")
            }
            Text(isLoading ? "Fetching..." : "Fetch Branch State")
              .fontWeight(.semibold)
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(isLoading || !isFormValid ? Color.gray : Color.blue)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(isLoading || !isFormValid || appState.sdk == nil)
        .padding(.horizontal)

        // Result
        if showResult {
          VStack(alignment: .leading, spacing: 12) {
            Text("Result")
              .font(.headline)

            if let error = errorMessage {
              HStack {
                Image(systemName: "xmark.circle.fill")
                  .foregroundColor(.red)
                Text(error)
                  .foregroundColor(.red)
              }
              .padding()
              .background(Color.red.opacity(0.1))
              .cornerRadius(8)
            } else if let state = result {
              VStack(alignment: .leading, spacing: 16) {
                // Summary
                VStack(alignment: .leading, spacing: 8) {
                  HStack {
                    Label("Elements", systemImage: "person.2")
                    Spacer()
                    Text("\(state.elements.count)")
                      .fontWeight(.medium)
                  }

                  HStack {
                    Label("Leaf Boundaries", systemImage: "leaf")
                    Spacer()
                    Text("\(state.leafBoundaries.count)")
                      .fontWeight(.medium)
                  }

                  if !state.elements.isEmpty {
                    VStack(alignment: .leading, spacing: 4) {
                      Text("Total Balance")
                        .font(.subheadline)
                      Text("\(formatCredits(state.totalBalance)) credits")
                        .fontWeight(.medium)
                      Text("\(formatDash(state.totalBalance)) DASH")
                        .foregroundColor(.blue)
                    }
                  }
                }
                .font(.subheadline)
                .padding()
                .background(Color.gray.opacity(0.1))
                .cornerRadius(8)

                // Elements section
                if !state.elements.isEmpty {
                  VStack(alignment: .leading, spacing: 8) {
                    Text("Elements (\(state.elements.count))")
                      .font(.subheadline)
                      .fontWeight(.semibold)

                    ForEach(Array(state.elements.enumerated()), id: \.offset) { _, element in
                      VStack(alignment: .leading, spacing: 4) {
                        Text("Key: \(element.keyHex.prefix(16))...")
                          .font(.caption)
                          .monospaced()
                        HStack {
                          Text("\(formatCredits(element.balance)) credits")
                          Spacer()
                          Text("Nonce: \(element.nonce)")
                        }
                        .font(.caption)
                        .foregroundColor(.secondary)
                      }
                      .padding(8)
                      .background(Color.green.opacity(0.05))
                      .cornerRadius(6)
                    }
                  }
                }

                // Leaf boundaries section
                if !state.leafBoundaries.isEmpty {
                  VStack(alignment: .leading, spacing: 8) {
                    Text("Leaf Boundaries (\(state.leafBoundaries.count)) - Tap to copy")
                      .font(.subheadline)
                      .fontWeight(.semibold)

                    ForEach(Array(state.leafBoundaries.enumerated()), id: \.offset) { _, boundary in
                      VStack(alignment: .leading, spacing: 6) {
                        HStack {
                          Text("Key:")
                            .font(.caption)
                            .frame(width: 40, alignment: .leading)
                          Button(action: {
                            UIPasteboard.general.string = boundary.keyHex
                          }) {
                            HStack(spacing: 4) {
                              Text(boundary.keyHex)
                                .font(.caption2)
                                .monospaced()
                                .lineLimit(1)
                                .truncationMode(.middle)
                              Image(systemName: "doc.on.doc")
                                .font(.caption2)
                            }
                          }
                          .buttonStyle(.plain)
                          .foregroundColor(.blue)
                        }

                        HStack {
                          Text("Hash:")
                            .font(.caption)
                            .frame(width: 40, alignment: .leading)
                          Button(action: {
                            UIPasteboard.general.string = boundary.hashHex
                          }) {
                            HStack(spacing: 4) {
                              Text(boundary.hashHex)
                                .font(.caption2)
                                .monospaced()
                                .lineLimit(1)
                                .truncationMode(.middle)
                              Image(systemName: "doc.on.doc")
                                .font(.caption2)
                            }
                          }
                          .buttonStyle(.plain)
                          .foregroundColor(.blue)
                        }

                        if boundary.estimatedCount > 0 {
                          Text("Est. count: \(boundary.estimatedCount)")
                            .font(.caption)
                            .foregroundColor(.secondary)
                        }
                      }
                      .padding(8)
                      .frame(maxWidth: .infinity, alignment: .leading)
                      .background(Color.orange.opacity(0.05))
                      .cornerRadius(6)
                    }
                  }
                }
              }
            }
          }
          .padding()
        }

        Spacer()
      }
    }
    .navigationTitle("Get Branch State")
    .navigationBarTitleDisplayMode(.inline)
  }

  private var isFormValid: Bool {
    return !keyHex.isEmpty && AddressValidator.validateHash(expectedHashHex)
      && UInt32(depth) != nil && UInt64(checkpointHeight) != nil
  }

  private func fetchBranchState() {
    guard let sdk = appState.sdk else { return }

    guard let keyData = Data(hexString: keyHex) else {
      errorMessage = "Invalid key hex"
      showResult = true
      return
    }

    guard let hashData = Data(hexString: expectedHashHex), hashData.count == 32 else {
      errorMessage = "Invalid expected hash hex (must be 64 hex characters = 32 bytes)"
      showResult = true
      return
    }

    // Only the number is parsed here; whether the depth is allowed is
    // decided by the query (Rust and the server), whose error is shown.
    guard let depthValue = UInt32(depth) else {
      errorMessage = "Depth must be a whole number"
      showResult = true
      return
    }

    guard let heightValue = UInt64(checkpointHeight) else {
      errorMessage = "Invalid checkpoint height"
      showResult = true
      return
    }

    isLoading = true
    errorMessage = nil
    result = nil
    showResult = false

    Task {
      do {
        let branchState = try sdk.addresses.getBranchState(
          key: keyData,
          depth: depthValue,
          expectedHash: hashData,
          checkpointHeight: heightValue
        )

        await MainActor.run {
          result = branchState
          showResult = true
          isLoading = false
        }
      } catch {
        await MainActor.run {
          errorMessage = error.localizedDescription
          showResult = true
          isLoading = false
        }
      }
    }
  }
}

// MARK: - Get Recent Balance Changes View

struct GetRecentBalanceChangesView: View {
  @EnvironmentObject var appState: AppState
  @State private var startHeightInput: String = "0"
  @State private var isLoading = false
  @State private var result: RecentBalanceChanges?
  @State private var errorMessage: String?
  @State private var showResult = false

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Get Recent Balance Changes")
            .font(.title2)
            .fontWeight(.bold)

          Text(
            "Fetch all address balance changes that occurred since the specified block height. Useful for syncing wallet balances after initial sync."
          )
          .font(.body)
          .foregroundColor(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Input
        VStack(alignment: .leading, spacing: 8) {
          Text("Start Block Height")
            .font(.subheadline)
            .fontWeight(.medium)

          TextField("Enter start block height", text: $startHeightInput)
            .textFieldStyle(RoundedBorderTextFieldStyle())
            .keyboardType(.numberPad)

          Text("Enter 0 to get all recent balance changes")
            .font(.caption)
            .foregroundColor(.secondary)
        }
        .padding(.horizontal)

        // Fetch Button
        Button(action: fetchRecentChanges) {
          HStack {
            if isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
            } else {
              Image(systemName: "arrow.triangle.2.circlepath")
            }
            Text(isLoading ? "Fetching..." : "Fetch Recent Changes")
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(Color.blue)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(isLoading || !isFormValid)
        .opacity((isLoading || !isFormValid) ? 0.6 : 1.0)
        .padding(.horizontal)

        // Result
        if showResult {
          if let error = errorMessage {
            VStack(alignment: .leading, spacing: 8) {
              Label("Error", systemImage: "exclamationmark.triangle.fill")
                .foregroundColor(.red)
                .font(.headline)
              Text(error)
                .font(.body)
                .foregroundColor(.red)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding()
            .background(Color.red.opacity(0.1))
            .cornerRadius(10)
            .padding(.horizontal)
          } else if let changes = result {
            // Get network from SDK (0 = mainnet, 1 = testnet)
            let network = appState.sdk?.network ?? .testnet
            RecentBalanceChangesResultView(changes: changes, network: network)
              .padding(.horizontal)
          }
        }

        Spacer()
      }
    }
    .navigationTitle("Recent Balance Changes")
    .navigationBarTitleDisplayMode(.inline)
  }

  private var isFormValid: Bool {
    return UInt64(startHeightInput) != nil
  }

  private func fetchRecentChanges() {
    guard let sdk = appState.sdk else { return }
    guard let startHeight = UInt64(startHeightInput) else {
      errorMessage = "Invalid start height"
      showResult = true
      return
    }

    isLoading = true
    errorMessage = nil
    result = nil
    showResult = false

    Task {
      do {
        let changes = try sdk.addresses.getRecentBalanceChanges(startHeight: startHeight)

        await MainActor.run {
          result = changes
          showResult = true
          isLoading = false
        }
      } catch {
        await MainActor.run {
          errorMessage = error.localizedDescription
          showResult = true
          isLoading = false
        }
      }
    }
  }
}

// MARK: - Recent Balance Changes Result View

struct RecentBalanceChangesResultView: View {
  let changes: RecentBalanceChanges
  let network: Network

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      // Summary
      VStack(alignment: .leading, spacing: 12) {
        Label("Summary", systemImage: "list.bullet.rectangle")
          .font(.headline)

        ResultRow(label: "Blocks", value: "\(changes.blocks.count)")
        ResultRow(label: "Total Changes", value: "\(changes.totalChangesCount)")

        if let range = changes.heightRange {
          ResultRow(label: "Height Range", value: "\(range.lowerBound) - \(range.upperBound)")
        }
      }
      .padding()
      .background(Color.gray.opacity(0.1))
      .cornerRadius(10)

      // Block-by-block details
      if !changes.blocks.isEmpty {
        VStack(alignment: .leading, spacing: 12) {
          Label("Balance Changes by Block", systemImage: "cube.fill")
            .font(.headline)

          ForEach(Array(changes.blocks.enumerated()), id: \.offset) { _, block in
            BlockBalanceChangesView(block: block, network: network)
          }
        }
      } else {
        Text("No balance changes found from the specified block height.")
          .font(.body)
          .foregroundColor(.secondary)
          .padding()
      }
    }
  }
}

struct BlockBalanceChangesView: View {
  let block: BlockBalanceChanges
  let network: Network

  @State private var isExpanded = false

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      Button(action: { isExpanded.toggle() }) {
        HStack {
          VStack(alignment: .leading, spacing: 4) {
            Text("Block \(block.blockHeight)")
              .font(.subheadline)
              .fontWeight(.semibold)
            Text("\(block.changes.count) change(s)")
              .font(.caption)
              .foregroundColor(.secondary)
          }
          Spacer()
          Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
            .foregroundColor(.secondary)
        }
        .padding()
        .background(Color.blue.opacity(0.1))
        .cornerRadius(8)
      }
      .buttonStyle(PlainButtonStyle())

      if isExpanded {
        ForEach(Array(block.changes.enumerated()), id: \.offset) { _, change in
          AddressBalanceChangeView(change: change, network: network)
        }
      }
    }
  }
}

struct AddressBalanceChangeView: View {
  let change: AddressBalanceChange
  let network: Network

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      // Address
      if let bech32m = change.toBech32m(network: network) {
        VStack(alignment: .leading, spacing: 2) {
          Text("Address")
            .font(.caption)
            .foregroundColor(.secondary)
          Text(bech32m)
            .font(.system(.caption, design: .monospaced))
            .lineLimit(1)
            .truncationMode(.middle)
        }
      } else {
        VStack(alignment: .leading, spacing: 2) {
          Text("Address (hex)")
            .font(.caption)
            .foregroundColor(.secondary)
          Text(change.addressHex)
            .font(.system(.caption, design: .monospaced))
            .lineLimit(1)
            .truncationMode(.middle)
        }
      }

      // Operation
      HStack {
        Text("Operation")
          .font(.caption)
          .foregroundColor(.secondary)
        Spacer()
        switch change.operation {
        case .setCredits(let credits):
          HStack(spacing: 4) {
            Image(systemName: "equal")
              .foregroundColor(.orange)
            Text("Set to \(formatCredits(credits))")
              .font(.caption)
              .fontWeight(.medium)
          }
        case .addToCredits(let credits):
          HStack(spacing: 4) {
            Image(systemName: "plus")
              .foregroundColor(.green)
            Text("Add \(formatCredits(credits))")
              .font(.caption)
              .fontWeight(.medium)
          }
        }
      }

      // Dash equivalent
      HStack {
        Spacer()
        Text("(\(formatDash(change.operation.credits)) DASH)")
          .font(.caption2)
          .foregroundColor(.blue)
      }
    }
    .padding()
    .background(Color.gray.opacity(0.05))
    .cornerRadius(8)
    .padding(.leading, 16)
  }
}

// MARK: - Get Compacted Balance Changes View

struct GetCompactedBalanceChangesView: View {
  @EnvironmentObject var appState: AppState
  @State private var startHeightInput: String = "0"
  @State private var isLoading = false
  @State private var result: CompactedBalanceChanges?
  @State private var errorMessage: String?
  @State private var showResult = false

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Get Compacted Balance Changes")
            .font(.title2)
            .fontWeight(.bold)

          Text(
            "Fetch compacted (merged) address balance changes since a block height. Compacted changes merge multiple blocks into ranges for efficient syncing."
          )
          .font(.body)
          .foregroundColor(.secondary)

          Text(
            "BlockAwareCreditOperation preserves per-block granularity for partial sync scenarios."
          )
          .font(.caption)
          .foregroundColor(.orange)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Input
        VStack(alignment: .leading, spacing: 8) {
          Text("Start Block Height")
            .font(.subheadline)
            .fontWeight(.medium)

          TextField("Enter start block height", text: $startHeightInput)
            .textFieldStyle(RoundedBorderTextFieldStyle())
            .keyboardType(.numberPad)

          Text("Enter 0 to get all compacted balance changes")
            .font(.caption)
            .foregroundColor(.secondary)
        }
        .padding(.horizontal)

        // Fetch Button
        Button(action: fetchCompactedChanges) {
          HStack {
            if isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
            } else {
              Image(systemName: "arrow.triangle.merge")
            }
            Text(isLoading ? "Fetching..." : "Fetch Compacted Changes")
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(Color.purple)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(isLoading || !isFormValid)
        .opacity((isLoading || !isFormValid) ? 0.6 : 1.0)
        .padding(.horizontal)

        // Result
        if showResult {
          if let error = errorMessage {
            VStack(alignment: .leading, spacing: 8) {
              Label("Error", systemImage: "exclamationmark.triangle.fill")
                .foregroundColor(.red)
                .font(.headline)
              Text(error)
                .font(.body)
                .foregroundColor(.red)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding()
            .background(Color.red.opacity(0.1))
            .cornerRadius(10)
            .padding(.horizontal)
          } else if let changes = result {
            // Get network from SDK
            let network = appState.sdk?.network ?? .testnet
            CompactedBalanceChangesResultView(changes: changes, network: network)
              .padding(.horizontal)
          }
        }

        Spacer()
      }
    }
    .navigationTitle("Compacted Balance Changes")
    .navigationBarTitleDisplayMode(.inline)
  }

  private var isFormValid: Bool {
    return UInt64(startHeightInput) != nil
  }

  private func fetchCompactedChanges() {
    guard let sdk = appState.sdk else { return }
    guard let startHeight = UInt64(startHeightInput) else {
      errorMessage = "Invalid start height"
      showResult = true
      return
    }

    isLoading = true
    errorMessage = nil
    result = nil
    showResult = false

    Task {
      do {
        let changes = try sdk.addresses.getCompactedBalanceChanges(startBlockHeight: startHeight)

        await MainActor.run {
          result = changes
          showResult = true
          isLoading = false
        }
      } catch {
        await MainActor.run {
          errorMessage = error.localizedDescription
          showResult = true
          isLoading = false
        }
      }
    }
  }
}

// MARK: - Compacted Balance Changes Result View

struct CompactedBalanceChangesResultView: View {
  let changes: CompactedBalanceChanges
  let network: Network

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      // Summary
      VStack(alignment: .leading, spacing: 12) {
        Label("Summary", systemImage: "list.bullet.rectangle")
          .font(.headline)

        ResultRow(label: "Ranges", value: "\(changes.ranges.count)")
        ResultRow(label: "Total Changes", value: "\(changes.totalChangesCount)")

        if let range = changes.heightRange {
          ResultRow(label: "Height Range", value: "\(range.lowerBound) - \(range.upperBound)")
        }
      }
      .padding()
      .background(Color.gray.opacity(0.1))
      .cornerRadius(10)

      // Range-by-range details
      if !changes.ranges.isEmpty {
        VStack(alignment: .leading, spacing: 12) {
          Label("Compacted Changes by Range", systemImage: "cube.fill")
            .font(.headline)

          ForEach(Array(changes.ranges.enumerated()), id: \.offset) { _, range in
            CompactedBlockRangeView(range: range, network: network)
          }
        }
      } else {
        Text("No compacted balance changes found from the specified block height.")
          .font(.body)
          .foregroundColor(.secondary)
          .padding()
      }
    }
  }
}

struct CompactedBlockRangeView: View {
  let range: CompactedBlockRange
  let network: Network

  @State private var isExpanded = false

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      Button(action: { isExpanded.toggle() }) {
        HStack {
          VStack(alignment: .leading, spacing: 4) {
            Text("Block \(range.startBlockHeight) - \(range.endBlockHeight)")
              .font(.subheadline)
              .fontWeight(.semibold)
            Text("\(range.changes.count) address(es)")
              .font(.caption)
              .foregroundColor(.secondary)
          }
          Spacer()
          Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
            .foregroundColor(.secondary)
        }
        .padding()
        .background(Color.purple.opacity(0.1))
        .cornerRadius(8)
      }
      .buttonStyle(PlainButtonStyle())

      if isExpanded {
        ForEach(Array(range.changes.enumerated()), id: \.offset) { _, change in
          CompactedAddressChangeView(change: change, network: network)
        }
      }
    }
  }
}

struct CompactedAddressChangeView: View {
  let change: CompactedAddressChange
  let network: Network

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      // Address
      if let bech32m = change.toBech32m(network: network) {
        VStack(alignment: .leading, spacing: 2) {
          Text("Address")
            .font(.caption)
            .foregroundColor(.secondary)
          Text(bech32m)
            .font(.system(.caption, design: .monospaced))
            .lineLimit(1)
            .truncationMode(.middle)
        }
      } else {
        VStack(alignment: .leading, spacing: 2) {
          Text("Address (hex)")
            .font(.caption)
            .foregroundColor(.secondary)
          Text(change.addressHex)
            .font(.system(.caption, design: .monospaced))
            .lineLimit(1)
            .truncationMode(.middle)
        }
      }

      // Operation
      VStack(alignment: .leading, spacing: 4) {
        switch change.operation {
        case .setCredits(let credits):
          HStack {
            Text("Operation")
              .font(.caption)
              .foregroundColor(.secondary)
            Spacer()
            HStack(spacing: 4) {
              Image(systemName: "equal")
                .foregroundColor(.orange)
              Text("Set to \(formatCredits(credits))")
                .font(.caption)
                .fontWeight(.medium)
            }
          }
          HStack {
            Spacer()
            Text("(\(formatDash(credits)) DASH)")
              .font(.caption2)
              .foregroundColor(.blue)
          }

        case .addToCreditsOperations(let entries):
          HStack {
            Text("Operation")
              .font(.caption)
              .foregroundColor(.secondary)
            Spacer()
            HStack(spacing: 4) {
              Image(systemName: "plus.square.on.square")
                .foregroundColor(.green)
              Text("\(entries.count) Add Operation(s)")
                .font(.caption)
                .fontWeight(.medium)
            }
          }

          // Show each add entry
          ForEach(Array(entries.enumerated()), id: \.offset) { _, entry in
            HStack {
              Text("Block \(entry.blockHeight)")
                .font(.caption2)
                .foregroundColor(.secondary)
              Spacer()
              VStack(alignment: .trailing) {
                Text("+\(formatCredits(entry.credits)) credits")
                  .font(.caption2)
                Text("+\(formatDash(entry.credits)) DASH")
                  .font(.caption2)
                  .foregroundColor(.blue)
              }
            }
            .padding(.leading, 16)
          }

          // Total
          HStack {
            Text("Total")
              .font(.caption)
              .fontWeight(.medium)
            Spacer()
            VStack(alignment: .trailing) {
              Text("\(formatCredits(change.operation.totalCredits)) credits")
                .font(.caption)
                .fontWeight(.medium)
              Text("\(formatDash(change.operation.totalCredits)) DASH")
                .font(.caption)
                .foregroundColor(.blue)
                .fontWeight(.semibold)
            }
          }
        }
      }
    }
    .padding()
    .background(Color.gray.opacity(0.05))
    .cornerRadius(8)
    .padding(.leading, 16)
  }
}

// MARK: - Transfer Address Funds View

struct TransferAddressFundsView: View {
  @EnvironmentObject var appState: AppState
  @StateObject private var viewModel = AddressTransferViewModel()

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Transfer Address Funds")
            .font(.title2)
            .fontWeight(.bold)

          Text(
            "Transfer credits between Platform addresses. This creates a state transition on-chain."
          )
          .font(.body)
          .foregroundColor(.secondary)

          Text(
            "⚠️ This is an on-chain transaction. Requires valid addresses with funds and correct private keys."
          )
          .font(.caption)
          .foregroundColor(.orange)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Input Address Section
        VStack(alignment: .leading, spacing: 12) {
          Text("Input (Source)")
            .font(.headline)
            .foregroundColor(.green)

          VStack(alignment: .leading, spacing: 4) {
            Text("Address (hex, 42 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("00...(21 bytes = 42 hex chars)", text: $viewModel.inputAddressHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Amount (credits)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("e.g., 1000000000", text: $viewModel.inputAmount)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
            if let amount = UInt64(viewModel.inputAmount), amount > 0 {
              Text("\(formatDash(amount)) DASH")
                .font(.caption)
                .foregroundColor(.blue)
            }
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Private Key (hex, 64 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            SecureField("32-byte private key as hex", text: $viewModel.inputPrivateKeyHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
            Text("Keep your private key secure!")
              .font(.caption)
              .foregroundColor(.red)
          }
        }
        .padding()
        .background(Color.green.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Output Address Section
        VStack(alignment: .leading, spacing: 12) {
          Text("Output (Destination)")
            .font(.headline)
            .foregroundColor(.blue)

          VStack(alignment: .leading, spacing: 4) {
            Text("Address (storage bytes, hex)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("00… or 02… (type byte and hash)", text: $viewModel.outputAddressHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Amount (credits)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("e.g., 500000000", text: $viewModel.outputAmount)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
            if let amount = UInt64(viewModel.outputAmount), amount > 0 {
              Text("\(formatDash(amount)) DASH")
                .font(.caption)
                .foregroundColor(.blue)
            }
          }
        }
        .padding()
        .background(Color.blue.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Info about fees
        VStack(alignment: .leading, spacing: 4) {
          HStack {
            Image(systemName: "info.circle")
            Text("Fee Info")
          }
          .font(.subheadline)
          .fontWeight(.medium)

          Text(
            "Network fees will be deducted from the input amount. The output amount should be less than input to cover fees."
          )
          .font(.caption)
          .foregroundColor(.secondary)
        }
        .padding()
        .background(Color.gray.opacity(0.1))
        .cornerRadius(10)
        .padding(.horizontal)

        // Transfer Button
        Button {
          guard let sdk = appState.sdk else { return }
          Task { await viewModel.executeTransfer(sdk: sdk) }
        } label: {
          HStack {
            if viewModel.isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
            } else {
              Image(systemName: "arrow.right.circle.fill")
            }
            Text(viewModel.isLoading ? "Transferring..." : "Execute Transfer")
              .fontWeight(.semibold)
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(viewModel.isLoading || !viewModel.isFormValid ? Color.gray : Color.orange)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(
          viewModel.isLoading || !viewModel.isFormValid || appState.sdk == nil
        )
        .padding(.horizontal)

        // Result
        if viewModel.showResult {
          VStack(alignment: .leading, spacing: 12) {
            Text("Result")
              .font(.headline)

            if let error = viewModel.errorMessage {
              HStack(alignment: .top) {
                Image(systemName: "xmark.circle.fill")
                  .foregroundColor(.red)
                Text(error)
                  .foregroundColor(.red)
              }
              .padding()
              .background(Color.red.opacity(0.1))
              .cornerRadius(8)
            } else if let result = viewModel.result {
              VStack(alignment: .leading, spacing: 12) {
                Label("Transfer Successful!", systemImage: "checkmark.circle.fill")
                  .foregroundColor(.green)
                  .font(.headline)

                Text("Updated Balances:")
                  .font(.subheadline)
                  .fontWeight(.medium)

                ForEach(Array(result.infos.values), id: \.addressHex) { info in
                  VStack(alignment: .leading, spacing: 4) {
                    Text(info.addressHex.prefix(20) + "...")
                      .font(.caption)
                      .monospaced()
                    HStack {
                      Text("\(formatCredits(info.balance)) credits")
                      Text("•")
                      Text("\(formatDash(info.balance)) DASH")
                        .foregroundColor(.blue)
                    }
                    .font(.caption)
                  }
                  .padding(8)
                  .background(Color.green.opacity(0.1))
                  .cornerRadius(6)
                }
              }
              .padding()
              .background(Color.green.opacity(0.05))
              .cornerRadius(8)
            }
          }
          .padding()
        }

        Spacer()
      }
    }
    .navigationTitle("Transfer Funds")
    .navigationBarTitleDisplayMode(.inline)
  }
}

// MARK: - Withdraw Address Funds View

struct WithdrawAddressFundsView: View {
  @EnvironmentObject var appState: AppState
  @StateObject private var viewModel = WithdrawAddressFundsViewModel()

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Withdraw Address Funds")
            .font(.title2)
            .fontWeight(.bold)

          Text(
            "Withdraw credits from Platform addresses to a Dash Core (L1) address. This creates a state transition on-chain."
          )
          .font(.body)
          .foregroundColor(.secondary)

          Text(
            "⚠️ This is an on-chain transaction. Requires valid Platform addresses with funds and correct private keys."
          )
          .font(.caption)
          .foregroundColor(.orange)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Input Address Section
        VStack(alignment: .leading, spacing: 12) {
          Text("Input (Source Platform Address)")
            .font(.headline)
            .foregroundColor(.green)

          VStack(alignment: .leading, spacing: 4) {
            Text("Address (hex, 42 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("00...(21 bytes = 42 hex chars)", text: $viewModel.inputAddressHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Amount (credits)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("e.g., 1000000000", text: $viewModel.inputAmount)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
            if let amount = UInt64(viewModel.inputAmount), amount > 0 {
              Text("\(formatDash(amount)) DASH")
                .font(.caption)
                .foregroundColor(.blue)
            }
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Private Key (hex, 64 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            SecureField("32-byte private key as hex", text: $viewModel.inputPrivateKeyHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
            Text("Keep your private key secure!")
              .font(.caption)
              .foregroundColor(.red)
          }
        }
        .padding()
        .background(Color.green.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Core Address Section
        VStack(alignment: .leading, spacing: 12) {
          Text("Core (L1) Address (Destination)")
            .font(.headline)
            .foregroundColor(.blue)

          VStack(alignment: .leading, spacing: 4) {
            Text("Dash Core Address (base58)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("e.g., yP8A3...", text: $viewModel.coreAddress)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
            Text("Base58-encoded Dash Core address (L1)")
              .font(.caption)
              .foregroundColor(.secondary)
          }
        }
        .padding()
        .background(Color.blue.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Optional Change Address
        VStack(alignment: .leading, spacing: 12) {
          Toggle("Use Change Address", isOn: $viewModel.useChangeAddress)
            .font(.headline)

          if viewModel.useChangeAddress {
            VStack(alignment: .leading, spacing: 4) {
              Text("Change Address (storage bytes, hex)")
                .font(.subheadline)
                .fontWeight(.medium)
              TextField("00… or 02… (type byte and hash)", text: $viewModel.changeAddressHex)
                .textFieldStyle(RoundedBorderTextFieldStyle())
                .autocapitalization(.none)
                .disableAutocorrection(true)
                .monospaced()
              Text("Platform address to receive change (optional)")
                .font(.caption)
                .foregroundColor(.secondary)
            }

            VStack(alignment: .leading, spacing: 4) {
              Text("Change Amount (credits)")
                .font(.subheadline)
                .fontWeight(.medium)
              TextField("Credits kept on the change address", text: $viewModel.changeAmount)
                .textFieldStyle(RoundedBorderTextFieldStyle())
                .keyboardType(.numberPad)
            }
          }
        }
        .padding()
        .background(Color.gray.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Advanced Options
        VStack(alignment: .leading, spacing: 12) {
          Text("Advanced Options")
            .font(.headline)

          VStack(alignment: .leading, spacing: 4) {
            Text("Core Fee Per Byte")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("e.g., \(WithdrawalFees.defaultCoreFeePerByte)", text: $viewModel.coreFeePerByte)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
            Text("0 means use default (\(WithdrawalFees.defaultCoreFeePerByte))")
              .font(.caption)
              .foregroundColor(.secondary)
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Pooling Strategy")
              .font(.subheadline)
              .fontWeight(.medium)
            Picker("Pooling", selection: $viewModel.poolingStrategy) {
              Text("Never").tag(Addresses.PoolingStrategy.never)
              Text("If Available").tag(Addresses.PoolingStrategy.ifAvailable)
              Text("Standard").tag(Addresses.PoolingStrategy.standard)
            }
            .pickerStyle(SegmentedPickerStyle())
          }
        }
        .padding()
        .background(Color.gray.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Info about fees
        VStack(alignment: .leading, spacing: 4) {
          HStack {
            Image(systemName: "info.circle")
            Text("Fee Info")
          }
          .font(.subheadline)
          .fontWeight(.medium)

          Text(
            "Network fees will be deducted from the input amount. Change (if any) will be sent to the change address if provided, otherwise it's lost."
          )
          .font(.caption)
          .foregroundColor(.secondary)
        }
        .padding()
        .background(Color.gray.opacity(0.1))
        .cornerRadius(10)
        .padding(.horizontal)

        // Withdraw Button
        Button {
          guard let sdk = appState.sdk else { return }
          Task { await viewModel.executeWithdrawal(sdk: sdk) }
        } label: {
          HStack {
            if viewModel.isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
            } else {
              Image(systemName: "arrow.down.circle.fill")
            }
            Text(viewModel.isLoading ? "Withdrawing..." : "Execute Withdrawal")
              .fontWeight(.semibold)
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(viewModel.isLoading || !viewModel.isFormValid ? Color.gray : Color.purple)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(
          viewModel.isLoading || !viewModel.isFormValid || appState.sdk == nil
        )
        .padding(.horizontal)

        // Result
        if viewModel.showResult {
          VStack(alignment: .leading, spacing: 12) {
            Text("Result")
              .font(.headline)

            if let error = viewModel.errorMessage {
              HStack(alignment: .top) {
                Image(systemName: "xmark.circle.fill")
                  .foregroundColor(.red)
                Text(error)
                  .foregroundColor(.red)
              }
              .padding()
              .background(Color.red.opacity(0.1))
              .cornerRadius(8)
            } else if let result = viewModel.result {
              VStack(alignment: .leading, spacing: 12) {
                Label("Withdrawal Successful!", systemImage: "checkmark.circle.fill")
                  .foregroundColor(.green)
                  .font(.headline)

                Text("Updated Balances:")
                  .font(.subheadline)
                  .fontWeight(.medium)

                ForEach(Array(result.infos.values), id: \.addressHex) { info in
                  VStack(alignment: .leading, spacing: 4) {
                    Text(info.addressHex.prefix(20) + "...")
                      .font(.caption)
                      .monospaced()
                    HStack {
                      Text("\(formatCredits(info.balance)) credits")
                      Text("•")
                      Text("\(formatDash(info.balance)) DASH")
                        .foregroundColor(.blue)
                    }
                    .font(.caption)
                  }
                  .padding(8)
                  .background(Color.green.opacity(0.1))
                  .cornerRadius(6)
                }
              }
              .padding()
              .background(Color.green.opacity(0.05))
              .cornerRadius(8)
            }
          }
          .padding()
        }

        Spacer()
      }
    }
    .navigationTitle("Withdraw Funds")
    .navigationBarTitleDisplayMode(.inline)
  }
}

// MARK: - Top Up Address From Asset Lock View

struct TopUpAddressFromAssetLockView: View {
  @EnvironmentObject var appState: AppState
  @StateObject private var viewModel = TopUpAddressFromAssetLockViewModel()

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Top Up Address (Asset Lock)")
            .font(.title2)
            .fontWeight(.bold)

          Text("Fund Platform addresses from a Dash Core asset lock (instant or chain lock).")
            .font(.body)
            .foregroundColor(.secondary)

          Text("⚠️ This requires proper asset lock proof data from Dash Core transactions.")
            .font(.caption)
            .foregroundColor(.orange)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Proof Type Selector
        VStack(alignment: .leading, spacing: 12) {
          Text("Asset Lock Proof Type")
            .font(.headline)

          Picker("Proof Type", selection: $viewModel.proofType) {
            Text("Instant Lock").tag(
              Addresses.AssetLockProofType.instant as Addresses.AssetLockProofType)
            Text("Chain Lock").tag(
              Addresses.AssetLockProofType.chain as Addresses.AssetLockProofType)
          }
          .pickerStyle(SegmentedPickerStyle())
        }
        .padding()
        .background(Color.gray.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Proof-specific fields
        if viewModel.proofType == Addresses.AssetLockProofType.instant {
          VStack(alignment: .leading, spacing: 12) {
            Text("Instant Lock Proof")
              .font(.headline)
              .foregroundColor(.blue)

            VStack(alignment: .leading, spacing: 4) {
              Text("Instant Lock (hex)")
                .font(.subheadline)
                .fontWeight(.medium)
              TextField("Instant lock bytes as hex", text: $viewModel.instantLockHex)
                .textFieldStyle(RoundedBorderTextFieldStyle())
                .autocapitalization(.none)
                .disableAutocorrection(true)
                .monospaced()
            }

            VStack(alignment: .leading, spacing: 4) {
              Text("Transaction (hex)")
                .font(.subheadline)
                .fontWeight(.medium)
              TextField("Transaction bytes as hex", text: $viewModel.transactionHex)
                .textFieldStyle(RoundedBorderTextFieldStyle())
                .autocapitalization(.none)
                .disableAutocorrection(true)
                .monospaced()
            }

            VStack(alignment: .leading, spacing: 4) {
              Text("Output Index")
                .font(.subheadline)
                .fontWeight(.medium)
              TextField("0", text: $viewModel.outputIndex)
                .textFieldStyle(RoundedBorderTextFieldStyle())
                .keyboardType(.numberPad)
            }
          }
          .padding()
          .background(Color.blue.opacity(0.05))
          .cornerRadius(10)
          .padding(.horizontal)
        } else {
          VStack(alignment: .leading, spacing: 12) {
            Text("Chain Lock Proof")
              .font(.headline)
              .foregroundColor(.purple)

            VStack(alignment: .leading, spacing: 4) {
              Text("Core Chain Locked Height")
                .font(.subheadline)
                .fontWeight(.medium)
              TextField("Block height", text: $viewModel.coreChainLockedHeight)
                .textFieldStyle(RoundedBorderTextFieldStyle())
                .keyboardType(.numberPad)
            }

            VStack(alignment: .leading, spacing: 4) {
              Text("Out Point (hex, 72 chars)")
                .font(.subheadline)
                .fontWeight(.medium)
              TextField("36 bytes = 72 hex chars (32 txid + 4 vout)", text: $viewModel.outPointHex)
                .textFieldStyle(RoundedBorderTextFieldStyle())
                .autocapitalization(.none)
                .disableAutocorrection(true)
                .monospaced()
            }
          }
          .padding()
          .background(Color.purple.opacity(0.05))
          .cornerRadius(10)
          .padding(.horizontal)
        }

        // Output Address
        VStack(alignment: .leading, spacing: 12) {
          Text("Output (Platform Address)")
            .font(.headline)
            .foregroundColor(.green)

          VStack(alignment: .leading, spacing: 4) {
            Text("Address (storage bytes, hex)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("00… or 02… (type byte and hash)", text: $viewModel.outputAddressHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Amount (credits, optional)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("0 = SDK calculates", text: $viewModel.outputAmount)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
            if let amount = UInt64(viewModel.outputAmount), amount > 0 {
              Text("\(formatDash(amount)) DASH")
                .font(.caption)
                .foregroundColor(.blue)
            }
          }
        }
        .padding()
        .background(Color.green.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Private Key
        VStack(alignment: .leading, spacing: 12) {
          Text("Asset Lock Private Key")
            .font(.headline)
            .foregroundColor(.red)

          VStack(alignment: .leading, spacing: 4) {
            Text("Private Key (hex, 64 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            SecureField("32-byte private key as hex", text: $viewModel.assetLockPrivateKeyHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
            Text("Keep your private key secure!")
              .font(.caption)
              .foregroundColor(.red)
          }
        }
        .padding()
        .background(Color.red.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Top Up Button
        Button {
          guard let sdk = appState.sdk else { return }
          Keyboard.close()
          Task { await viewModel.executeTopUp(sdk: sdk) }
        } label: {
          HStack {
            if viewModel.isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
            } else {
              Image(systemName: "arrow.up.circle.fill")
            }
            Text(viewModel.isLoading ? "Topping Up..." : "Execute Top Up")
              .fontWeight(.semibold)
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(viewModel.isLoading || !viewModel.isFormValid ? Color.gray : Color.orange)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(
          viewModel.isLoading || !viewModel.isFormValid || appState.sdk == nil
            || !viewModel.permitsTopUp
        )
        .padding(.horizontal)

        // Result
        if viewModel.showResult {
          VStack(alignment: .leading, spacing: 12) {
            Text("Result")
              .font(.headline)

            if let error = viewModel.errorMessage {
              HStack(alignment: .top) {
                Image(systemName: "xmark.circle.fill")
                  .foregroundColor(.red)
                Text(error)
                  .foregroundColor(.red)
              }
              .padding()
              .background(Color.red.opacity(0.1))
              .cornerRadius(8)
              if let failure = viewModel.paymentFailure {
                ReleasePaymentHoldButton(failure: failure) {
                  viewModel.releasePaymentHold()
                }
              }
            } else if let result = viewModel.result {
              VStack(alignment: .leading, spacing: 12) {
                Label("Top Up Successful!", systemImage: "checkmark.circle.fill")
                  .foregroundColor(.green)
                  .font(.headline)

                Text("Updated Balances:")
                  .font(.subheadline)
                  .fontWeight(.medium)

                ForEach(Array(result.infos.values), id: \.addressHex) { info in
                  VStack(alignment: .leading, spacing: 4) {
                    Text(info.addressHex.prefix(20) + "...")
                      .font(.caption)
                      .monospaced()
                    HStack {
                      Text("\(formatCredits(info.balance)) credits")
                      Text("•")
                      Text("\(formatDash(info.balance)) DASH")
                        .foregroundColor(.blue)
                    }
                    .font(.caption)
                  }
                  .padding(8)
                  .background(Color.green.opacity(0.1))
                  .cornerRadius(6)
                }
              }
              .padding()
              .background(Color.green.opacity(0.05))
              .cornerRadius(8)
            }
          }
          .padding()
        }

        Spacer()
      }
    }
    .navigationTitle("Top Up Address")
    .navigationBarTitleDisplayMode(.inline)
  }
}

// MARK: - Top Up Identity From Addresses View

struct TopUpIdentityFromAddressesView: View {
  @EnvironmentObject var appState: AppState

  @State private var identityId: String = ""
  @State private var inputAddressHex: String = ""
  @State private var inputAmount: String = ""
  @State private var inputNonce: String = "0"
  @State private var inputPrivateKeyHex: String = ""

  @State private var isLoading = false
  @State private var result: (identityBalance: UInt64, addressInfos: PlatformAddressInfosResult)?
  @State private var errorMessage: String?
  @State private var showResult = false

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Top Up Identity (From Addresses)")
            .font(.title2)
            .fontWeight(.bold)

          Text("Top up an identity using Platform address balances.")
            .font(.body)
            .foregroundColor(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Identity ID
        VStack(alignment: .leading, spacing: 12) {
          Text("Identity ID")
            .font(.headline)
            .foregroundColor(.blue)

          VStack(alignment: .leading, spacing: 4) {
            Text("Base58-encoded Identity ID")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("e.g., 5Xy...", text: $identityId)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
          }
        }
        .padding()
        .background(Color.blue.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Input Address
        VStack(alignment: .leading, spacing: 12) {
          Text("Input Address")
            .font(.headline)
            .foregroundColor(.green)

          VStack(alignment: .leading, spacing: 4) {
            Text("Address (hex, 42 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("00...(21 bytes = 42 hex chars)", text: $inputAddressHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Amount (credits)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("0", text: $inputAmount)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
            if let amount = UInt64(inputAmount), amount > 0 {
              Text("\(formatDash(amount)) DASH")
                .font(.caption)
                .foregroundColor(.blue)
            }
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Nonce (0 = auto-fetch)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("0", text: $inputNonce)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Private Key (hex, 64 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            SecureField("32-byte private key as hex", text: $inputPrivateKeyHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
            Text("Keep your private key secure!")
              .font(.caption)
              .foregroundColor(.red)
          }
        }
        .padding()
        .background(Color.green.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Execute Button
        Button(action: executeTopUp) {
          HStack {
            if isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
            } else {
              Image(systemName: "arrow.up.circle.fill")
            }
            Text(isLoading ? "Topping Up..." : "Execute Top Up")
              .fontWeight(.semibold)
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(isLoading || !isFormValid ? Color.gray : Color.orange)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(isLoading || !isFormValid || appState.sdk == nil)
        .padding(.horizontal)

        // Result
        if showResult {
          VStack(alignment: .leading, spacing: 12) {
            Text("Result")
              .font(.headline)

            if let error = errorMessage {
              HStack(alignment: .top) {
                Image(systemName: "xmark.circle.fill")
                  .foregroundColor(.red)
                Text(error)
                  .foregroundColor(.red)
              }
              .padding()
              .background(Color.red.opacity(0.1))
              .cornerRadius(8)
            } else if let result = result {
              VStack(alignment: .leading, spacing: 12) {
                Label("Top Up Successful!", systemImage: "checkmark.circle.fill")
                  .foregroundColor(.green)
                  .font(.headline)

                VStack(alignment: .leading, spacing: 4) {
                  Text("Identity Balance:")
                    .font(.subheadline)
                    .fontWeight(.medium)
                  HStack {
                    Text("\(formatCredits(result.identityBalance)) credits")
                    Text("•")
                    Text("\(formatDash(result.identityBalance)) DASH")
                      .foregroundColor(.blue)
                  }
                  .font(.caption)
                }
                .padding(8)
                .background(Color.green.opacity(0.1))
                .cornerRadius(6)

                Text("Updated Address Balances:")
                  .font(.subheadline)
                  .fontWeight(.medium)

                ForEach(Array(result.addressInfos.infos.values), id: \.addressHex) { info in
                  VStack(alignment: .leading, spacing: 4) {
                    Text(info.addressHex.prefix(20) + "...")
                      .font(.caption)
                      .monospaced()
                    HStack {
                      Text("\(formatCredits(info.balance)) credits")
                      Text("•")
                      Text("\(formatDash(info.balance)) DASH")
                        .foregroundColor(.blue)
                    }
                    .font(.caption)
                  }
                  .padding(8)
                  .background(Color.green.opacity(0.1))
                  .cornerRadius(6)
                }
              }
              .padding()
              .background(Color.green.opacity(0.05))
              .cornerRadius(8)
            }
          }
          .padding()
        }

        Spacer()
      }
    }
    .navigationTitle("Top Up Identity")
    .navigationBarTitleDisplayMode(.inline)
  }

  private var isFormValid: Bool {
    IdentityTopUpFromAddressesValidator.validate(
      identityId: identityId,
      inputAddressHex: inputAddressHex,
      inputPrivateKeyHex: inputPrivateKeyHex,
      amount: inputAmount
    ).isValid
  }

  private func executeTopUp() {
    guard let sdk = appState.sdk else { return }

    guard let inputAddressData = Data(hexString: inputAddressHex),
      let privateKeyData = Data(hexString: inputPrivateKeyHex),
      let amount = UInt64(inputAmount),
      let nonce = UInt32(inputNonce)
    else {
      errorMessage = "Invalid input data"
      showResult = true
      return
    }

    isLoading = true
    errorMessage = nil
    result = nil
    showResult = false

    Task { @MainActor in
      do {
        let inputs = [
          Addresses.AddressTransferInput(
            addressBytes: inputAddressData,
            amount: amount,
            nonce: nonce,
            privateKey: privateKeyData
          )
        ]

        let result = try await sdk.addresses.topUpIdentityFromAddresses(
          identityId: identityId,
          inputs: inputs
        )

        self.result = result
        showResult = true
        isLoading = false
      } catch {
        errorMessage = error.localizedDescription
        showResult = true
        isLoading = false
      }
    }
  }
}

// MARK: - Transfer Identity To Addresses View

struct TransferIdentityToAddressesView: View {
  @EnvironmentObject var appState: AppState
  @EnvironmentObject var walletManager: PlatformWalletManager
  @Environment(\.modelContext) private var modelContext
  @Query private var identities: [PersistentIdentity]

  @State private var identityId: String = ""
  @State private var outputAddressText: String = ""
  @State private var outputAmount: String = ""
  @State private var identityPrivateKeyHex: String = ""
  @State private var publicKeyId: String = "0"

  @State private var isLoading = false
  @State private var result: (identityBalance: UInt64, addressInfos: PlatformAddressInfosResult?)?
  @State private var errorMessage: String?
  /// The last transfer's failure. While it holds its slot (the transfer may
  /// have gone through) the form sends no other one.
  @State private var paymentFailure: PaymentFailure?
  @State private var showResult = false

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Transfer Identity → Addresses")
            .font(.title2)
            .fontWeight(.bold)

          Text("Transfer credits from an identity to Platform addresses.")
            .font(.body)
            .foregroundColor(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Identity ID
        VStack(alignment: .leading, spacing: 12) {
          Text("Identity ID")
            .font(.headline)
            .foregroundColor(.blue)

          VStack(alignment: .leading, spacing: 4) {
            Text("Base58-encoded Identity ID")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("e.g., 5Xy...", text: $identityId)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
          }
        }
        .padding()
        .background(Color.blue.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Output Address
        VStack(alignment: .leading, spacing: 12) {
          Text("Output Address")
            .font(.headline)
            .foregroundColor(.green)

          VStack(alignment: .leading, spacing: 4) {
            Text("Address (any type)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("dash1…, tdash1… or storage bytes in hex", text: $outputAddressText)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
              .accessibilityIdentifier("transferIdentityToAddresses.outputAddress")
            if !outputAddressText.isEmpty && outputAddress == nil {
              Text("This is not a Platform address on this network.")
                .font(.caption)
                .foregroundColor(.red)
                .accessibilityIdentifier("transferIdentityToAddresses.addressProblem")
            }
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Amount (credits)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("0", text: $outputAmount)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
            if let amount = UInt64(outputAmount), amount > 0 {
              Text("\(formatDash(amount)) DASH")
                .font(.caption)
                .foregroundColor(.blue)
            }
          }
        }
        .padding()
        .background(Color.green.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Identity Private Key
        VStack(alignment: .leading, spacing: 12) {
          Text("Identity Private Key")
            .font(.headline)
            .foregroundColor(.red)

          VStack(alignment: .leading, spacing: 4) {
            Text(signingNote)
              .font(.caption)
              .foregroundColor(.secondary)
              .accessibilityIdentifier("transferIdentityToAddresses.signingNote")
            Text("ECDSA Private Key (hex, 64 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            SecureField("32-byte private key as hex", text: $identityPrivateKeyHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
            Text("Keep your private key secure!")
              .font(.caption)
              .foregroundColor(.red)
          }

          if !walletSigns {
            VStack(alignment: .leading, spacing: 4) {
              Text("Public Key ID (0 = auto-select TRANSFER key)")
                .font(.subheadline)
                .fontWeight(.medium)
              TextField("0", text: $publicKeyId)
                .textFieldStyle(RoundedBorderTextFieldStyle())
                .keyboardType(.numberPad)
            }
          }
        }
        .padding()
        .background(Color.red.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Execute Button
        Button(action: executeTransfer) {
          HStack {
            if isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
            } else {
              Image(systemName: "arrow.right.circle.fill")
            }
            Text(isLoading ? "Transferring..." : "Execute Transfer")
              .fontWeight(.semibold)
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(isLoading || !isFormValid || !permitsTransfer ? Color.gray : Color.orange)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(isLoading || !isFormValid || !permitsTransfer || appState.sdk == nil)
        .padding(.horizontal)

        // Result
        if showResult {
          VStack(alignment: .leading, spacing: 12) {
            Text("Result")
              .font(.headline)

            if let error = errorMessage {
              HStack(alignment: .top) {
                Image(systemName: "xmark.circle.fill")
                  .foregroundColor(.red)
                Text(error)
                  .foregroundColor(.red)
              }
              .padding()
              .background(Color.red.opacity(0.1))
              .cornerRadius(8)
              if let paymentFailure {
                ReleasePaymentHoldButton(failure: paymentFailure) {
                  self.paymentFailure = nil
                  errorMessage = nil
                  showResult = false
                }
              }
            } else if let result = result {
              VStack(alignment: .leading, spacing: 12) {
                Label("Transfer Successful!", systemImage: "checkmark.circle.fill")
                  .foregroundColor(.green)
                  .font(.headline)

                VStack(alignment: .leading, spacing: 4) {
                  Text("Identity Balance:")
                    .font(.subheadline)
                    .fontWeight(.medium)
                  HStack {
                    Text("\(formatCredits(result.identityBalance)) credits")
                    Text("•")
                    Text("\(formatDash(result.identityBalance)) DASH")
                      .foregroundColor(.blue)
                  }
                  .font(.caption)
                }
                .padding(8)
                .background(Color.green.opacity(0.1))
                .cornerRadius(6)

                if let addressInfos = result.addressInfos {
                  Text("Updated Address Balances:")
                    .font(.subheadline)
                    .fontWeight(.medium)

                  ForEach(Array(addressInfos.infos.values), id: \.addressHex) { info in
                    VStack(alignment: .leading, spacing: 4) {
                      Text(info.addressHex.prefix(20) + "...")
                        .font(.caption)
                        .monospaced()
                      HStack {
                        Text("\(formatCredits(info.balance)) credits")
                        Text("•")
                        Text("\(formatDash(info.balance)) DASH")
                          .foregroundColor(.blue)
                      }
                      .font(.caption)
                    }
                    .padding(8)
                    .background(Color.green.opacity(0.1))
                    .cornerRadius(6)
                  }
                }
              }
              .padding()
              .background(Color.green.opacity(0.05))
              .cornerRadius(8)
            }
          }
          .padding()
        }

        Spacer()
      }
    }
    .navigationTitle("Transfer Identity → Addresses")
    .navigationBarTitleDisplayMode(.inline)
    // The transfer's state lives in this view, so a fresh form would offer a
    // second transfer: there is no way back while one runs, or while its result
    // is not confirmed. The other tabs stay reachable to check it, and
    // `ReleasePaymentHoldButton` gives the way back.
    .navigationBarBackButtonHidden(isLoading || !permitsTransfer)
  }

  /// The storage bytes of the address to pay, read by Rust.
  private var outputAddress: Data? {
    PlatformRecipientInput.storageBytesOfFullAddress(from: outputAddressText, network: appState.currentNetwork)
  }

  /// The loaded wallet that holds the identity and its keys, if any.
  private var identityWallet: (id: Identifier, wallet: ManagedPlatformWallet)? {
    let typed = identityId.trimmingCharacters(in: .whitespacesAndNewlines)
    guard let id = Data.identifier(fromBase58: typed),
      let identity = identities.first(where: {
        $0.identityId == id && $0.network == appState.currentNetwork
      }),
      let walletId = identity.wallet?.walletId,
      let wallet = walletManager.wallet(for: walletId)
    else { return nil }
    return (id, wallet)
  }

  /// A pasted key signs; without one the wallet that holds the identity does.
  private var walletSigns: Bool {
    identityPrivateKeyHex.isEmpty && identityWallet != nil
  }

  private var signingNote: String {
    if identityWallet != nil {
      return "This identity is in a wallet on this device. Leave the key empty and the wallet signs with the identity's own key, of any type."
    }
    return "This identity is not in a loaded wallet on this device, so paste its private key. Only a classical ECDSA key can be pasted: for an identity with post-quantum keys, load its wallet on this device first."
  }

  private var isFormValid: Bool {
    IdentityTransferToAddressesValidator.validate(
      identityId: identityId,
      outputAddressHex: outputAddress?.toHexString() ?? "",
      identityPrivateKeyHex: walletSigns ? nil : identityPrivateKeyHex,
      amount: outputAmount
    ).isValid
  }

  private var permitsTransfer: Bool {
    PaymentFailure.permitsFreshPayment(after: paymentFailure)
  }

  private func executeTransfer() {
    guard !isLoading, permitsTransfer else { return }
    Keyboard.close()
    guard let outputAddress, let amount = UInt64(outputAmount) else {
      errorMessage = "Invalid input data"
      showResult = true
      return
    }
    if walletSigns, let (id, wallet) = identityWallet {
      let signer = KeychainSigner(
        modelContainer: modelContext.container, network: appState.currentNetwork)
      submit {
        let balance = try await wallet.transferCreditsToAddresses(
          fromIdentityId: id,
          destinations: [
            PlatformAddressDestinationCredit(
              destination: PlatformAddressDestination(storageBytes: outputAddress),
              credits: amount
            )
          ],
          signer: signer
        )
        return (balance, nil)
      }
      return
    }

    guard let sdk = appState.sdk,
      let privateKeyData = Data(hexString: identityPrivateKeyHex),
      let pkId = UInt32(publicKeyId)
    else {
      errorMessage = "Invalid input data"
      showResult = true
      return
    }
    let identityId = identityId
    submit {
      let result = try await sdk.addresses.transferCreditsToAddresses(
        identityId: identityId,
        outputs: [Addresses.AddressTransferOutput(addressBytes: outputAddress, amount: amount)],
        identityPrivateKey: privateKeyData,
        publicKeyId: pkId
      )
      return (result.identityBalance, result.addressInfos)
    }
  }

  private func submit(
    _ transfer: @escaping @MainActor () async throws -> (UInt64, PlatformAddressInfosResult?)
  ) {
    isLoading = true
    errorMessage = nil
    result = nil
    showResult = false

    Task { @MainActor in
      do {
        let (balance, addressInfos) = try await transfer()
        paymentFailure = nil
        result = (balance, addressInfos)
      } catch {
        paymentFailure = PaymentFailure.keptAfter(paymentFailure, error: error)
        errorMessage =
          PaymentFailure.ofPayment(error)?.message ?? PlatformRefusalText.describe(error)
      }
      showResult = true
      isLoading = false
    }
  }
}

// MARK: - Create Identity From Addresses View

struct CreateIdentityFromAddressesView: View {
  /// This form signs with pasted ECDSA keys, and the call under it takes no others.
  static let classicalKeysNote =
    "This form takes classical ECDSA keys and P2PKH funding addresses only. From protocol version 16 a new identity needs post-quantum keys, which cannot be pasted here: use Identities → Create Identity and fund it from a Platform account instead."

  @EnvironmentObject var appState: AppState

  @State private var identityId: String = ""
  @State private var inputAddressHex: String = ""
  @State private var inputAmount: String = ""
  @State private var inputNonce: String = "0"
  @State private var inputPrivateKeyHex: String = ""
  @State private var useChangeAddress: Bool = false
  @State private var changeAddressText: String = ""
  @State private var changeAmount: String = ""
  @State private var identityPrivateKeyHex: String = ""

  @State private var isLoading = false
  @State private var result:
    (identityHandle: OpaquePointer, addressInfos: PlatformAddressInfosResult)?
  @State private var errorMessage: String?
  @State private var showResult = false

  var body: some View {
    ScrollView {
      VStack(spacing: 20) {
        // Header
        VStack(alignment: .leading, spacing: 8) {
          Text("Create Identity (From Addresses)")
            .font(.title2)
            .fontWeight(.bold)

          Text("Create a new identity funded by Platform address balances.")
            .font(.body)
            .foregroundColor(.secondary)

          Text(Self.classicalKeysNote)
            .font(.callout)
            .foregroundColor(.orange)
            .accessibilityIdentifier("createIdentityFromAddresses.classicalKeysNote")
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()

        // Identity ID
        VStack(alignment: .leading, spacing: 12) {
          Text("Identity ID")
            .font(.headline)
            .foregroundColor(.blue)

          VStack(alignment: .leading, spacing: 4) {
            Text("Base58-encoded Identity ID (must have public keys)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("e.g., 5Xy...", text: $identityId)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
            Text("The identity must be prepared with public keys before creation.")
              .font(.caption)
              .foregroundColor(.secondary)
          }
        }
        .padding()
        .background(Color.blue.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Input Address
        VStack(alignment: .leading, spacing: 12) {
          Text("Input Address (Funding)")
            .font(.headline)
            .foregroundColor(.green)

          VStack(alignment: .leading, spacing: 4) {
            Text("P2PKH Address (hex, 42 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("00...(21 bytes = 42 hex chars)", text: $inputAddressHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Amount (credits)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("0", text: $inputAmount)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
            if let amount = UInt64(inputAmount), amount > 0 {
              Text("\(formatDash(amount)) DASH")
                .font(.caption)
                .foregroundColor(.blue)
            }
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Nonce (required)")
              .font(.subheadline)
              .fontWeight(.medium)
            TextField("0", text: $inputNonce)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .keyboardType(.numberPad)
          }

          VStack(alignment: .leading, spacing: 4) {
            Text("Private Key (hex, 64 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            SecureField("32-byte private key as hex", text: $inputPrivateKeyHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
            Text("Keep your private key secure!")
              .font(.caption)
              .foregroundColor(.red)
          }
        }
        .padding()
        .background(Color.green.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Change Address
        VStack(alignment: .leading, spacing: 12) {
          Toggle("Use Change Address", isOn: $useChangeAddress)
            .font(.headline)

          if useChangeAddress {
            VStack(alignment: .leading, spacing: 4) {
              Text("Change Address (any type)")
                .font(.subheadline)
                .fontWeight(.medium)
              TextField("dash1…, tdash1… or storage bytes in hex", text: $changeAddressText)
                .textFieldStyle(RoundedBorderTextFieldStyle())
                .autocapitalization(.none)
                .disableAutocorrection(true)
                .monospaced()
            }

            VStack(alignment: .leading, spacing: 4) {
              Text("Change Amount (credits, optional)")
                .font(.subheadline)
                .fontWeight(.medium)
              TextField("0 = SDK calculates", text: $changeAmount)
                .textFieldStyle(RoundedBorderTextFieldStyle())
                .keyboardType(.numberPad)
            }
          }
        }
        .padding()
        .background(Color.purple.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Identity Private Key
        VStack(alignment: .leading, spacing: 12) {
          Text("Identity Private Key")
            .font(.headline)
            .foregroundColor(.red)

          VStack(alignment: .leading, spacing: 4) {
            Text("Private Key (hex, 64 chars)")
              .font(.subheadline)
              .fontWeight(.medium)
            SecureField("32-byte private key as hex", text: $identityPrivateKeyHex)
              .textFieldStyle(RoundedBorderTextFieldStyle())
              .autocapitalization(.none)
              .disableAutocorrection(true)
              .monospaced()
            Text("Keep your private key secure!")
              .font(.caption)
              .foregroundColor(.red)
          }
        }
        .padding()
        .background(Color.red.opacity(0.05))
        .cornerRadius(10)
        .padding(.horizontal)

        // Execute Button
        Button(action: executeCreate) {
          HStack {
            if isLoading {
              ProgressView()
                .progressViewStyle(CircularProgressViewStyle(tint: .white))
            } else {
              Image(systemName: "plus.circle.fill")
            }
            Text(isLoading ? "Creating..." : "Execute Create")
              .fontWeight(.semibold)
          }
          .frame(maxWidth: .infinity)
          .padding()
          .background(isLoading || !isFormValid ? Color.gray : Color.orange)
          .foregroundColor(.white)
          .cornerRadius(10)
        }
        .disabled(isLoading || !isFormValid || appState.sdk == nil)
        .padding(.horizontal)

        // Result
        if showResult {
          VStack(alignment: .leading, spacing: 12) {
            Text("Result")
              .font(.headline)

            if let error = errorMessage {
              HStack(alignment: .top) {
                Image(systemName: "xmark.circle.fill")
                  .foregroundColor(.red)
                Text(error)
                  .foregroundColor(.red)
              }
              .padding()
              .background(Color.red.opacity(0.1))
              .cornerRadius(8)
            } else if let result = result {
              VStack(alignment: .leading, spacing: 12) {
                Label("Identity Created Successfully!", systemImage: "checkmark.circle.fill")
                  .foregroundColor(.green)
                  .font(.headline)

                Text("Identity handle created. Updated Address Balances:")
                  .font(.subheadline)
                  .fontWeight(.medium)

                ForEach(Array(result.addressInfos.infos.values), id: \.addressHex) { info in
                  VStack(alignment: .leading, spacing: 4) {
                    Text(info.addressHex.prefix(20) + "...")
                      .font(.caption)
                      .monospaced()
                    HStack {
                      Text("\(formatCredits(info.balance)) credits")
                      Text("•")
                      Text("\(formatDash(info.balance)) DASH")
                        .foregroundColor(.blue)
                    }
                    .font(.caption)
                  }
                  .padding(8)
                  .background(Color.green.opacity(0.1))
                  .cornerRadius(6)
                }

                Text("⚠️ Note: Identity handle must be freed using dash_sdk_identity_destroy")
                  .font(.caption)
                  .foregroundColor(.orange)
              }
              .padding()
              .background(Color.green.opacity(0.05))
              .cornerRadius(8)
            }
          }
          .padding()
        }

        Spacer()
      }
    }
    .navigationTitle("Create Identity")
    .navigationBarTitleDisplayMode(.inline)
  }

  /// The storage bytes of the change address, read by Rust.
  private var changeAddress: Data? {
    PlatformRecipientInput.storageBytesOfFullAddress(from: changeAddressText, network: appState.currentNetwork)
  }

  private var isFormValid: Bool {
    IdentityCreateFromAddressesValidator.validate(
      identityId: identityId,
      inputAddressHex: inputAddressHex,
      inputPrivateKeyHex: inputPrivateKeyHex,
      identityPrivateKeyHex: identityPrivateKeyHex,
      amount: inputAmount,
      nonce: inputNonce,
      useChangeAddress: useChangeAddress,
      changeAddressHex: changeAddress?.toHexString() ?? ""
    ).isValid
  }

  private func executeCreate() {
    guard let sdk = appState.sdk else { return }

    guard let inputAddressData = Data(hexString: inputAddressHex),
      let inputPrivateKeyData = Data(hexString: inputPrivateKeyHex),
      let identityPrivateKeyData = Data(hexString: identityPrivateKeyHex),
      let amount = UInt64(inputAmount),
      let nonce = UInt32(inputNonce)
    else {
      errorMessage = "Invalid input data"
      showResult = true
      return
    }

    isLoading = true
    errorMessage = nil
    result = nil
    showResult = false

    Task { @MainActor in
      do {
        let inputs = [
          Addresses.AddressTransferInput(
            addressBytes: inputAddressData,
            amount: amount,
            nonce: nonce,
            privateKey: inputPrivateKeyData
          )
        ]

        var output: Addresses.AddressTransferOutput? = nil
        if useChangeAddress, let changeAddressData = changeAddress {
          let changeAmt = UInt64(changeAmount) ?? 0
          output = Addresses.AddressTransferOutput(
            addressBytes: changeAddressData,
            amount: changeAmt
          )
        }

        let result = try await sdk.addresses.createIdentityFromAddresses(
          identityId: identityId,
          inputs: inputs,
          output: output,
          identityPrivateKey: identityPrivateKeyData
        )

        self.result = result
        showResult = true
        isLoading = false
      } catch {
        errorMessage = error.localizedDescription
        showResult = true
        isLoading = false
      }
    }
  }
}

// MARK: - Helper Functions

/// Credits per Dash: 1 DASH = 10^11 credits = 100,000,000,000 credits
private let creditsPerDash: UInt64 = 100_000_000_000

/// Format credits with thousands separator
private func formatCredits(_ credits: UInt64) -> String {
  let formatter = NumberFormatter()
  formatter.numberStyle = .decimal
  formatter.groupingSeparator = ","
  return formatter.string(from: NSNumber(value: credits)) ?? "\(credits)"
}

/// Convert credits to Dash with proper decimal formatting
private func formatDash(_ credits: UInt64) -> String {
  let dash = Double(credits) / Double(creditsPerDash)
  let formatter = NumberFormatter()
  formatter.numberStyle = .decimal
  formatter.minimumFractionDigits = 0
  formatter.maximumFractionDigits = 8
  formatter.groupingSeparator = ","
  return formatter.string(from: NSNumber(value: dash)) ?? String(format: "%.8f", dash)
}

// MARK: - Helper Views

struct ResultRow: View {
  let label: String
  let value: String

  var body: some View {
    HStack {
      Text(label)
        .font(.subheadline)
        .foregroundColor(.secondary)
      Spacer()
      Text(value)
        .font(.subheadline)
        .fontWeight(.medium)
        .lineLimit(1)
    }
  }
}

/// Balance row showing both credits and Dash
struct BalanceRow: View {
  let label: String
  let credits: UInt64

  var body: some View {
    VStack(alignment: .leading, spacing: 2) {
      HStack {
        Text(label)
          .font(.subheadline)
          .foregroundColor(.secondary)
        Spacer()
      }
      HStack {
        Spacer()
        VStack(alignment: .trailing, spacing: 2) {
          Text("\(formatCredits(credits)) credits")
            .font(.subheadline)
            .fontWeight(.medium)
          Text("\(formatDash(credits)) DASH")
            .font(.caption)
            .foregroundColor(.blue)
            .fontWeight(.semibold)
        }
      }
    }
  }
}

// MARK: - Previews

struct AddressQueriesView_Previews: PreviewProvider {
  static var previews: some View {
    NavigationView {
      AddressQueriesView()
        .environmentObject(AppState())
    }
  }
}
