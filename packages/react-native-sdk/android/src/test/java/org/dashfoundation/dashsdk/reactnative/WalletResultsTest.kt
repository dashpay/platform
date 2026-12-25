package org.dashfoundation.dashsdk.reactnative

import java.util.Date
import org.dashfoundation.dashsdk.faucet.TestnetFaucetOutcome
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.security.WalletMetadata
import org.dashfoundation.dashsdk.wallet.DerivedIdentityKey
import org.dashfoundation.dashsdk.wallet.ProviderDerivedKey
import org.dashfoundation.dashsdk.persistence.WalletTransaction
import org.dashfoundation.dashsdk.persistence.entities.AccountEntity
import org.dashfoundation.dashsdk.persistence.entities.CoreAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionEntity
import org.dashfoundation.dashsdk.persistence.entities.TxoEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import org.dashfoundation.dashsdk.wallet.DashPayUnlockStatus
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.fail
import org.junit.Test

/**
 * The wallet area's results: stored Room rows and Kotlin SDK values become
 * the plain shapes of `src/wallet.ts`, every field copied, 64-bit values as
 * unsigned decimal strings (signed only for a transaction's net amount),
 * empty byte fields as null.
 */
class WalletResultsTest {

    private val walletId = ByteArray(32) { 0xAA.toByte() }
    private val identityId = ByteArray(32) { 0xBB.toByte() }
    private val created = Date(1_766_200_000_000)
    private val updated = Date(1_766_200_000_500)

    private val account = AccountEntity(
        id = 7,
        walletId = walletId,
        accountType = 0,
        accountIndex = 2,
        accountTypeName = "BIP44",
        balanceConfirmed = -1,
        balanceUnconfirmed = 5,
        externalHighestUsed = 3,
        internalHighestUsed = -1,
        standardTag = 0,
        registrationIndex = 0,
        keyClass = 0,
        userIdentityId = ByteArray(0),
        friendIdentityId = identityId,
        accountExtendedPubKeyBytes = null,
        createdAt = created,
        lastUpdated = updated,
    )

    @Test
    fun shouldCopyEveryFieldOfAWalletRow() {
        val row = WalletEntity(
            walletId = walletId,
            walletGroupId = ByteArray(0),
            networkRaw = 1,
            name = "Main",
            walletDescription = null,
            birthHeight = 1_200_000,
            syncedHeight = 1_250_000,
            lastSynced = -2,
            isImported = true,
            createdAt = created,
            lastUpdated = updated,
        )
        assertEquals(
            mapOf(
                "walletId" to "aa".repeat(32),
                "walletGroupId" to null,
                "networkRaw" to 1,
                "name" to "Main",
                "description" to null,
                "birthHeight" to 1_200_000,
                "syncedHeight" to 1_250_000,
                "lastSynced" to "18446744073709551614",
                "isImported" to true,
                "createdAtMs" to "1766200000000",
                "lastUpdatedMs" to "1766200000500",
            ),
            WalletResults.storedWallet(row),
        )
    }

    @Test
    fun shouldCopyAnAccountRowWithItsKeyAndUnsignedBalances() {
        val shaped = WalletResults.storedAccount(account)
        assertEquals(0, shaped["accountType"])
        assertEquals(2, shaped["accountIndex"])
        assertNull(shaped["userIdentityId"])
        assertEquals("bb".repeat(32), shaped["friendIdentityId"])
        assertEquals("18446744073709551615", shaped["balanceConfirmed"])
        assertEquals("5", shaped["balanceUnconfirmed"])
        assertEquals(-1, shaped["internalHighestUsed"])
        assertNull(shaped["extendedPublicKeyBytes"])
        assertEquals(15, shaped.size)
    }

    /** The SDK stores 32 zero bytes for an account that is no DashPay account. */
    @Test
    fun shouldGiveNoIdentityIdForAnAccountStoredWithZeros() {
        val zeros = account.copy(userIdentityId = ByteArray(32), friendIdentityId = ByteArray(32))
        val key = WalletResults.accountKey(zeros)
        assertNull(key["userIdentityId"])
        assertNull(key["friendIdentityId"])
        assertNull(WalletResults.storedAccount(zeros)["friendIdentityId"])

        // One byte that is not zero makes an id.
        val low = ByteArray(32).also { it[31] = 1 }
        val key1 = WalletResults.accountKey(account.copy(userIdentityId = low))
        assertEquals("00".repeat(31) + "01", key1["userIdentityId"])
    }

