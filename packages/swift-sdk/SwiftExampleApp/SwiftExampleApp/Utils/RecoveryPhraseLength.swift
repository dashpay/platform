/// How many words a recovery phrase has, and how the screens say it. A user who
/// is told a wrong number may write down only a part of the phrase, and that
/// does not restore the wallet.
enum RecoveryPhraseLength {
    /// The lengths the wallet makes and accepts.
    static let all = [12, 15, 18, 21, 24]

    static func backupText(wordCount: Int) -> String {
        "Write down these \(wordCount) words in order and store them somewhere safe. Do not take screenshots or share them with anyone."
    }

    static var importText: String {
        "Enter your recovery phrase of \(all.dropLast().map(String.init).joined(separator: ", ")) or \(all[all.count - 1]) words, separated by spaces"
    }
}
