package org.dashfoundation.example.ui.tokens

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.ShieldedTokenPurchaseAvailability
import org.dashfoundation.dashsdk.wallet.shieldedTokenShieldFromIdentity
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.services.tokens.GroupActionRuleEvaluator.BannerState
import org.dashfoundation.example.services.tokens.ProvenBalances
import org.dashfoundation.example.services.tokens.TokenAmounts
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.maybeSentNote
import org.dashfoundation.example.util.paymentMayHaveGoneThrough
import org.dashfoundation.example.util.toHex
import org.dashfoundation.example.util.withConsensusCode

// Putting tokens into a token's shielded pool as an identity (SH-40): shield a
// balance, and the pool choices the Mint and Direct Purchase forms add. Port
// of `TokenShieldActionView.swift` and of the pool halves of
// `TokenMintActionView.swift` and `TokenPurchaseActionView.swift` in
// `packages/swift-sdk/SwiftExampleApp/SwiftExampleApp/Views/TokenActions`; the
// accessibility identifiers are reused verbatim as test tags.
//
// Rust decides everything: whether the token has a pool, whether this identity
// may make the deposit by itself, which key signs, whether the credits cover
// the fee, and whether an earlier deposit is still unsettled. The note always
// goes to the default address of the wallet's shielded account 0.

/** The shielded account a deposit's note goes to, as on iOS. */
internal const val POOL_DEPOSIT_ACCOUNT = 0

/** Rust's answer on the token's pool, and how to ask again. */
internal class PoolAvailability(val state: ShieldedPurchaseAvailabilityState, val retry: () -> Unit)

/** Ask Rust whether [token] has a shielded pool, again for each manager, token and retry. */
@Composable
internal fun rememberPoolAvailability(manager: PlatformWalletManager?, token: TokenEntity): PoolAvailability {
    val shieldedService = LocalAppContainer.current.shieldedService
    var attempt by remember { mutableIntStateOf(0) }
    var state by remember {
        mutableStateOf<ShieldedPurchaseAvailabilityState>(ShieldedPurchaseAvailabilityState.Loading)
    }
    LaunchedEffect(manager, token.id.toHex(), attempt) {
        state = ShieldedPurchaseAvailabilityState.Loading
        state = when {
            !shieldedService.isAvailable -> ShieldedPurchaseAvailabilityState.Unsupported
            manager == null -> ShieldedPurchaseAvailabilityState.Failed
            else -> try {
                ShieldedPurchaseAvailabilityState.Loaded(
                    manager.shieldedTokenPurchaseAvailability(token.contractId, token.position),
                )
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                ShieldedPurchaseAvailabilityState.Failed
            }
        }
    }
    return PoolAvailability(state) { attempt++ }
}

/** A deposit into a token's shielded pool, and what the form says about it. */
internal enum class PoolDeposit(val title: String, val submitted: String, val mayHaveGoneThrough: String) {
    SHIELD(
        "Shield",
        "Shield submitted. Wallet > Shielded Tokens shows the note after a shielded sync.",
        "The shield may have gone through. Run a shielded sync and check the token's balances before " +
            "shielding again.",
    ),
    MINT(
        "Mint to shielded pool",
        "Mint submitted. The tokens go to this wallet's shielded token pool; Wallet > Shielded Tokens shows " +
            "them after a shielded sync.",
        "The mint may have gone through. Run a shielded sync and check Wallet > Shielded Tokens before " +
            "minting again.",
    ),
    PURCHASE(
        "Shielded purchase",
        "Purchase submitted. The tokens go to this wallet's shielded token pool; Wallet > Shielded Tokens " +
            "shows them after a shielded sync.",
        "The purchase may have gone through. Run a shielded sync and check the price, this identity's credits " +
            "and Wallet > Shielded Tokens before buying again.",
    ),
}

/**
 * Run [send] and say what became of the deposit. One that returns is
 * submitted, never complete: a shielded sync has to find the note. One that
 * fails with an error Rust marks as possibly sent ([paymentMayHaveGoneThrough])
 * is reported without inviting a second one. Either notice closes the form.
 * Any other error, an earlier deposit still unsettled included, means this one
 * was not sent and is rethrown for the form's error dialog.
 */
internal suspend fun poolDepositNotice(deposit: PoolDeposit, send: suspend () -> Unit): TokenActionNotice {
    val message = try {
        send()
        deposit.submitted
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        if (!paymentMayHaveGoneThrough(e)) throw e
        listOf(maybeSentNote(e, deposit.mayHaveGoneThrough), withConsensusCode(e.message.orEmpty(), e))
            .filter { it.isNotBlank() }.joinToString("\n\n")
    }
    return TokenActionNotice(deposit.title, message, POOL_DEPOSIT_OUTCOME_TAG)
}