    @Test
    fun shouldGiveACoreAddressItsAccountKeyAndNoKeyType() {
        val row = CoreAddressEntity(
            walletId = account.walletId,
            address = "yXdUpyNT4QN2ZGHAzK9tGfV8QnGtt2WS9r",
            publicKey = ByteArray(0),
            poolTypeTag = 0,
            addressIndex = 4,
            derivationPath = "m/44'/1'/2'/0/4",
            isUsed = false,
            balance = 0,
            createdAt = created,
            lastUpdated = updated,
            accountId = 7,
        )
        val shaped = WalletResults.storedCoreAddress(row, account)
        assertEquals(WalletResults.accountKey(account), shaped["account"])
        assertNull(shaped["publicKey"])
        assertNull(shaped["keyType"])
        assertEquals("m/44'/1'/2'/0/4", shaped["derivationPath"])
        assertEquals(13, shaped.size)
    }

    /**
     * The rows store txids, outpoints and block hashes in wire order; they are
     * written in display order, as explorers and `sendCoreTransaction` show
     * them, and the outpoint as `<txid>:<vout>`.
     */
    @Test
    fun shouldCopyATxoAndATransactionWithASignedNetAmount() {
        val txid = ByteArray(32) { it.toByte() }
        val displayTxid = (31 downTo 0).joinToString("") { "%02x".format(it) }
        val spending = ByteArray(32) { (0x40 + it).toByte() }
        val displaySpending = (31 downTo 0).joinToString("") { "%02x".format(0x40 + it) }
        val txo = WalletResults.storedTxo(
            TxoEntity(
                outpoint = txid + byteArrayOf(2, 1, 0, 0),
                vout = 258,
                amount = 150_000_000,
                address = "yXdUpyNT4QN2ZGHAzK9tGfV8QnGtt2WS9r",
                txid = txid,
                spendingTxid = spending,
                createdAt = created,
                lastUpdated = updated,
            ),
        )
        assertEquals("$displayTxid:258", txo["outPointHex"])
        assertEquals(displayTxid, txo["txid"])
        assertEquals(displaySpending, txo["spendingTxid"])
        assertEquals("150000000", txo["amount"])
        assertEquals(14, txo.size)

        // The shared row holds the receiver's values; the entry is the payer's.
        val shared = TransactionEntity(
            txid = txid,
            transactionData = byteArrayOf(3, 0),
            context = 0,
            blockHash = null,
            hasBlockPosition = false,
            blockPosition = 9,
            netAmount = 150_000_000,
            fee = 7,
            firstSeen = 1_766_200_000,
            createdAt = created,
            lastUpdated = updated,
        )
        val transaction = WalletResults.storedTransaction(
            WalletTransaction(shared, netAmount = -150_000_226, direction = 1, fee = 226),
        )
        assertEquals("-150000226", transaction["netAmount"])
        assertEquals(1, transaction["direction"])
        assertEquals("226", transaction["fee"])
        assertNull(transaction["blockPosition"])
        assertNull(transaction["blockHash"])
        assertEquals(displayTxid, transaction["txid"])
        assertEquals("0300", transaction["transactionData"])
        assertEquals(16, transaction.size)

        // Not accounted yet for this wallet: null, never the shared row's values.
        val pending = WalletResults.storedTransaction(
            WalletTransaction(
                shared.copy(context = 2, blockHash = spending),
                netAmount = null,
                direction = null,
                fee = null,
            ),
        )
        assertEquals(displaySpending, pending["blockHash"])
        for (field in listOf("netAmount", "direction", "fee")) {
            assertNull(field, pending[field])
            assertEquals(true, pending.containsKey(field))
        }
        assertEquals(
            "0",
            WalletResults.storedTransaction(WalletTransaction(shared, 0, 2, null))["netAmount"],
        )

        val unspent = WalletResults.storedTxo(
            TxoEntity(
                outpoint = txid + byteArrayOf(0, 0, 0, 0),
                vout = 0,
                amount = 1,
                address = "yXdUpyNT4QN2ZGHAzK9tGfV8QnGtt2WS9r",
                txid = null,
                spendingTxid = null,
                createdAt = created,
                lastUpdated = updated,
            ),
        )
        assertEquals("$displayTxid:0", unspent["outPointHex"])
        assertNull(unspent["txid"])
        assertNull(unspent["spendingTxid"])
    }

    @Test
    fun shouldCopyAnIdentityKeyWithItsIdentityIndex() {
        val identity = IdentityEntity(identityId = identityId, networkRaw = 1, walletId = walletId, identityIndex = 3)
        val key = PublicKeyEntity(
            keyId = 1,
            purpose = "0",
            securityLevel = "2",
            keyType = "0",
            publicKeyData = byteArrayOf(3, 0x44),
            privateKeyKeychainIdentifier = null,
            identityId = Base58.encode(identityId),
        )
        val shaped = WalletResults.storedIdentityKey(key, identity)
        assertEquals("bb".repeat(32), shaped["identityId"])
        assertEquals(3, shaped["identityIndex"])
        assertEquals("0344", shaped["publicKeyData"])
        assertEquals(false, shaped["hasPrivateKeyIdentifier"])
        assertNull(shaped["disabledAt"])
        assertEquals(10, shaped.size)
    }

