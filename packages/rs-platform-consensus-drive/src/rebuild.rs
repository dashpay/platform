use std::sync::{Arc, Mutex, PoisonError};

use platform_consensus::proto::abci::tx_record::TxAction;
use platform_consensus::proto::abci::{
    RequestExtendVote, RequestFinalizeBlock, RequestInitChain, RequestPrepareProposal,
    RequestProcessProposal, RequestVerifyVoteExtension, ResponseExtendVote, ResponseFinalizeBlock,
    ResponseInitChain, ResponsePrepareProposal, ResponseProcessProposal,
    ResponseVerifyVoteExtension, ValidatorSetUpdate,
};
use platform_consensus::proto::types::CoreChainLock;
use platform_consensus_node::{AppInfo, Application};

/// What came of building blocks from their transactions.
#[derive(Debug, Clone, Default)]
pub struct Rebuilds {
    /// How many blocks were built.
    pub blocks: u64,
    /// How many transactions were left out that did not belong to the block.
    pub left_out: u64,
    /// The heights at which something else came out than the block, and what.
    pub differ: Vec<(i64, String)>,
}

/// An application that builds every block from its transactions, as a validator completes an order,
/// before it runs the block. Both have to give the same.
pub struct Rebuilding {
    app: Box<dyn Application>,
    /// Whether an order gets transactions that nobody pays for besides those of the block.
    adds_junk: bool,
    app_version: u64,
    last: Vec<Vec<u8>>,
    rebuilds: Arc<Mutex<Rebuilds>>,
}

impl Rebuilding {
    /// Wraps an application. The second part tells what came of it.
    pub fn new(
        mut app: Box<dyn Application>,
        adds_junk: bool,
    ) -> Result<(Self, Arc<Mutex<Rebuilds>>), String> {
        let rebuilds = Arc::default();
        let this = Self {
            app_version: app.info()?.app_version,
            app,
            adds_junk,
            last: Vec::new(),
            rebuilds: Arc::clone(&rebuilds),
        };
        Ok((this, rebuilds))
    }

    /// The transactions of an order for a block: its own, and among them bytes that are no
    /// transaction, one of its own twice, and those of the block before.
    fn order(&self, transactions: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let mut order = transactions.to_vec();
        if self.adds_junk {
            order.extend(transactions.first().cloned());
            order.extend(self.last.iter().cloned());
            order.insert(order.len() / 2, b"no transaction".to_vec());
        }
        order
    }

    fn build(&mut self, block: &RequestProcessProposal) -> Result<ResponsePrepareProposal, String> {
        // Junk between the block's transactions must not change what they do. A witness belongs to
        // a transaction by its place, so blocks with witnesses get none.
        let has_witnesses = !block.witnesses.is_empty();
        let txs = match has_witnesses {
            true => block.txs.clone(),
            false => self.order(&block.txs),
        };
        let mut version = block.version;
        if let Some(version) = &mut version {
            version.app = self.app_version;
        }
        let request = RequestPrepareProposal {
            max_tx_bytes: i64::MAX,
            txs,
            local_last_commit: block.proposed_last_commit.clone(),
            misbehavior: block.misbehavior.clone(),
            height: block.height,
            time: block.time,
            next_validators_hash: block.next_validators_hash.clone(),
            // The application must not take its own answer for that to the block.
            round: block.round + 1,
            core_chain_locked_height: block.core_chain_locked_height,
            proposer_pro_tx_hash: block.proposer_pro_tx_hash.clone(),
            proposed_app_version: block.proposed_app_version,
            version,
            quorum_hash: block.quorum_hash.clone(),
            witnesses: block.witnesses.clone(),
            max_witness_bytes: i64::MAX,
        };
        self.app
            .complete_order(request, block.core_chain_lock_update.clone())
    }
}

/// The first thing in which a built block is not the one that was decided, or nothing.
fn difference(
    built: &ResponsePrepareProposal,
    block: &RequestProcessProposal,
    answer: &ResponseProcessProposal,
) -> Option<String> {
    let is_kept = |action: i32| {
        [TxAction::Unmodified, TxAction::Added]
            .iter()
            .any(|kept| *kept as i32 == action)
    };
    let kept: Vec<_> = built
        .tx_records
        .iter()
        .filter(|record| is_kept(record.action))
        .map(|record| &record.tx)
        .collect();
    if !kept.iter().copied().eq(&block.txs) {
        let (ours, theirs) = (kept.len(), block.txs.len());
        return Some(format!("{ours} transactions are kept, and it has {theirs}"));
    }
    let result = |result: &platform_consensus::proto::abci::ExecTxResult| {
        (result.code, result.data.clone(), result.gas_used)
    };
    let results = |list: &[_]| list.iter().map(result).collect::<Vec<_>>();
    let checks = [
        (built.app_hash == answer.app_hash, "the root"),
        (
            results(&built.tx_results) == results(&answer.tx_results),
            "a result",
        ),
        (
            built.consensus_param_updates == answer.consensus_param_updates,
            "the parameters",
        ),
        (
            built.validator_set_update == answer.validator_set_update,
            "the validators",
        ),
        (
            Some(built.app_version) == block.version.map(|version| version.app),
            "the version",
        ),
        (
            built.core_chain_lock_update == block.core_chain_lock_update,
            "the chain lock",
        ),
    ];
    let wrong = checks.iter().find(|(is_same, _)| !is_same);
    wrong.map(|(_, what)| format!("{what} differs"))
}

