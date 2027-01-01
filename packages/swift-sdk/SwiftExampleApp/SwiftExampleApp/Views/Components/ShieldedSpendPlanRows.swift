import SwiftDashSDK
import SwiftUI

/// The exact fee of a planned shielded spend, what leaves the shielded balance
/// and how many notes it spends, with a control to plan it again. The figures
/// are the wallet's (`ShieldedSpendPlan`).
struct ShieldedSpendPlanRows: View {
    let plan: ShieldedSpendPlan?
    let isPlanning: Bool
    /// Why there is no plan.
    let problem: String?
    let onRefresh: () -> Void

    var body: some View {
        if let plan {
            row("Exact fee", formatCreditsAsDash(plan.fee), "fee")
            row("Leaves the shielded balance", formatCreditsAsDash(plan.totalDebited), "total")
            row("Notes spent", "\(plan.noteCount)", "notes")
        } else if isPlanning {
            HStack(spacing: 10) {
                ProgressView()
                Text("Planning the spend…")
                    .foregroundColor(.secondary)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("shieldedPlan.planning")
        }
        if let problem {
            Text("The spend could not be planned, so it cannot be sent. \(problem)")
                .font(.caption)
                .foregroundColor(.orange)
                .accessibilityIdentifier("shieldedPlan.error")
        }
        Button("Plan again", action: onRefresh)
            .buttonStyle(.borderless)
            .disabled(isPlanning)
            .accessibilityIdentifier("shieldedPlan.refresh")
    }

    private func row(_ label: String, _ value: String, _ name: String) -> some View {
        LabeledContent(label, value: value)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("shieldedPlan.\(name)")
    }
}
