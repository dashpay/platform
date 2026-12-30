package org.dashfoundation.dashsdk.batch

import kotlinx.serialization.json.JsonObject

/**
 * The evidence of a wallet write's waits, as a `platform_wallet_*_with_wait_result`
 * function writes it (`packages/rs-platform-wallet-ffi/src/wait_result.rs`, which states the
 * contract, over `platform_wallet::WriteEvidence`): one [StepEvidence] per state transition
 * the write is made of, in the order they were sent.
 *
 * Each step is there, either with what this call's wait for it established
 * ([StepWait.Waited], the same [WaitEvidence] a typed write of the SDK returns) or with the
 * reason the call holds no result of a wait for it ([StepWait.Absent]). Rust verified the
 * waits and decided each entry; nothing was read from the network again to fill it in. This
 * type only carries it.
 *
 * A write that succeeded normally hands it back. Whether the write succeeded is its result
 * code's to say, never this evidence's: a success that comes with none (a bug on the Rust side,
 * which logs it) still returned its value.
 */
data class WalletWriteEvidence(val steps: List<StepEvidence>)

/** One state transition of a wallet write and what the call knows of the wait for it. */
data class StepEvidence(val step: WriteStep, val wait: StepWait)

/**
 * Which of a wallet write's state transitions a step is, by the name Rust writes for it
 * (`platform_wallet::WriteStep::name`). A step is named for what its transition does in the
 * write, so two transitions of one kind in the same write have different names. A name this
 * SDK version does not know is [Other], kept as it was written.
 */
sealed interface WriteStep {
    /** The step's name as Rust wrote it. */
    val name: String

    /** The identity create paid by an asset lock. */
    data object IdentityCreate : WriteStep {
        override val name: String get() = "identity_create"
    }

    /** The identity create paid from Platform addresses. */
    data object IdentityCreateFromAddresses : WriteStep {
        override val name: String get() = "identity_create_from_addresses"
    }

    /** The identity top-up paid by an asset lock. */
    data object IdentityTopUp : WriteStep {
        override val name: String get() = "identity_top_up"
    }

    /** The identity top-up paid from Platform addresses. */
    data object IdentityTopUpFromAddresses : WriteStep {
        override val name: String get() = "identity_top_up_from_addresses"
    }

    /** The credit transfer from an identity to another identity. */
    data object IdentityCreditTransfer : WriteStep {
        override val name: String get() = "identity_credit_transfer"
    }

    /** The credit transfer from an identity to Platform addresses. */
    data object IdentityCreditTransferToAddresses : WriteStep {
        override val name: String get() = "identity_credit_transfer_to_addresses"
    }

    /** The credit withdrawal from an identity to a Core address. */
    data object IdentityCreditWithdrawal : WriteStep {
        override val name: String get() = "identity_credit_withdrawal"
    }

    /** A step this SDK version does not know, by the name Rust wrote. */
    data class Other(override val name: String) : WriteStep

    companion object {
        private val known: Map<String, WriteStep> = listOf(
            IdentityCreate,
            IdentityCreateFromAddresses,
            IdentityTopUp,
            IdentityTopUpFromAddresses,
            IdentityCreditTransfer,
            IdentityCreditTransferToAddresses,
            IdentityCreditWithdrawal,
        ).associateBy { it.name }

        /** The step Rust wrote as [name]; [Other] for a name this version does not know. */
        fun named(name: String): WriteStep = known[name] ?: Other(name)
    }
}

/** What a wallet write's call knows of the wait for one of its state transitions. */
sealed interface StepWait {
    /** This call waited for the transition's result, and the wait established [evidence]. */
    data class Waited(val evidence: WaitEvidence) : StepWait

    /** The step succeeded and this call holds no result of a wait for it, for [reason]. */
    data class Absent(val reason: AbsentWait) : StepWait
}

/**
 * Why a successful step of a wallet write carries no evidence of a wait, as Rust names it
 * and tags it (`platform_wallet::AbsentWait::name` and `tag`).
 */
sealed interface AbsentWait {
    /**
     * An earlier call sent the step's transition. This call found its result with a proved
     * read and took it over: it sent nothing and waited for nothing.
     */
    data object EarlierResultAdopted : AbsentWait

    /**
     * This call sent the transition and its wait returned no verified result. Proved reads
     * made afterwards showed that the transition executed.
     */
    data object ProvedByLaterRead : AbsentWait

    /** A reason this SDK version does not model, with its whole native object. */
    data class Other(val tag: Int, val payload: JsonObject) : AbsentWait
}