impl Application for Rebuilding {
    fn info(&mut self) -> Result<AppInfo, String> {
        self.app.info()
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        self.app.init_chain(request)
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        self.app.prepare_proposal(request)
    }

    fn complete_order(
        &mut self,
        request: RequestPrepareProposal,
        core_chain_lock: Option<CoreChainLock>,
    ) -> Result<ResponsePrepareProposal, String> {
        self.app.complete_order(request, core_chain_lock)
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        let built = self.build(&request);
        let answer = self.app.process_proposal(request.clone())?;
        let differs = match &built {
            Ok(built) => difference(built, &request, &answer),
            Err(error) => Some(format!("it cannot be built: {error}")),
        };
        let mut rebuilds = self.rebuilds.lock().unwrap_or_else(PoisonError::into_inner);
        rebuilds.blocks += 1;
        if let Ok(built) = &built {
            let extra = built.tx_records.len().saturating_sub(request.txs.len());
            rebuilds.left_out += extra as u64;
        }
        rebuilds
            .differ
            .extend(differs.map(|what| (request.height, what)));
        drop(rebuilds);
        self.app_version = request.version.map_or(0, |version| version.app);
        self.last = request.txs;
        Ok(answer)
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        self.app.extend_vote(request)
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        self.app.verify_vote_extension(request)
    }

    fn validators(&mut self) -> Result<Option<ValidatorSetUpdate>, String> {
        self.app.validators()
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        self.app.finalize_block(request)
    }
}

#[cfg(test)]
mod tests {
    use platform_consensus::proto::abci::{response_process_proposal::ProposalStatus, TxRecord};

    use super::*;

    /// Keeps the transactions that start with `good`. Its root is that of `odd` when it builds.
    struct Simple {
        odd: u8,
    }

    impl Application for Simple {
        fn info(&mut self) -> Result<AppInfo, String> {
            Ok(AppInfo::default())
        }

        fn init_chain(&mut self, _: RequestInitChain) -> Result<ResponseInitChain, String> {
            Err("not here".to_string())
        }

        fn prepare_proposal(
            &mut self,
            _: RequestPrepareProposal,
        ) -> Result<ResponsePrepareProposal, String> {
            Err("not here".to_string())
        }

        fn complete_order(
            &mut self,
            request: RequestPrepareProposal,
            _: Option<CoreChainLock>,
        ) -> Result<ResponsePrepareProposal, String> {
            if self.odd == 9 {
                return Err("it failed".to_string());
            }
            let record = |tx: Vec<u8>| TxRecord {
                action: match tx.starts_with(b"good") {
                    true => TxAction::Unmodified.into(),
                    false => TxAction::Removed.into(),
                },
                tx,
                ..Default::default()
            };
            Ok(ResponsePrepareProposal {
                tx_records: request.txs.into_iter().map(record).collect(),
                app_hash: vec![self.odd; 32],
                ..Default::default()
            })
        }

        fn process_proposal(
            &mut self,
            _: RequestProcessProposal,
        ) -> Result<ResponseProcessProposal, String> {
            Ok(ResponseProcessProposal {
                status: ProposalStatus::Accept.into(),
                app_hash: vec![0; 32],
                ..Default::default()
            })
        }

        fn extend_vote(&mut self, _: RequestExtendVote) -> Result<ResponseExtendVote, String> {
            Err("not here".to_string())
        }

        fn verify_vote_extension(
            &mut self,
            _: RequestVerifyVoteExtension,
        ) -> Result<ResponseVerifyVoteExtension, String> {
            Err("not here".to_string())
        }

        fn finalize_block(
            &mut self,
            _: RequestFinalizeBlock,
        ) -> Result<ResponseFinalizeBlock, String> {
            Err("not here".to_string())
        }
    }

    fn rebuild(odd: u8, adds_junk: bool, transactions: &[&[u8]]) -> Rebuilds {
        let (mut app, rebuilds) = Rebuilding::new(Box::new(Simple { odd }), adds_junk).unwrap();
        let request = RequestProcessProposal {
            height: 5,
            txs: transactions.iter().map(|tx| tx.to_vec()).collect(),
            version: Some(Default::default()),
            ..Default::default()
        };
        app.process_proposal(request).unwrap();
        let rebuilds = rebuilds.lock().unwrap().clone();
        rebuilds
    }

    #[test]
    fn should_find_a_block_that_does_not_come_out_of_its_transactions() {
        assert!(rebuild(0, false, &[b"good 1", b"good 2"]).differ.is_empty());
        let cases: [(u8, &[u8], &str); 3] = [
            (1, b"good 1", "the root differs"),
            (0, b"bad", "0 transactions are kept, and it has 1"),
            (9, b"good 1", "it cannot be built: it failed"),
        ];
        for (odd, transaction, what) in cases {
            let differ = rebuild(odd, false, &[transaction]).differ;
            assert_eq!(differ, [(5, what.to_string())]);
        }
    }

    #[test]
    fn should_put_transactions_into_an_order_that_nobody_pays_for() {
        // `Simple` keeps the copy of a good transaction, which Drive does not.
        let rebuilds = rebuild(0, true, &[b"good 1"]);
        assert_eq!(rebuilds.left_out, 2);
        assert_eq!(rebuilds.differ.len(), 1);
    }
}
