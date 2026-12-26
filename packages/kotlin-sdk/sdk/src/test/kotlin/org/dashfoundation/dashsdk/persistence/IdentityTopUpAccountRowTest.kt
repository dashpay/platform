package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * A top-up of the identity in slot 1 updates the account row its registration
 * stored and adds none. The names of the account in both callbacks come from
 * the fixture Rust checks against what it sends (`account_name_tests.rs` in
 * `rs-platform-wallet-ffi`). Port of `IdentityTopUpAccountRowTests.swift`.
 */
@RunWith(RobolectricTestRunner::class)
class IdentityTopUpAccountRowTest {

    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler

    private val walletId = ByteArray(32) { 42 }
    private val noIdentity = ByteArray(32)

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
        assertEquals(0, handler.onPersistWalletMetadata(walletId, 1, ByteArray(32) { 2 }, 0))
    }

    @After
    fun tearDown() {
        db.close()
    }

    @Test
    fun shouldUpdateTheSlotsAccountRowOnATopUpAndAddNone() = runTest {
        val sent = Json.parseToJsonElement(fixture()).jsonObject
        val registration = sent.getValue("registration").jsonObject
        val changeset = sent.getValue("changeset").jsonObject

        round {
            handler.onPersistAccountRegistration(
                walletId = walletId,
                typeTag = registration.number("typeTag").toByte(),
                standardTag = registration.number("standardTag").toByte(),
                index = registration.number("index"),
                registrationIndex = registration.number("registrationIndex"),
                keyClass = registration.number("keyClass"),
                userIdentityId = noIdentity,
                friendIdentityId = noIdentity,
                accountXpubBytes = ByteArray(78) { 5 },
            )
        }
        val registered = db.accountDao().observeByWallet(walletId).first().single()
        assertEquals(-1, registered.externalHighestUsed)

        round {
            handler.onWalletChangesetAccountBegin(
                walletId = walletId,
                accountIndex = changeset.number("index"),
                typeTag = changeset.number("typeTag").toByte(),
                standardTag = changeset.number("standardTag").toByte(),
                registrationIndex = changeset.number("registrationIndex"),
                keyClass = changeset.number("keyClass"),
                userIdentityId = noIdentity,
                friendIdentityId = noIdentity,
                externalHighestUsed = changeset.number("externalHighestUsed"),
                hasExternalHighestUsed = true,
                internalHighestUsed = -1,
                hasInternalHighestUsed = false,
            )
        }

        val rows = db.accountDao().observeByWallet(walletId).first()
        assertEquals("one row for the slot's top-up account", listOf(registered.id), rows.map { it.id })
        assertEquals(changeset.number("externalHighestUsed"), rows.single().externalHighestUsed)
        assertEquals(1, rows.single().registrationIndex)
    }

    private fun round(callback: () -> Int) {
        assertEquals(0, handler.onChangesetBegin(walletId))
        assertEquals(0, callback())
        assertEquals(0, handler.onChangesetEnd(walletId, success = true))
    }

    private fun JsonObject.number(field: String): Int = getValue(field).jsonPrimitive.int

    /** The shared fixture, found by walking up from the test's working directory to the repository. */
    private fun fixture(): String {
        val relative = "packages/swift-sdk/SwiftTests/SwiftDashSDKTests/Fixtures/AccountRows/identity_top_up_slot_1.json"
        return generateSequence(File("").absoluteFile) { it.parentFile }
            .map { File(it, relative) }
            .first { it.isFile }
            .readText()
    }
}
