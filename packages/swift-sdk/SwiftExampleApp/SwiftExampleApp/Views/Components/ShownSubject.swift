/// What a view last set itself up for: a contract, a document type.
///
/// SwiftUI runs `.onAppear` and `.task`, `.task(id:)` with an unchanged id
/// included, each time a view appears, not once: the list a picker pushed
/// (``accessibleFormPicker(_:)``) closed, or the row was scrolled away and
/// back. Setup that empties what the user picked or typed runs only when
/// ``changes(to:)`` says that something else is shown.
struct ShownSubject<ID: Equatable> {
    private(set) var current: ID?

    /// Whether `id` is another subject than the last one, which it replaces.
    mutating func changes(to id: ID) -> Bool {
        guard id != current else { return false }
        current = id
        return true
    }
}
