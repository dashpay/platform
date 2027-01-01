package org.dashfoundation.example.ui.masternodes

import androidx.lifecycle.SavedStateHandle
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.wallet.IdentityWithdrawalAmounts
import org.dashfoundation.dashsdk.wallet.MasternodeSource
import org.dashfoundation.dashsdk.wallet.MasternodeWithdrawalKeys
import org.dashfoundation.dashsdk.wallet.MasternodeWithdrawalSigningKey
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.dashsdk.wallet.WithdrawalPayout
import org.dashfoundation.example.testing.nativeWalletError
import org.dashfoundation.example.ui.credits.PaymentFormViewModel
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** One masternode of a wallet: the voting key lookup and the claim of its credits. */
@OptIn(ExperimentalCoroutinesApi::class)
class WalletMasternodeDetailViewModelTest {
    private data class Claim(
        val amount: Long,
        val key: MasternodeWithdrawalSigningKey,
        val destination: String?,
        val hint: Long?,
    )

    private class FakeWallet(var rows: List<PlatformMasternode>) : WalletMasternodeCalls {
        var keys = MasternodeWithdrawalKeys(ownerKeyIndex = 4, transferKeyInWallet = true, payoutAddress = "yPayout")
        var lookup: suspend () -> List<ByteArray> = { emptyList() }
        var claim: suspend () -> Long = { 900_000_000L }
        val claims = mutableListOf<Claim>()
        override suspend fun masternodes(walletId: ByteArray) = rows
        val stored = mutableMapOf<String, Long>()
        val hints = mutableListOf<Long?>()
        override suspend fun withdrawalKeys(
            walletId: ByteArray,
            proTxHash: ByteArray,
            ownerKeyIndexHint: Long?,
        ): MasternodeWithdrawalKeys {
            hints += ownerKeyIndexHint
            return keys
        }
        override suspend fun storedAddressIndex(walletId: ByteArray, address: String) = stored[address]
        override suspend fun proTxHashes(votingKeyId: ByteArray) = lookup()
        override suspend fun withdrawalAmounts(balance: Long) =
            IdentityWithdrawalAmounts(minimum = 100_000_000L, maximum = balance - 400_000_000L, feeReserve = 400_000_000L)
        override suspend fun withdrawalPayout(amount: Long) = WithdrawalPayout(10L, amount - 10L, 100_000_000L)
        override suspend fun withdraw(
            walletId: ByteArray,
            proTxHash: ByteArray,
            amountCredits: Long,
            signingKey: MasternodeWithdrawalSigningKey,
            destinationAddress: String?,
            ownerKeyIndexHint: Long?,
        ): Long {
            claims += Claim(amountCredits, signingKey, destinationAddress, ownerKeyIndexHint)
            return claim()
        }
    }

    private val walletId = ByteArray(32) { 7 }
    private val wallet = FakeWallet(listOf(owned(1), owned(2)))
    private val model = WalletMasternodeDetailViewModel(walletId, hash(1))
    private val form = PaymentFormViewModel(SavedStateHandle())
    private val balance = 2_000_000_000L
    private val sdk = Any()

    private fun owned(
        fill: Int,
        order: Long = fill.toLong(),
        status: Int = 0,
        isEvonode: Boolean = true,
        votes: Boolean = true,
    ) = PlatformMasternode(
        proTxHash = hash(fill), hasRegistration = true, registrationHeight = 1, orderIndex = order,
        typeIndex = fill.toLong(), isEvonode = isEvonode, revoked = false, revocationReason = 0, status = status,
        txCount = 1, collateralTxid = ByteArray(32) { it.toByte() }, collateralVout = 3, ownerKeyHash = null,
        votingKeyHash = if (votes) ByteArray(20) { 5 } else null, serviceAddress = null, platformHttpPort = null,
        ownerAddress = "yOwner$fill", votingAddress = null, operatorPublicKey = null, platformNodeId = null,
        payoutAddress = "yPayout", operatorPseudoAddress = null, platformNodeAddress = null,
        operatorInWallet = false, operatorAccountType = 0, operatorKeyIndex = 0, platformInWallet = false,
        platformAccountType = 0, platformKeyIndex = 0, platformOwnershipChecked = false,
        source = MasternodeSource.WALLET, label = null,
    )

