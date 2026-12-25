package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.persistence.entities.AccountEntity
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The balances Rust sends for each account after a round's changeset
 * callback land on the stored account rows (`AccountEntity.balanceConfirmed`
 * / `balanceUnconfirmed`), with the rules of Swift's
 * `persistWalletChangesetAccountBalances`: the row named by the full account
 * tuple takes the values given, a row the store does not hold is skipped,
 * and a rolled-back round leaves what was stored. Port of
 * `AccountBalancePersistenceTests.swift`.
 */
@RunWith(RobolectricTestRunner::class)
class AccountBalancePersistenceTest {

    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler

    private val walletId = ByteArray(32) { 42 }
    private val noIdentity = ByteArray(32)

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
        assertEquals(0, handler.onPersistWalletMetadata(walletId, 1, ByteArray(32) { 2 }, 0))
        registerStandardAccount(standardTag = BIP44)
        registerStandardAccount(standardTag = BIP32)
    }

    @After
    fun tearDown() {
        db.close()
    }

    private fun registerStandardAccount(
        standardTag: Byte,
        index: Int = 0,
        identity: ByteArray = noIdentity,
    ) {
        assertEquals(
            0,
            handler.onPersistAccountRegistration(
                walletId = walletId,
                typeTag = STANDARD,
                standardTag = standardTag,
                index = index,
                registrationIndex = 0,
                keyClass = 0,
                userIdentityId = identity,
                friendIdentityId = identity,
                accountXpubBytes = ByteArray(0),
            ),
        )
    }

    private fun balance(
        standardTag: Byte,
        confirmed: Long,
        unconfirmed: Long,
        accountIndex: Int = 0,
    ): Int = handler.onWalletChangesetAccountBalance(
        walletId = walletId,
        accountIndex = accountIndex,
        typeTag = STANDARD,
        standardTag = standardTag,
        registrationIndex = 0,
        keyClass = 0,
        userIdentityId = noIdentity,
        friendIdentityId = noIdentity,
        confirmed = confirmed,
        unconfirmed = unconfirmed,
        immature = 7,
        locked = 9,
    )

    /** One round carrying [body]; the end's return code. */
    private fun round(success: Boolean = true, body: () -> Unit): Int {
        assertEquals(0, handler.onChangesetBegin(walletId))
        body()
        return handler.onChangesetEnd(walletId, success)
    }

    private suspend fun stored(standardTag: Byte, accountIndex: Int = 0): AccountEntity =
        db.accountDao().observeByWallet(walletId).first().single {
            it.accountType == STANDARD.toInt() &&
                it.standardTag == standardTag.toInt() &&
                it.accountIndex == accountIndex
        }

    @Test
    fun shouldStoreTheBalancesRustSendsOnTheNamedAccountRow() = runTest {
        assertEquals(0, round { assertEquals(0, balance(BIP44, confirmed = 1_349_947_400, unconfirmed = 500)) })

        val bip44 = stored(BIP44)
        assertEquals(1_349_947_400L, bip44.balanceConfirmed)
        assertEquals(500L, bip44.balanceUnconfirmed)
        val bip32 = stored(BIP32)
        assertEquals(0L, bip32.balanceConfirmed)
        assertEquals(0L, bip32.balanceUnconfirmed)
    }

    @Test
    fun shouldReplaceTheStoredBalancesWithALaterRoundsValues() = runTest {
        assertEquals(0, round { balance(BIP44, confirmed = 9_000_000, unconfirmed = 1_000) })
        assertEquals(0, round { balance(BIP44, confirmed = 8_000_000, unconfirmed = 0) })

        val bip44 = stored(BIP44)
        assertEquals(8_000_000L, bip44.balanceConfirmed)
        assertEquals(0L, bip44.balanceUnconfirmed)
    }

    @Test
    fun shouldSkipAnAccountTheStoreDoesNotHoldAndKeepTheRound() = runTest {
        assertEquals(0, round { assertEquals(0, balance(BIP44, confirmed = 5, unconfirmed = 0, accountIndex = 3)) })

        val rows = db.accountDao().observeByWallet(walletId).first()
        assertEquals(2, rows.size)
        assertTrue(rows.all { it.balanceConfirmed == 0L && it.balanceUnconfirmed == 0L })
    }

    @Test
    fun shouldStoreTheBalanceOfAnAccountTheSameRoundCreates() = runTest {
        assertEquals(
            0,
            round {
                handler.onWalletChangesetAccountBegin(
                    walletId = walletId,
                    accountIndex = 1,
                    typeTag = STANDARD,
                    standardTag = BIP44,
                    registrationIndex = 0,
                    keyClass = 0,
                    userIdentityId = noIdentity,
                    friendIdentityId = noIdentity,
                    externalHighestUsed = 0,
                    hasExternalHighestUsed = true,
                    internalHighestUsed = -1,
                    hasInternalHighestUsed = false,
                )
                handler.onWalletChangesetAccountEnd(walletId, accountIndex = 1)
                balance(BIP44, confirmed = 2_000_000, unconfirmed = 0, accountIndex = 1)
            },
        )

        assertEquals(2_000_000L, stored(BIP44, accountIndex = 1).balanceConfirmed)
    }

    @Test
    fun shouldStoreTheBalanceOnARowStoredWithEmptyIdentityColumns() = runTest {
        // A row stored with empty identity columns names the same account as
        // the 32 zero bytes Rust sends: both mean "no identity".
        registerStandardAccount(standardTag = BIP44, index = 2, identity = ByteArray(0))

        assertEquals(0, round { balance(BIP44, confirmed = 1_284_848_540, unconfirmed = 0, accountIndex = 2) })

        val row = stored(BIP44, accountIndex = 2)
        assertEquals(1_284_848_540L, row.balanceConfirmed)
        assertTrue("the row is written, not replaced", row.userIdentityId.isEmpty())
    }

    @Test
    fun shouldKeepTheStoredBalancesWhenTheRoundRollsBack() = runTest {
        assertEquals(0, round { balance(BIP44, confirmed = 9_000_000, unconfirmed = 0) })
        round(success = false) { balance(BIP44, confirmed = 1, unconfirmed = 1) }

        val bip44 = stored(BIP44)
        assertEquals(9_000_000L, bip44.balanceConfirmed)
        assertEquals(0L, bip44.balanceUnconfirmed)
    }

    private companion object {
        const val STANDARD: Byte = 0
        const val BIP44: Byte = 0
        const val BIP32: Byte = 1
    }
}
