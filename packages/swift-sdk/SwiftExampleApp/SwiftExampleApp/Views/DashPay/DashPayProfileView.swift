import CoreImage.CIFilterBuiltins
import SwiftDashSDK
import SwiftUI

/// Read-only DashPay profile sheet, promoted out of
/// `IdentityDetailView`'s inline card: large avatar, display name,
/// DPNS handle, public message, and an Edit button that hands off to
/// `DashPayProfileEditorView` (the tab root presents the editor
/// after this sheet dismisses, via `onEdit`).
struct DashPayProfileView: View {
    let identity: PersistentIdentity
    let profile: DashPayProfile?
    let onEdit: () -> Void

    @Environment(\.dismiss) private var dismiss
    @EnvironmentObject private var walletManager: PlatformWalletManager

    /// The contact code shown (made on appear, once), and its image.
    @State private var qrImage: UIImage?
    @State private var shownCode: ShownContactCode?
    /// What the last tap on **Copy code** came to.
    @State private var copyNote: String?
    @State private var qrError: String?
    @State private var showTipSheet = false

    private var displayName: String {
        if let name = profile?.displayName?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !name.isEmpty {
            return name
        }
        if let dpns = identity.ownedMainDpnsName ?? identity.dpnsName {
            return dpns
        }
        return String(identity.identityIdBase58.prefix(12)) + "…"
    }

