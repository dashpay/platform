package org.dashfoundation.example.ui.contracts.moderation

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.dashfoundation.dashsdk.moderation.ContractFeeClaimEligibility
import org.dashfoundation.dashsdk.moderation.ContractIdentityModerationOffer
import org.dashfoundation.dashsdk.moderation.ContractModerationOffer
import org.dashfoundation.dashsdk.moderation.ContractModeratorRole
import org.dashfoundation.dashsdk.moderation.ContractModeratorsPotTeam
import org.dashfoundation.dashsdk.moderation.ContractUserModerationAction
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.example.di.AppContainer

// Who may moderate a contract and who may claim its fee pots, as Rust answers
// for each loaded wallet. Port of `ContractModerationOfferStore.swift` and of
// the eligibility half of `ContractFeePotsSection.swift`
// (SwiftExampleApp/Views/ContractModeration). The screens show a control only
// for an identity an answer names. Whether the target, document, team action
// or pot admits it is Platform's to answer when it is sent.

/** What the wallets asked answered, each answer with the wallet (hex id) that gave it. */
internal data class WalletAnswers<T>(
    val answers: List<Pair<String, T>> = emptyList(),
    val errors: List<String> = emptyList(),
    /** Wallets holding identities on this network that are not loaded, so they were not asked. */
    val unloaded: Int = 0,
    /** Loaded wallets that were asked, whether they answered or failed. */
    val asked: Int = 0,
) {
    val errorText: String? get() = errors.distinct().sorted().takeIf { it.isNotEmpty() }?.joinToString("; ")
}

/**
 * Ask every wallet of [walletIds]. [ask] gives null for a wallet that is not
 * loaded. A wallet whose answer fails is skipped and its error kept; the
 * others' answers stand.
 */
internal suspend fun <T> askWallets(
    walletIds: List<String>,
    ask: (walletId: String) -> (suspend () -> T)?,
): WalletAnswers<T> {
    val answers = mutableListOf<Pair<String, T>>()
    val errors = mutableListOf<String>()
    var unloaded = 0
    for (walletId in walletIds) {
        val question = ask(walletId)
        if (question == null) {
            unloaded++
            continue
        }
        try {
            answers += walletId to question()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            errors += moderationErrorText(e)
        }
    }
    return WalletAnswers(answers, errors, unloaded, asked = walletIds.size - unloaded)
}

/**
 * Keeps the newest answer of [askWallets]: an answer to a superseded question
 * is dropped. [answers] is null before the first one.
 */
internal class WalletAnswersLoader<T> {
    var answers by mutableStateOf<WalletAnswers<T>?>(null)
        private set
    var isLoading by mutableStateOf(false)
        private set
    private var generation = 0

    suspend fun reload(
        walletIds: List<String>,
        isCurrent: () -> Boolean,
        ask: (walletId: String) -> (suspend () -> T)?,
    ) {
        val mine = ++generation
        isLoading = true
        try {
            val result = askWallets(walletIds, ask)
            if (mine == generation && isCurrent()) answers = result
        } finally {
            if (mine == generation) isLoading = false
        }
    }
}

/**
 * The loaded wallet [walletIdHex] names and the signer handle of its manager,
 * looked up when a call is made and never held in composition. Null when it is
 * not loaded, or the active manager is on another network than [sdk], as it can
 * be during a network switch.
 */
internal fun moderationWallet(
    container: AppContainer,
    sdk: Sdk,
    walletIdHex: String,
): Pair<ManagedPlatformWallet, Long>? {
    val manager = container.walletManagerStore.activeManager.value?.takeIf { it.network == sdk.network }
    return manager?.wallets?.value?.get(walletIdHex)?.let { it to manager.signerHandle }
}

internal const val WALLET_NOT_LOADED = "The wallet that holds this identity is not loaded."

/**
 * One identity Rust named, with the wallet that holds it. Two wallets can hold
 * the same identity, so the wallet is part of the id.
 */
internal data class Moderator(val walletIdHex: String, val offer: ContractIdentityModerationOffer) {
    val id: String get() = "${offer.identityId}.$walletIdHex"
    val identityId: String get() = offer.identityId
}

