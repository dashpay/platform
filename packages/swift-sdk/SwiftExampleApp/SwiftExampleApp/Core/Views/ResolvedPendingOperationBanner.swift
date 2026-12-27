import SwiftUI
import SwiftDashSDK

/// Tells the user, on whatever screen they are, that an operation whose
/// outcome was not known has been settled: by the resume loop in the
/// background, by a later request that met it, or by its own sender. Without
/// it a top-up that landed after the user left its screen looks like one
/// that never went through, and invites a second payment.
///
/// It shows what Rust reported (`lastResolvedPendingOperation`) until the
/// user dismisses it or the next operation is settled. An operation the user
/// gave up on is not announced: they did that themselves.
struct ResolvedPendingOperationBanner: View {
    @EnvironmentObject var walletManager: PlatformWalletManager
    @State private var shown: PendingOperation?

    var body: some View {
        // A stack, not a `Group`: it exists while it shows nothing, so the
        // observers below are attached before the first notice.
        VStack(spacing: 0) {
            if let shown, let notice = PendingOperationsView.resolvedNotice(shown) {
                HStack(alignment: .top, spacing: 8) {
                    Image(systemName: "checkmark.seal")
                        .font(.subheadline)
                    Text(notice)
                        .font(.caption)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .accessibilityIdentifier("pendingOperations.resolved.notice")
                    Button {
                        self.shown = nil
                    } label: {
                        Image(systemName: "xmark")
                            .font(.caption)
                    }
                    .accessibilityLabel("Dismiss")
                    .accessibilityIdentifier("pendingOperations.resolved.dismiss")
                }
                .padding(10)
                .background(Color(UIColor.secondarySystemBackground))
                .cornerRadius(10)
                .padding(.horizontal)
                .padding(.top, 4)
                .padding(.bottom, 4)
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("pendingOperations.resolved.banner")
            }
        }
        // One settled before this view appeared is not a change it sees.
        .onAppear { show(walletManager.lastResolvedPendingOperation) }
        .onChange(of: walletManager.lastResolvedPendingOperation) { _, resolved in
            show(resolved)
        }
    }

    /// A manager that shuts down clears what it reported, and the banner
    /// with it: a notice of the previous network does not outlive it.
    private func show(_ resolved: PendingOperation?) {
        guard let resolved else {
            shown = nil
            return
        }
        if PendingOperationsView.resolvedNotice(resolved) != nil {
            shown = resolved
        }
    }
}
