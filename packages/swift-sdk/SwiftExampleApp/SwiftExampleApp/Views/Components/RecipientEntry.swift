import Foundation
import SwiftUI

/// What the user entered in `RecipientPickerView`, and the one place that
/// turns it into the picker's selection.
///
/// The forms are on while there is a selection and send to it, so it must
/// never be of anything but the text on screen: every change of the text or
/// the mode drops it in the same step, before a view is drawn again. A name
/// selects nobody until its own lookup answered, and a lookup the user moved
/// on from selects nobody at all.
@MainActor
final class RecipientEntry: ObservableObject {
    enum Mode: String, CaseIterable, Identifiable {
        case local = "Local"
        case paste = "Paste"
        case dpns = "DPNS"
        var id: String { rawValue }
    }

    enum NameState: Equatable {
        case idle
        case resolving
        case resolved
        case notFound
        case failed(String)
    }

    /// Where the selection goes and what decides it, as the picker has them
    /// at the time of the change.
    struct Form {
        let selection: Binding<RecipientSelection?>
        /// The sender, who cannot be the recipient.
        let exclude: Data?
        /// The identity a DPNS name belongs to, `nil` for an unregistered one.
        let resolveName: (String) async throws -> Data?
    }

    @Published private(set) var mode: Mode = .local
    @Published private(set) var pastedId = ""
    @Published private(set) var name = ""
    @Published private(set) var nameState: NameState = .idle

    private let debounce: Duration
    private var hasAppeared = false
    /// The latest lookup. Tests wait on it to know that it ended.
    private(set) var lookup: Task<Void, Never>?

    /// `debounce`: how long a name must stay unchanged before it is looked
    /// up, so that not every keystroke asks the network.
    init(debounce: Duration = .milliseconds(250)) {
        self.debounce = debounce
    }

    func setMode(_ newMode: Mode, in form: Form) {
        guard newMode != mode else { return }
        mode = newMode
        select(in: form)
    }

    // A text field also writes its text back unchanged, for example when it
    // loses the focus. That is not a new entry.

    func setPastedId(_ text: String, in form: Form) {
        guard text != pastedId else { return }
        pastedId = text
        select(in: form)
    }

    func setName(_ text: String, in form: Form) {
        guard text != name else { return }
        name = text
        select(in: form)
    }

    /// The picker left the screen: a lookup still running selects nobody.
    func suspend() {
        lookup?.cancel()
    }

    /// The picker is on screen. The first time its fields are empty, so the
    /// selection an earlier picker left in the form is dropped (the mint form
    /// removes and makes its picker with "Mint to self"). After that, only the
    /// lookup `suspend` ended is started again: a local identity stays picked
    /// when its list closes.
    func appear(in form: Form) {
        if !hasAppeared {
            hasAppeared = true
            form.selection.wrappedValue = nil
        } else if nameState == .resolving {
            select(in: form)
        }
    }

    /// Drop the selection, then make the one the shown entry stands for.
    private func select(in form: Form) {
        lookup?.cancel()
        lookup = nil
        nameState = .idle
        form.selection.wrappedValue = nil
        switch mode {
        case .local:
            break
        case .paste:
            let text = pastedId.trimmingCharacters(in: .whitespacesAndNewlines)
            if let id = Data.identifier(fromBase58: text), id.count == 32, id != form.exclude {
                form.selection.wrappedValue = RecipientSelection(identityId: id, label: Self.short(text))
            }
        case .dpns:
            let text = name.trimmingCharacters(in: .whitespacesAndNewlines)
            if !text.isEmpty { lookUp(text, in: form) }
        }
    }

    private func lookUp(_ name: String, in form: Form) {
        nameState = .resolving
        lookup = Task { [debounce] in
            try? await Task.sleep(for: debounce)
            guard !Task.isCancelled else { return }
            let answer: Result<Data?, Error>
            do { answer = .success(try await form.resolveName(name)) } catch { answer = .failure(error) }
            // On the main actor, as every change: nothing can change between
            // this check and the selection.
            guard !Task.isCancelled else { return }
            switch answer {
            case .success(let id?) where id == form.exclude:
                nameState = .failed("That's the sender.")
            case .success(let id?):
                nameState = .resolved
                form.selection.wrappedValue = RecipientSelection(identityId: id, label: name)
            case .success(nil):
                nameState = .notFound
            case .failure(let error):
                nameState = .failed(error.localizedDescription)
            }
        }
    }

    static func short(_ base58: String) -> String {
        guard base58.count > 12 else { return base58 }
        return "\(base58.prefix(6))..\(base58.suffix(4))"
    }
}
