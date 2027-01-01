import Foundation

/// What the alerts about wallets whose recovery phrase is on the device but whose data is
/// gone say, in the words of the sheet that follows them (`RecoverWalletsSheet`).
enum WalletRecoveryPrompt {
    static func recoverMessage(walletCount: Int) -> String {
        if walletCount <= 1 {
            return "A wallet recovery phrase is stored on this device, but no "
                + "matching wallet data was found. Authorize to re-derive the "
                + "wallet's public keys from the stored recovery phrase."
        }
        return "\(walletCount) wallet recovery phrases are stored on this device, but "
            + "no matching wallet data was found. Authorize to re-derive "
            + "their public keys from the stored recovery phrases."
    }

    static func deleteMessage(walletCount: Int) -> String {
        if walletCount <= 1 {
            return "Recreate will re-derive the wallet from the stored "
                + "recovery phrase. Delete will permanently remove the "
                + "recovery phrase from this device."
        }
        return "Recreate will re-derive every wallet from its stored "
            + "recovery phrase. Delete will permanently remove "
            + "\(walletCount) recovery phrases from this device."
    }
}