    private fun open(read: suspend (String) -> Long? = { balance }) = model.bind(wallet, wallet, sdk, read)

    private fun submit() = form.submit(pay = model.claim()!!)

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun `should list the masternodes that vote with the voting key in display order`() {
        open()
        assertNull("not asked yet", model.votingKeyMasternodes)
        wallet.lookup = { listOf(ByteArray(32) { it.toByte() }) }
        model.loadVotingKeyMasternodes()
        assertTrue(model.votingKeyMasternodes!!.single().startsWith("1f1e1d"))
    }

    @Test
    fun `should show no count after a failed voting key lookup`() {
        open()
        model.loadVotingKeyMasternodes()
        assertEquals(emptyList<String>(), model.votingKeyMasternodes)
        wallet.lookup = { throw nativeWalletError(99, "no masternode list", null) }
        model.loadVotingKeyMasternodes()
        assertNull(model.votingKeyMasternodes)
        assertTrue(model.votingKeyError!!.contains("no masternode list"))
        assertFalse(model.votingKeyLoading)
    }

    @Test
    fun `should offer a claim only with a balance and a key the wallet holds`() {
        open()
        assertTrue(model.canClaim)
        wallet.keys = MasternodeWithdrawalKeys(null, false, "yPayout")
        val without = WalletMasternodeDetailViewModel(walletId, hash(1))
        without.bind(wallet, wallet, sdk) { balance }
        assertFalse(without.canClaim)
        val empty = WalletMasternodeDetailViewModel(walletId, hash(1))
        wallet.keys = MasternodeWithdrawalKeys(1, false, "yPayout")
        empty.bind(wallet, wallet, sdk) { null }
        assertFalse(empty.canClaim)
        assertTrue(empty.balanceError!!.contains("no Platform identity"))
    }

    @Test
    fun `should give Rust the stored index of the owner key to verify`() {
        wallet.stored["yOwner1"] = 42
        open()
        val other = WalletMasternodeDetailViewModel(walletId, hash(2))
        other.bind(wallet, wallet, sdk) { balance }
        assertEquals("none for an address the wallet did not store", listOf(42L, null), wallet.hints)
    }

    @Test
    fun `should read no credits of a masternode that is not an evonode`() {
        wallet.rows = listOf(owned(1, isEvonode = false))
        open { error("read a balance") }
        assertTrue(model.loaded)
        assertNull(model.keys)
        assertNull(model.balanceError)
    }

    @Test
    fun `should claim to the destination typed when the wallet holds the payout key`() {
        open()
        model.openForm()
        assertEquals("the largest claim", "0.016", model.amountText)
        model.destinationText = " yElsewhere "
        submit()
        assertEquals(
            Claim(1_600_000_000L, MasternodeWithdrawalSigningKey.TRANSFER, "yElsewhere", 4L),
            wallet.claims.single(),
        )
        assertTrue(form.isDone)
        assertFalse(model.formOpen)
        assertEquals(900_000_000L, model.balance)
        assertTrue(model.claimResult!!.contains("Withdrawal submitted"))
    }

    @Test
    fun `should state no destination with the owner key`() {
        wallet.keys = MasternodeWithdrawalKeys(4, false, "yPayout")
        open()
        model.openForm()
        submit()
        assertEquals(MasternodeWithdrawalSigningKey.OWNER, wallet.claims.single().key)
        assertNull(wallet.claims.single().destination)
    }

    @Test
    fun `should describe no claim for an amount Rust does not allow`() {
        open()
        model.openForm()
        for (text in listOf("", "x", "0.0001", "0.02")) {
            model.amountText = text
            assertNull(text, model.claim())
        }
    }

