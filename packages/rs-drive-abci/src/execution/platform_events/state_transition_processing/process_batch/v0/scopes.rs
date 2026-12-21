use super::super::BatchRewinds;
use crate::error::{execution::ExecutionError, Error};
use dpp::identifier::Identifier;
use drive::drive::Drive;
use drive::grovedb::Transaction;

pub(super) struct Trial<'a> {
    pub tx: &'a Transaction<'a>,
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

    pub fn begin(&self) -> Result<(), Error> {
        self.tx.begin_undo_scope().map_err(|_| fatal())
    }

    pub fn begin_writes(&mut self) -> Result<(), Error> {
        if !self.inner {
            self.begin()?;
            self.inner = true;
        }
        Ok(())
    }

    pub fn finish(&self) -> Result<(), Error> {
        self.tx.finish_undo_scope().map_err(|_| fatal())
    }

    pub fn rewind(&mut self) -> Result<(), Error> {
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
        self.tx.rollback_undo_scope().map_err(|_| fatal())?;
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
        Ok(())
    }
}