internal const val POOL_DEPOSIT_OUTCOME_TAG = "tokenPoolDeposit.outcome"

@Composable
internal fun PoolProvingNote() {
    Text(
        "Proving and submitting. Building the shielded proofs can take a minute or more.",
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.testTag("tokenPoolDeposit.proving"),
    )
}

@Composable
internal fun PoolUnavailableText(note: ShieldedUnavailableNote, testTag: String, onRetry: () -> Unit) {
    Text(
        note.text,
        style = MaterialTheme.typography.bodySmall,
        color = if (note.isError) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.testTag(testTag),
    )
    if (note.offersRetry) {
        TextButton(onClick = onRetry, modifier = Modifier.testTag("$testTag.retry")) { Text("Retry") }
    }
}

// ── Mint destination ───────────────────────────────────────────────────

/** Where newly minted tokens go. ← Swift `MintDestination`. */
internal enum class MintDestination(val label: String) {
    IdentityBalance("Identity balance"),
    ShieldedPool("Shielded pool"),
}

/**
 * Why the pool is not offered as a mint destination, or null when it is: Rust
 * says the token has a pool, and the token lets a mint choose its destination.
 * Whether this identity may make the mint alone is Rust's call on submit.
 */
internal fun mintPoolUnavailableNote(
    state: ShieldedPurchaseAvailabilityState,
    allowsChoosingDestination: Boolean,
): ShieldedUnavailableNote? = when (state) {
    ShieldedPurchaseAvailabilityState.Loading -> CHECKING_POOL_NOTE
    ShieldedPurchaseAvailabilityState.Unsupported -> ShieldedUnavailableNote(
        "This build has no shielded support, so minting into the shielded pool isn't offered.",
        isError = false,
        offersRetry = false,
    )
    ShieldedPurchaseAvailabilityState.Loaded(ShieldedTokenPurchaseAvailability.NoShieldedPool) ->
        ShieldedUnavailableNote(
            "This token has no shielded pool, so it can only be minted to an identity.",
            isError = false,
            offersRetry = false,
        )
    ShieldedPurchaseAvailabilityState.Loaded(ShieldedTokenPurchaseAvailability.Available) ->
        if (allowsChoosingDestination) {
            null
        } else {
            ShieldedUnavailableNote(
                "This token mints to a fixed destination, so it can't be minted into its shielded pool.",
                isError = false,
                offersRetry = false,
            )
        }
    else -> ShieldedUnavailableNote(
        "Couldn't read this token's configuration, so minting into its shielded pool isn't offered.",
        isError = true,
        offersRetry = true,
    )
}

/**
 * Whether the Mint form may send to [destination]: a mint into the pool needs
 * Rust's answer that it is offered ([poolUnavailable] null) and the identity's
 * wallet, any other a recipient.
 */
internal fun canMintTo(
    destination: MintDestination,
    poolUnavailable: ShieldedUnavailableNote?,
    hasWallet: Boolean,
    hasRecipient: Boolean,
): Boolean = when (destination) {
    MintDestination.ShieldedPool -> poolUnavailable == null && hasWallet
    MintDestination.IdentityBalance -> hasRecipient
}

/** Why a balance can't be shielded, or null when Rust says the token has a pool. */
internal fun shieldUnavailableNote(state: ShieldedPurchaseAvailabilityState): ShieldedUnavailableNote? =
    when (state) {
        ShieldedPurchaseAvailabilityState.Loading -> CHECKING_POOL_NOTE
        ShieldedPurchaseAvailabilityState.Unsupported -> ShieldedUnavailableNote(
            "This build has no shielded support, so shielding isn't offered.",
            isError = false,
            offersRetry = false,
        )
        ShieldedPurchaseAvailabilityState.Loaded(ShieldedTokenPurchaseAvailability.Available) -> null
        ShieldedPurchaseAvailabilityState.Loaded(ShieldedTokenPurchaseAvailability.NoShieldedPool) ->
            ShieldedUnavailableNote(
                "This token has no shielded pool, so its balance can't be shielded.",
                isError = false,
                offersRetry = false,
            )
        else -> ShieldedUnavailableNote(
            "Couldn't read this token's configuration, so shielding isn't offered.",
            isError = true,
            offersRetry = true,
        )
    }

private val CHECKING_POOL_NOTE = ShieldedUnavailableNote(
    "Checking whether this token has a shielded pool…",
    isError = false,
    offersRetry = false,
)

/**
 * The Mint form's **Destination** section. The choice is shown when the pool is
 * offered, and also while it is not but was chosen, so only the user changes it.
 */
