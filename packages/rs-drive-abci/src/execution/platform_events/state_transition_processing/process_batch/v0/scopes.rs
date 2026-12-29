use super::super::BatchRewinds;
use crate::error::{execution::ExecutionError, Error};
#[cfg(feature = "gate13-bench")]
use crate::gate13_bench::{self as bench, Span, Timer};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult as Outcome;
use dpp::identifier::Identifier;
use drive::drive::Drive;
use drive::grovedb::Transaction;

pub(super) struct Trial<'a> {
    pub tx: &'a Transaction<'a>,
    pub entry_depth: usize,
    pub drive: &'a Drive,
    pub proposer: bool,
    pub witness_budget_exceeded: bool,
    pub owner: Identifier,
    pub paid_limit: u16,
    pub rewinds: &'a mut BatchRewinds,
    pub inner: bool,
    pub clean: bool,
}

fn fatal() -> Error {
    Error::Execution(ExecutionError::CandidateStateUnrecoverable)
}

impl Trial<'_> {
    pub fn check(&self) -> Result<(), Error> {
        let poisoned = self.tx.is_poisoned();
        #[cfg(test)]
        let poisoned = poisoned || super::tests::REPORT_POISON.replace(false);
        if poisoned {
            return Err(fatal());
        }
        Ok(())
    }

    pub fn exit(self, outcome: Outcome) -> Result<Outcome, Error> {
        self.check()?;
        // Positional closes can consume a caller's scope or leave one open
        // without poisoning the transaction.
        if self.tx.undo_scope_depth() != self.entry_depth {
            return Err(fatal());
        }
        #[cfg(feature = "gate13-bench")]
        bench::counts(self.rewinds.paid, self.rewinds.local);
        Ok(outcome)
    }

    pub fn begin(&self) -> Result<(), Error> {
        #[cfg(feature = "gate13-bench")]
        if bench::bare() {
            return Ok(());
        }
        #[cfg(feature = "gate13-bench")]
        let _timer = Timer::start(Span::Scope);
        self.tx.begin_undo_scope().map_err(|_| fatal())
    }

    pub fn begin_writes(&mut self) -> Result<(), Error> {
        #[cfg(feature = "gate13-bench")]
        if bench::suppress_inner() {
            return Ok(());
        }
        if !self.inner {
            self.begin()?;
            self.inner = true;
        }
        Ok(())
    }

    pub fn finish(&self) -> Result<(), Error> {
        #[cfg(feature = "gate13-bench")]
        let _timer = Timer::start(Span::Scope);
        #[cfg(test)]
        {
            if super::tests::SKIP_FINISH.replace(false) {
                return Ok(());
            }
            if super::tests::EXTRA_FINISH.replace(false) {
                self.tx.finish_undo_scope().map_err(|_| fatal())?;
            }
        }
        self.tx.finish_undo_scope().map_err(|_| fatal())
    }

    pub fn rewind(&mut self) -> Result<(), Error> {
        #[cfg(feature = "gate13-bench")]
        let _timer = Timer::start(Span::Rewind(!self.inner));
        #[cfg(test)]
        {
            super::tests::REWINDS.set(super::tests::REWINDS.get() + 1);
            if self.inner && super::tests::FAIL_INNER_REWIND.replace(false) {
                // Consume both nested scopes on a proposer so the real rollback
                // fails instead of silently rewinding its outer scope.
                self.finish()?;
                if self.proposer {
                    self.finish()?;
                }
            }
        }
        #[cfg(feature = "gate13-bench")]
        let grove = Timer::start(Span::Grove);
        self.tx.rollback_undo_scope().map_err(|_| fatal())?;
        #[cfg(feature = "gate13-bench")]
        drop(grove);
        self.drive
            .cache
            .data_contracts
            .drop_block_modified_entries();
        self.check()?;
        if self.proposer {
            self.rewinds.local = self.rewinds.local.checked_add(1).ok_or_else(fatal)?;
            self.rewinds.owners.insert(self.owner);
        }
        self.inner = false;
        self.clean = true;
        #[cfg(feature = "gate13-bench")]
        {
            drop(_timer);
            bench::restored(self.drive, self.tx);
        }
        Ok(())
    }
}