    @Test
    fun `should hold an unconfirmed claim through a balance read until it is released`() {
        open()
        model.openForm()
        wallet.claim = { throw nativeWalletError(42, "no proof", PaymentDelivery.MAYBE_SENT) }
        submit()
        assertFalse(form.permitsPayment)
        assertTrue(claimFailureText(form.failure!!).startsWith(MasternodeCredits.UNCONFIRMED_NOTE))
        model.refreshBalance()
        assertFalse("a balance read releases nothing", form.permitsPayment)
        form.release()
        assertTrue(form.permitsPayment)
    }

    @Test
    fun `should allow a corrected claim after one that was not sent`() {
        open()
        model.openForm()
        wallet.claim = { throw nativeWalletError(2, "wrong network", PaymentDelivery.NOT_SENT) }
        submit()
        assertTrue(form.permitsPayment)
        assertTrue("the form stays open to correct it", model.formOpen)
        assertTrue(claimFailureText(form.failure!!).contains("wrong network"))
    }

    @Test
    fun `should drop the answer of a manager no longer bound`() {
        val slow = CompletableDeferred<Long?>()
        open { slow.await() }
        val other = FakeWallet(emptyList())
        model.bind(other, other, sdk) { null }
        slow.complete(balance)
        assertNull(model.balance)
        assertNull(model.record)
        assertTrue(model.loaded)
    }

    @Test
    fun `should list every wallet's masternodes in registration order`() = runTest {
        val first = "01".repeat(32)
        val second = "02".repeat(32)
        val rows = readWalletMasternodes(listOf(first, second)) { id ->
            if (id[0].toInt() == 1) listOf(owned(3, order = 9), owned(4, order = 2, status = 2)) else listOf(owned(5))
        }
        assertEquals(listOf("Evonode 4", "Evonode 3", "Evonode 5"), rows.map { it.title })
        assertEquals(listOf("Evonode 3", "Evonode 5"), visibleMasternodes(rows, showRetired = false).map { it.title })
        assertEquals(rows, visibleMasternodes(rows, showRetired = true))
    }

    @Test
    fun `should offer to vote only the masternodes with a voting key`() {
        val rows = listOf(owned(1), owned(2, votes = false)).map { WalletMasternode("ab".repeat(32), it) }
        val offered = votingMasternodes(rows)
        assertEquals(listOf(rows[0]), offered)
        assertEquals("Evonode 1 (01010101…)", votingMasternodeLabel(offered[0], severalWallets = false))
        assertEquals("Evonode 1 (01010101…, wallet abababab)", votingMasternodeLabel(offered[0], severalWallets = true))
    }

    @Test
    fun `should keep the picked masternode while it is offered`() {
        val rows = listOf(owned(1), owned(2)).map { WalletMasternode("ab".repeat(32), it) }
        assertEquals(rows[1], keptPick(rows[1], rows))
        assertEquals("gone, so the first one", rows[0], keptPick(rows[1], rows.take(1)))
        assertEquals("wallets that loaded late", rows[0], keptPick(null, rows))
        assertNull(keptPick(rows[1], emptyList()))
    }

    @Test
    fun `should word the keys and the collateral as Rust gives them`() {
        assertTrue(withdrawalKeysNote(MasternodeWithdrawalKeys(1, true, null)).startsWith("Payout address key"))
        assertTrue(withdrawalKeysNote(MasternodeWithdrawalKeys(1, false, null)).startsWith("Owner key"))
        assertTrue(withdrawalKeysNote(MasternodeWithdrawalKeys(null, false, null)).startsWith("Neither"))
        assertEquals("Owner key #1", claimSigningKeyLabel(MasternodeWithdrawalKeys(1, false, null)))
        assertTrue(collateralText(owned(1))!!.startsWith("1f1e"))
        assertTrue(collateralText(owned(1))!!.endsWith(":3"))
    }
}
