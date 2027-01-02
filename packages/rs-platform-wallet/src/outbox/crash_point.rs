//! Named stages of a pending operation, and of the asset lock that pays for
//! one, at which a development build can be made to stop dead, to test what a
//! restart finds.
//!
//! A build with debug assertions reads the environment variable
//! [`CRASH_AT_VARIABLE`] once. When it names a stage, reaching that stage
//! writes one line that starts with [`CRASH_LOG_PREFIX`] to standard error
//! and to the log, and aborts the process. A build without debug assertions
//! has none of this code: the variable is not read and nothing aborts.

/// A stage of a pending operation a development build can stop at.
///
/// The first three are of the asset lock that pays for an operation, before
/// the operation is recorded: an operation nothing locked for has none of
/// them, and a resumed lock has only the last. The last two are of a Core
/// payment, which is no pending operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// The row of a new asset lock is stored, and its transaction is not sent.
    LockRowStored,
    /// The asset lock's transaction was handed to the Core network, and its
    /// row does not say so yet.
    LockBroadcast,
    /// The asset lock's proof is known, and the operation it pays for is not
    /// recorded.
    LockProved,
    /// The operation is recorded and nothing is signed.
    Reserved,
    /// The signed bytes are stored and the dispatch is not claimed.
    BytesStored,
    /// The dispatch is claimed, durably, and nothing was sent.
    DispatchClaimed,
    /// The bytes were handed to the network and the outcome is not known.
    Dispatched,
    /// The outcome is known and is not in the wallet's state.
    OutcomeKnown,
    /// The outcome is durably in the wallet's state and the record is open.
    Applied,
    /// The signed transaction of a Core payment is stored, and it is not sent.
    PaymentRowStored,
    /// The transaction of a Core payment was handed to the Core network, and
    /// nothing was done with the answer yet.
    PaymentSent,
}

impl Stage {
    /// Every stage, those of an operation in the order it reaches them.
    #[cfg(any(test, debug_assertions))]
    pub(crate) const ALL: [Stage; 11] = [
        Stage::LockRowStored,
        Stage::LockBroadcast,
        Stage::LockProved,
        Stage::Reserved,
        Stage::BytesStored,
        Stage::DispatchClaimed,
        Stage::Dispatched,
        Stage::OutcomeKnown,
        Stage::Applied,
        Stage::PaymentRowStored,
        Stage::PaymentSent,
    ];

    /// The stages the engine itself takes an operation through, in order.
    #[cfg(test)]
    pub(crate) const OF_THE_ENGINE: [Stage; 6] = [
        Stage::Reserved,
        Stage::BytesStored,
        Stage::DispatchClaimed,
        Stage::Dispatched,
        Stage::OutcomeKnown,
        Stage::Applied,
    ];

    /// The name the environment variable selects the stage by.
    #[cfg(any(test, debug_assertions))]
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Stage::LockRowStored => "after_lock_row_stored",
            Stage::LockBroadcast => "after_lock_broadcast",
            Stage::LockProved => "after_lock_proof",
            Stage::Reserved => "after_reserve",
            Stage::BytesStored => "after_bytes_stored",
            Stage::DispatchClaimed => "after_dispatch_claimed",
            Stage::Dispatched => "after_dispatch",
            Stage::OutcomeKnown => "after_outcome_known",
            Stage::Applied => "after_applied",
            Stage::PaymentRowStored => "after_payment_row_stored",
            Stage::PaymentSent => "after_payment_sent",
        }
    }
}

/// The environment variable that names the stage to stop at.
#[cfg(any(test, debug_assertions))]
pub(crate) const CRASH_AT_VARIABLE: &str = "PLATFORM_WALLET_CRASH_AT";

/// What the line written before the abort starts with.
#[cfg(any(test, debug_assertions))]
pub(crate) const CRASH_LOG_PREFIX: &str = "PLATFORM_WALLET_CRASH_POINT";

/// Whether a build stops at `stage`: only one with the crash points
/// compiled in (`enabled`) whose variable names exactly that stage.
#[cfg(any(test, debug_assertions))]
pub(crate) fn stops_at(stage: Stage, requested: Option<&str>, enabled: bool) -> bool {
    enabled && requested == Some(stage.name())
}

/// Stop the process here when this build was asked to stop at `stage`.
#[cfg(debug_assertions)]
pub(crate) fn reached(stage: Stage) {
    use std::io::Write;
    use std::sync::OnceLock;

    static REQUESTED: OnceLock<Option<String>> = OnceLock::new();
    let requested = REQUESTED.get_or_init(|| {
        let requested = std::env::var(CRASH_AT_VARIABLE).ok();
        if let Some(name) = &requested {
            if !Stage::ALL.iter().any(|stage| stage.name() == name) {
                tracing::error!(
                    "{CRASH_LOG_PREFIX} unknown stage={name}; the process will not be stopped"
                );
            }
        }
        requested
    });
    if !stops_at(stage, requested.as_deref(), true) {
        return;
    }
    let line = format!("{CRASH_LOG_PREFIX} stage={} aborting", stage.name());
    tracing::error!("{line}");
    let mut stderr = std::io::stderr();
    let _ = writeln!(stderr, "{line}");
    let _ = stderr.flush();
    std::process::abort();
}

/// A build without debug assertions has no crash points.
#[cfg(not(debug_assertions))]
pub(crate) fn reached(_stage: Stage) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_stop_only_at_the_stage_the_variable_names() {
        for stage in Stage::ALL {
            for other in Stage::ALL {
                assert_eq!(
                    stops_at(stage, Some(other.name()), true),
                    stage == other,
                    "{stage:?} with the variable naming {other:?}"
                );
            }
            assert!(!stops_at(stage, None, true));
            assert!(!stops_at(stage, Some("after_everything"), true));
            assert!(!stops_at(stage, Some(""), true));
        }
    }

    #[test]
    fn should_never_stop_in_a_build_without_the_crash_points() {
        for stage in Stage::ALL {
            assert!(!stops_at(stage, Some(stage.name()), false));
        }
    }

    /// Run with `cargo test --release`: the variable names a stage, the
    /// stage is reached, and the process goes on.
    #[cfg(not(debug_assertions))]
    #[test]
    fn should_ignore_the_variable_without_debug_assertions() {
        // SAFETY: no other test of this binary reads or writes this
        // variable in a build without debug assertions.
        unsafe { std::env::set_var("PLATFORM_WALLET_CRASH_AT", "after_dispatch") };
        reached(Stage::Dispatched);
    }
}