    var body: some View {
        NavigationStack {
            List {
                Section {
                    VStack(spacing: 12) {
                        DashPayAvatarView(
                            avatarUrl: profile?.avatarUrl,
                            displayName: displayName,
                            size: 96
                        )
                        Text(displayName)
                            .font(.title2)
                            .fontWeight(.semibold)
                        if let dpns = identity.ownedMainDpnsName ?? identity.dpnsName {
                            Text(dpns)
                                .font(.subheadline)
                                .foregroundColor(.blue)
                        }
                        if let msg = profile?.publicMessage?
                            .trimmingCharacters(in: .whitespacesAndNewlines),
                           !msg.isEmpty {
                            Text(msg)
                                .font(.callout)
                                .foregroundColor(.secondary)
                                .multilineTextAlignment(.center)
                        }
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 12)
                    .listRowBackground(Color.clear)
                }

                Section("Identity") {
                    Text(identity.identityIdBase58)
                        .font(.caption)
                        .foregroundColor(.secondary)
                        .textSelection(.enabled)
                }

                DashPayPublishedPaymentAddressesSection(
                    profile: profile,
                    network: identity.network,
                    identifierPrefix: "dashpay.profile.paymentAddress",
                    showsUnpublished: true
                )

                Section {
                    ShieldedTipBalanceRow(identity: identity)
                    Button {
                        showTipSheet = true
                    } label: {
                        Label("Tip a username", systemImage: "eye.slash.fill")
                    }
                    .accessibilityIdentifier("dashpay.tip.profileEntry")
                } header: {
                    Text("Shielded tips")
                } footer: {
                    Text("Tips are paid from this identity's own shielded account, to the shielded address a username's DashPay profile publishes.")
                }

                Section {
                    NavigationLink {
                        PrivateKeyExchangesView(identity: identity)
                    } label: {
                        Label("Private key exchanges", systemImage: "key.horizontal")
                    }
                    .accessibilityIdentifier("dashpay.profile.keyExchanges")
                } footer: {
                    Text("For private documents between two identities. Not a contact request.")
                }

                Section("Add me (DIP-15 QR)") {
                    if let qrImage, let shownCode {
                        VStack(spacing: 8) {
                            Image(uiImage: qrImage)
                                .interpolation(.none)
                                .resizable()
                                .scaledToFit()
                                .frame(width: 200, height: 200)
                                .padding(8)
                                .background(Color.white)
                                .cornerRadius(12)
                            Text(ContactCodeTexts.caption(of: shownCode))
                                .font(.caption)
                                .foregroundColor(.secondary)
                                .multilineTextAlignment(.center)
                                .accessibilityIdentifier("dashpay.profile.qrCaption")
                            if let note = ContactCodeTexts.requestsNote(of: shownCode) {
                                Text(note)
                                    .font(.caption)
                                    .foregroundColor(.secondary)
                                    .multilineTextAlignment(.center)
                                    .accessibilityIdentifier("dashpay.profile.qrRequestsNote")
                            }
                            Text(shownCode.code)
                                .font(.caption2)
                                .foregroundColor(.secondary)
                                .lineLimit(2)
                                .truncationMode(.middle)
                                .accessibilityIdentifier("dashpay.profile.qrURI")
                            Button {
                                copyNote = shownCode.copy(to: .general)
                            } label: {
                                Label("Copy code", systemImage: "doc.on.doc")
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .accessibilityIdentifier("dashpay.profile.copyCode")
                            if let copyNote {
                                Text(copyNote)
                                    .font(.caption)
                                    .foregroundColor(.secondary)
                                    .multilineTextAlignment(.center)
                                    .accessibilityIdentifier("dashpay.profile.copyCode.note")
                            }
                        }
                        .frame(maxWidth: .infinity)
                    } else if let qrError {
                        Text(qrError)
                            .font(.caption)
                            .foregroundColor(.orange)
                    } else {
                        HStack(spacing: 8) {
                            ProgressView()
                            Text("Generating QR…")
                                .font(.caption)
                                .foregroundColor(.secondary)
                        }
                    }
                }
                .task { await makeContactCode() }

                if let url = profile?.avatarUrl?
                    .trimmingCharacters(in: .whitespacesAndNewlines),
                   !url.isEmpty {
                    Section("Avatar URL") {
                        Text(url)
                            .font(.caption)
                            .foregroundColor(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
            }
            .sheet(isPresented: $showTipSheet) {
                ShieldedTipSheet(identity: identity, username: nil)
                    .environmentObject(walletManager)
            }
            .navigationTitle("Your Profile")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier("dashpay.profile.done")
                }
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button {
                        onEdit()
                    } label: {
                        Label("Edit", systemImage: "pencil")
                    }
                    .accessibilityIdentifier("dashpay.profile.edit")
                }
            }
        }
    }

    /// Have the wallet make the contact code of this identity (once), with its kind,
    /// its expiry and whether this device has a record of it. The code's `du` is the
    /// owner's DPNS name; Rust resolves it on-chain when it isn't cached locally, and
    /// surfaces a clear error only if no name is registered for the identity at all.
    private func makeContactCode() async {
        guard qrImage == nil, qrError == nil else { return }
        guard let walletId = identity.wallet?.walletId,
              let wallet = walletManager.wallet(for: walletId) else {
            qrError = "No wallet loaded for this identity."
            return
        }
        // Prefer the locally-cached DPNS name; pass "" so Rust resolves it
        // on-chain when the cache is empty (imported/restored identities carry
        // the name on-chain but not in the local field). If no name is
        // registered at all, the Rust call surfaces a clear error.
        let username = (identity.ownedMainDpnsName ?? identity.dpnsName)?
            .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        do {
            let shown = try await wallet.showContactCode(
                ownerIdentityId: identity.identityId,
                username: username
            )
            shownCode = shown
            qrImage = Self.makeQRCode(from: shown.code)
        } catch {
            qrError = "Couldn't build the QR: \(error.localizedDescription)"
        }
    }

    /// Render a string as a QR `UIImage` (native CoreImage generator, scaled 10×
    /// for crispness). Mirrors the receive-address QR helper.
    private static func makeQRCode(from string: String) -> UIImage? {
        let context = CIContext()
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(string.utf8)
        guard
            let output = filter.outputImage?
                .transformed(by: CGAffineTransform(scaleX: 10, y: 10)),
            let cgImage = context.createCGImage(output, from: output.extent)
        else { return nil }
        return UIImage(cgImage: cgImage)
    }
}