@Composable
internal fun MintDestinationSection(
    unavailable: ShieldedUnavailableNote?,
    selected: MintDestination,
    enabled: Boolean,
    namesGroup: Boolean,
    onSelect: (MintDestination) -> Unit,
    onRetry: () -> Unit,
) {
    FormSection(title = "Destination") {
        if (unavailable != null) PoolUnavailableText(unavailable, "tokenMint.poolUnavailable", onRetry)
        if (unavailable != null && selected == MintDestination.IdentityBalance) {
            LabeledContent("Destination", MintDestination.IdentityBalance.label)
            return@FormSection
        }
        SegmentedChoice(
            options = MintDestination.entries,
            selected = selected,
            label = { it.label },
            testTag = "tokenMint.destination",
            enabled = enabled,
            onSelect = onSelect,
        )
        if (selected == MintDestination.ShieldedPool) {
            Text(
                "The new tokens go to this wallet's own address in the token's shielded pool, not to an " +
                    "identity's token balance. This identity pays the fee in credits. They appear in Wallet > " +
                    "Shielded Tokens after a shielded sync.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag("tokenMint.toPoolNote"),
            )
            if (namesGroup) {
                Text(
                    "This token's mint rule names a group. A mint into the pool is sent by this identity " +
                        "alone, with no group action, so it goes out only if this identity's power meets the " +
                        "group's threshold by itself.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("tokenMint.toPoolGroupNote"),
                )
            }
        }
    }
}

// ── Shield ─────────────────────────────────────────────────────────────

/**
 * Whether [amount] may be shielded: positive, and within [balance] when one is
 * known. Platform decides for an unknown balance, which is not zero.
 */
internal fun canShield(amount: ULong?, balance: ULong?): Boolean =
    amount != null && amount > 0uL && (balance == null || amount <= balance)

/**
 * Move part of an identity's token balance into the token's shielded pool
 * through `shieldedTokenShieldFromIdentity`. ← `TokenShieldActionView.swift`.
 */
@Composable
internal fun ShieldForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    val token = context.token
    val container = LocalAppContainer.current
    val sdk by LocalAppState.current.sdk.collectAsStateWithLifecycle()
    var amountText by rememberSaveable { mutableStateOf("") }
    val pool = rememberPoolAvailability(context.manager, token)
    val unavailable = shieldUnavailableNote(pool.state)
    val balance = rememberStoredBalance(context)
    val amount = TokenAmounts.parse(amountText, token.decimals)

    TokenActionScaffold(
        title = "Shield",
        context = context,
        banner = BannerState.None, // a shield is never group-gated
        bannerActionLabel = "shield",
        submitLabel = "Shield",
        canSubmit = unavailable == null && canShield(amount, balance),
        viewModel = viewModel,
        navController = navController,
        submitTestTag = "tokenShield.submit",
        // The proof takes a while and its answer is this entry's: stay for it.
        backBlocked = viewModel.isSubmitting,
        tokenSummaryRows = {
            LabeledContent("Balance", balance?.let { TokenAmounts.format(it, token.decimals) } ?: "Unavailable")
        },
        onSubmit = {
            val manager = context.manager ?: return@TokenActionScaffold
            val walletId = context.identity.walletId ?: return@TokenActionScaffold
            val submitted = amount ?: return@TokenActionScaffold
            val identityId = context.identity.identityId
            viewModel.submit {
                val notice = poolDepositNotice(PoolDeposit.SHIELD) {
                    val newBalance = manager.shieldedTokenShieldFromIdentity(
                        walletId = walletId,
                        identityId = identityId,
                        contractId = token.contractId,
                        tokenPosition = token.position,
                        amount = submitted,
                        shieldedAccount = POOL_DEPOSIT_ACCOUNT,
                    )
                    ProvenBalances.persist(
                        "{\"${Base58.encode(identityId)}\":\"$newBalance\"}",
                        token, container.database.tokenDao(), sdk, context.identity.networkRaw,
                        identityDao = container.database.identityDao(),
                    )
                }
                viewModel.showNoticeUntilDismissed(notice)
            }
        },
    ) {
        if (unavailable != null) {
            FormSection { PoolUnavailableText(unavailable, "tokenShield.unavailable", pool.retry) }
            return@TokenActionScaffold
        }
        FormSection {
            Text(
                "Moves tokens from this identity's balance into the token's shielded pool, as a note to this " +
                    "wallet's own shielded address. The identity pays the fee in credits.",
                style = MaterialTheme.typography.bodyMedium,
            )
        }
        AmountSection(
            value = amountText,
            onValueChange = { amountText = it },
            errorText = if (amount != null && balance != null && amount > balance) {
                "Amount exceeds your balance."
            } else {
                null
            },
            testTag = "tokenShield.amount",
        )
        if (balance == null) {
            Text(
                "This identity's balance of the token isn't known here, so the amount isn't checked against it. " +
                    "Platform refuses a shield above the balance.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        if (viewModel.isSubmitting && viewModel.notice == null) PoolProvingNote()
    }
}
