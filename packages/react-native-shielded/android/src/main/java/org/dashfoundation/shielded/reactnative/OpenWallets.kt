package org.dashfoundation.shielded.reactnative

/**
 * The wallets one module instance has open. They outlive the instance: the library keeps them for
 * the process. So when React Native drops the instance, as on a reload, it gives them up with
 * [abandon], and the next instance can open them.
 */
internal class OpenWallets(private val abandon: (String) -> Unit) {
    private val aliases = mutableSetOf<String>()
    private var gone = false

    /** Runs [open], the call that opens [alias]. */
    fun opening(alias: String, open: () -> Unit) {
        // A second open of the same alias fails, and must not take the first one off the list.
        val added = synchronized(this) { aliases.add(alias) }
        try {
            open()
        } catch (error: Throwable) {
            if (added) synchronized(this) { aliases.remove(alias) }
            throw error
        }
        // The instance went away before the library knew of the wallet.
        if (synchronized(this) { gone }) abandon(alias)
    }

    fun closed(alias: String) {
        synchronized(this) { aliases.remove(alias) }
    }

    /** The instance goes away. */
    fun abandonAll() {
        val left = synchronized(this) {
            gone = true
            aliases.toList().also { aliases.clear() }
        }
        left.forEach(abandon)
    }
}
