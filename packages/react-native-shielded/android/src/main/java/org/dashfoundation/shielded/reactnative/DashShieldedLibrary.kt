package org.dashfoundation.shielded.reactnative

import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener

/**
 * The calls of `libdashshielded`, over the JNI functions of
 * `packages/rs-shielded-wallet-ffi/src/jni_api.rs`. Nothing checks that the two match, so a changed
 * parameter has to change on both sides, and the library is built from the same source as this file.
 *
 * Each call blocks until it returns. What it answers is read with [valueOf]. An unsigned 32-bit
 * number is a `Long`, for lack of such a type in JNI.
 */
internal object DashShieldedLibrary {
    init {
        System.loadLibrary("dashshielded")
    }

    @JvmStatic external fun hostNew(): Long

    @JvmStatic external fun hostAbandon(host: Long)

    @JvmStatic external fun setDocumentDirectory(path: String): Array<String?>

    @JvmStatic external fun initialize(
        host: Long,
        mnemonicSeed: String,
        account: Long,
        alias: String,
        network: String,
        defaultHost: String,
        defaultPort: Long,
    ): Array<String?>

    @JvmStatic external fun stop(host: Long, alias: String): Array<String?>

    @JvmStatic external fun startSync(host: Long, alias: String): Array<String?>

    @JvmStatic external fun stopSync(host: Long, alias: String): Array<String?>

    @JvmStatic external fun deriveShieldedAddress(host: Long, alias: String): Array<String?>

    @JvmStatic external fun platformReceiveAddress(host: Long, alias: String, account: Long): Array<String?>

    @JvmStatic external fun poll(host: Long, alias: String): Array<String?>

    @JvmStatic external fun proposeTransfer(
        host: Long,
        alias: String,
        amountCredits: String,
        toAddress: String,
        memo: String?,
    ): Array<String?>

    @JvmStatic external fun createTransfer(
        host: Long,
        alias: String,
        proposalId: String,
        mnemonicSeed: String,
    ): Array<String?>

    @JvmStatic external fun transferHold(host: Long, alias: String): Array<String?>

    @JvmStatic external fun releaseTransferHold(
        host: Long,
        alias: String,
        account: Long,
        txid: String,
        acknowledgePossibleExecution: Boolean,
    ): Array<String?>

    @JvmStatic external fun releaseUnreadableTransferHold(
        host: Long,
        alias: String,
        acknowledgePossibleExecution: Boolean,
    ): Array<String?>

    @JvmStatic external fun unshield(
        host: Long,
        alias: String,
        toAddress: String,
        amountCredits: String,
        mnemonicSeed: String,
    ): Array<String?>

    @JvmStatic external fun shieldedWithdraw(
        host: Long,
        alias: String,
        toCoreAddress: String,
        amountCredits: String,
        coreFeePerByte: Long,
        mnemonicSeed: String,
    ): Array<String?>

    @JvmStatic external fun isValidAddress(address: String, network: String): Array<String?>

    @JvmStatic external fun deriveViewingKey(mnemonicSeed: String, network: String): Array<String?>

    @JvmStatic external fun deriveShieldedAddressFromSeed(
        mnemonicSeed: String,
        network: String,
        account: Long,
    ): Array<String?>

    @JvmStatic external fun warmUpProver(): Array<String?>

    @JvmStatic external fun isProverReady(): Array<String?>
}

/** A call the library answered with a failure. [code] is the library's class of it, as in `src/errors.ts`. */
internal class LibraryFailure(val code: String, reason: String) : Exception(reason)

/**
 * The result in what a call of [DashShieldedLibrary] answered, as plain Kotlin values: maps, lists,
 * strings, numbers and booleans. An answer is the failure's code, or null, and then the result as
 * JSON or the reason.
 */
internal fun valueOf(answer: Array<String?>): Any? {
    val (code, text) = answer
    if (code != null) throw LibraryFailure(code, text.orEmpty())
    return plain(JSONTokener(text).nextValue())
}

private fun plain(json: Any?): Any? = when (json) {
    is JSONObject -> json.keys().asSequence().associateWith { plain(json.get(it)) }
    is JSONArray -> List(json.length()) { plain(json.get(it)) }
    JSONObject.NULL -> null
    else -> json
}