/** The merged answer of the loaded wallets. ← Swift `ContractModerationOfferStore`. */
internal class ModerationOffers(private val answers: WalletAnswers<ContractModerationOffer>?) {
    val moderators: List<Moderator> = answers?.answers.orEmpty().flatMap { (walletId, offer) ->
        offer.identities.map { Moderator(walletId, it) }
    }

    /** Wallets were asked, answered without error and named nobody. False when none was asked. */
    val nobodyModerates: Boolean
        get() = answers != null && answers.errors.isEmpty() && answers.asked > 0 && moderators.isEmpty()

    /** No wallet is linked to an identity on this network, so none was asked. */
    val noLinkedWallet: Boolean get() = answers != null && answers.asked == 0 && answers.unloaded == 0

    /** The identities Rust lets moderate an identity on the contract's lists. */
    val userModerators: List<Moderator> get() = moderators.filter { it.offer.userActions.isNotEmpty() }

    /** The identities Rust lets act on documents of [documentTypeName]. */
    fun documentModerators(documentTypeName: String): List<Moderator> =
        moderators.filter { it.offer.documentType(documentTypeName) != null }

    /** The identities Rust lets restore documents of [documentTypeName]. */
    fun restorers(documentTypeName: String): List<Moderator> =
        moderators.filter { it.offer.documentType(documentTypeName)?.restore == true }

    /** The identities Rust lets approve team actions. */
    val approvers: List<Moderator> get() = moderators.filter { it.offer.approveTeamActions }

    /** The document types some identity may act on, by name. */
    val documentTypeNames: List<String>
        get() = moderators.flatMap { m -> m.offer.documentTypes.map { it.documentTypeName } }.distinct().sorted()
}

/** An identity some loaded wallet's answer named for a pot, with that wallet, which signs the claim. */
internal data class FeePotClaimant(
    val identityId: String,
    val walletIdHex: String,
    /** What Rust says a claim would pay its holding, for a contract that declares fee shares. */
    val feeShareOwed: ULong? = null,
) {
    val id: String get() = "$identityId.$walletIdHex"
}

/** The identities the wallets' answers name for [pot], in the order the wallets were asked. */
internal fun feePotClaimants(
    pot: ContractFeePot,
    answers: WalletAnswers<ContractFeeClaimEligibility>?,
): List<FeePotClaimant> = answers?.answers.orEmpty().flatMap { (walletId, eligibility) ->
    eligibility.claimants(pot).map { identityId ->
        FeePotClaimant(
            identityId,
            walletId,
            eligibility.feeShareOwed.takeIf { pot == ContractFeePot.OWNER }
                ?.firstOrNull { it.identityId == identityId }?.owed,
        )
    }
}

internal val ContractFeePot.title: String
    get() = when (this) {
        ContractFeePot.OWNER -> "Owner Pot"
        ContractFeePot.MODERATORS -> "Moderators Pot"
    }

internal val ContractModeratorsPotTeam.title: String
    get() = when (this) {
        ContractModeratorsPotTeam.NO_MODERATION -> "None (no moderation declared)"
        ContractModeratorsPotTeam.DECLARED -> "The declared team"
        ContractModeratorsPotTeam.ELECTED_INTERIM -> "The interim team (no charter seated)"
        ContractModeratorsPotTeam.ELECTED_SEATED -> "The seated team (leader and active members)"
    }

internal val ContractModeratorRole.title: String
    get() = when (this) {
        ContractModeratorRole.OWNER -> "Contract owner"
        ContractModeratorRole.APPOINTED_MODERATOR -> "Appointed moderator"
        ContractModeratorRole.INTERIM_MODERATOR -> "Interim moderator"
        ContractModeratorRole.TEAM_LEADER -> "Team leader"
        ContractModeratorRole.TEAM_MEMBER -> "Team member"
    }

internal val ContractUserModerationAction.title: String
    get() = when (this) {
        ContractUserModerationAction.BAN -> "Ban"
        ContractUserModerationAction.UNBAN -> "Unban"
        ContractUserModerationAction.SUSPEND -> "Suspend"
        ContractUserModerationAction.UNSUSPEND -> "Unsuspend"
        ContractUserModerationAction.WARN -> "Warn"
        ContractUserModerationAction.CLEAR_WARNINGS -> "Clear Warnings"
    }
