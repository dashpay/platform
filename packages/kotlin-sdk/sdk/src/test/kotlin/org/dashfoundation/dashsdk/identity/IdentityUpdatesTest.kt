package org.dashfoundation.dashsdk.identity

import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

/** What [IdentityUpdates] hands to the native update, and in which argument. */
class IdentityUpdatesTest {

    private val browserKey = IdentityPubkey(
        keyId = 3,
        keyType = KeyType.ECDSA_HASH160,
        purpose = KeyPurpose.AUTHENTICATION,
        securityLevel = SecurityLevel.HIGH,
        pubkeyBytes = ByteArray(20) { 7 },
    )

    private var disabled: List<Int>? = null
    private var external: List<Int>? = null
    private var resolver: Long? = null
    private val native = UpdateIdentityNativeCall { _, _, _, disablePublicKeyIds, _, externalKeyIds, resolverHandle, _ ->
        disabled = disablePublicKeyIds.toList()
        external = externalKeyIds.toList()
        resolver = resolverHandle
        null
    }
    private val updates = IdentityUpdates(updateIdentityNative = native)

    @Test
    fun `should hand the external key ids to the native update as given`() = runTest {
        updates.update(
            walletHandle = 1,
            identityId = ByteArray(32) { 5 },
            addPublicKeys = listOf(browserKey),
            disablePublicKeyIds = listOf(1),
            signerHandle = 2,
            externalKeyIds = listOf(3),
        )

        assertEquals(listOf(3), external)
        assertEquals(listOf(1), disabled)
    }

    @Test
    fun `should name no external key unless the caller does`() = runTest {
        updates.addKey(walletHandle = 1, identityId = ByteArray(32) { 5 }, key = browserKey, signerHandle = 2)

        assertEquals(emptyList<Int>(), external)
    }

    /** Rust needs it to store an added post-quantum key with the coordinates of its slot. */
    @Test
    fun `should hand the manager's mnemonic resolver to the native update`() = runTest {
        val ofManager = IdentityUpdates(updateIdentityNative = native, managerMnemonicResolverHandle = { 9 })
        ofManager.addKey(walletHandle = 1, identityId = ByteArray(32) { 5 }, key = browserKey, signerHandle = 2)
        assertEquals(9L, resolver)

        updates.addKey(walletHandle = 1, identityId = ByteArray(32) { 5 }, key = browserKey, signerHandle = 2)
        assertEquals("none without a manager", 0L, resolver)
    }

    /** Rust needs it to make a key another device added usable here. */
    @Test
    fun `should hand the manager's mnemonic resolver to the native refresh`() = runTest {
        val refresh = RefreshIdentityNativeCall { _, _, resolverHandle -> resolver = resolverHandle }
        IdentityUpdates(managerMnemonicResolverHandle = { 9 }, refreshIdentityNative = refresh)
            .refreshIdentity(walletHandle = 1, identityId = ByteArray(32) { 5 })
        assertEquals(9L, resolver)

        IdentityUpdates(refreshIdentityNative = refresh)
            .refreshIdentity(walletHandle = 1, identityId = ByteArray(32) { 5 })
        assertEquals("none without a manager", 0L, resolver)
    }
}