    /** The JSON of `accountBalances` keeps a `u64` above `Long.MAX_VALUE` as Rust wrote it. */
    @Test
    fun shouldReadAccountBalancesFromTheirJson() {
        val zero = "00".repeat(32)
        val json = """[{"typeTag":0,"standardTag":0,"index":0,"registrationIndex":0,"keyClass":0,""" +
            """"userIdentityId":"$zero","friendIdentityId":"$zero","confirmed":9223372036854775808,""" +
            """"unconfirmed":0,"immature":12,"locked":0,"keysUsed":4,"keysTotal":30}]"""
        val rows = WalletResults.accountBalances(json)
        assertEquals(1, rows.size)
        assertEquals("9223372036854775808", rows[0]["confirmed"])
        assertEquals("12", rows[0]["immature"])
        assertEquals(30.0, rows[0]["keysTotal"])
        assertEquals(zero, rows[0]["userIdentityId"])
        assertEquals(emptyList<Any>(), WalletResults.accountBalances("[]"))
    }

    @Test
    fun shouldRefuseAnAccountBalanceThatIsNotAWholeNumber() {
        val zero = "00".repeat(32)
        val json = """[{"typeTag":0,"standardTag":0,"index":0,"registrationIndex":0,"keyClass":0,""" +
            """"userIdentityId":"$zero","friendIdentityId":"$zero","confirmed":1.5,""" +
            """"unconfirmed":0,"immature":0,"locked":0,"keysUsed":0,"keysTotal":0}]"""
        try {
            WalletResults.accountBalances(json)
            fail("a fraction was read as a balance")
        } catch (error: BridgeException) {
            assertEquals("accountBalances: confirmed is not an unsigned integer", error.message)
        }
    }

    @Test
    fun shouldCopyABalanceAndAnUnlockStatus() {
        assertEquals(
            mapOf("confirmed" to "1", "unconfirmed" to "2", "immature" to "3", "locked" to "18446744073709551615"),
            WalletResults.walletBalance(ManagedPlatformWallet.Balance(1, 2, 3, -1)),
        )
        assertEquals(
            mapOf("pendingAccountBuilds" to 2, "seedMismatch" to true, "draining" to false),
            WalletResults.unlockStatus(DashPayUnlockStatus(draining = false, seedMismatch = true, pendingAccountBuilds = 2)),
        )
    }

    @Test
    fun shouldCopyTheStoredWalletMetadataWithNullsForWhatIsAbsent() {
        assertEquals(
            mapOf("name" to "Main", "description" to null, "networks" to listOf("testnet"), "birthHeight" to 7.0),
            WalletResults.keychainMetadata(WalletMetadata(name = "Main", networks = listOf("testnet"), birthHeight = 7)),
        )
    }

    @Test
    fun shouldCopyAProviderKeyAsTheIosShape() {
        assertEquals(
            mapOf(
                "index" to 4.0,
                "publicKey" to "ab",
                "legacyPublicKey" to null,
                "nodeId" to "cd",
                "privateKey" to null,
                "address" to null,
                "privateKeyWif" to null,
            ),
            WalletResults.providerKey(ProviderDerivedKey(4, "ab", null, "cd", null, null, null)),
        )
    }

    @Test
    fun shouldGiveEachFaucetOutcomeOnlyTheFieldsOfItsKind() {
        assertEquals(
            mapOf("kind" to "sent", "txid" to "aa", "amount" to 1.5),
            WalletResults.faucetOutcome(TestnetFaucetOutcome.Sent("aa", 1.5)),
        )
        assertEquals(
            mapOf("kind" to "rateLimited", "message" to "later"),
            WalletResults.faucetOutcome(TestnetFaucetOutcome.RateLimited("later")),
        )
        assertEquals(
            mapOf("kind" to "failed", "reason" to "no"),
            WalletResults.faucetOutcome(TestnetFaucetOutcome.Failed("no")),
        )
    }

    @Test
    fun shouldCopyOnlyThePublicHalfOfAKeyDerivedAtItsSlot() {
        val key = DerivedIdentityKey(
            keyType = KeyType.ECDSA_HASH160,
            identityIndex = 1,
            keyIndex = 2,
            derivationPath = "m/9'/1'/5'/0'/0'/1'/2'",
            publicKeyData = byteArrayOf(0x0a),
            publicKeyHash = byteArrayOf(0x0b),
            privateKeyData = byteArrayOf(0x55),
        )

        val copied = WalletResults.identityKeyAtSlot(key)

        assertEquals(
            mapOf(
                "keyType" to 2.0,
                "identityIndex" to 1.0,
                "keyIndex" to 2.0,
                "derivationPath" to "m/9'/1'/5'/0'/0'/1'/2'",
                "publicKeyData" to "0a",
                "publicKeyHash" to "0b",
            ),
            copied,
        )
    }
}
