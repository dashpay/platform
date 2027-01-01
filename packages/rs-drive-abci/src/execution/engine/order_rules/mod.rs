mod bill;
mod content;
mod run_cost;
mod slow_runs;
mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore::ChainLock;
use dpp::fee::Credits;
use dpp::prelude::TimestampMillis;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;
use dpp::version::{OrderCosts, PlatformVersion, ProtocolVersion};
use drive::grovedb::TransactionArg;
use std::sync::atomic::Ordering;

pub use bill::Bill;
pub(crate) use bill::{price_of_shares, BatchCharges, Bills, Charge};
pub(crate) use run_cost::{Entry, ReadCost, RunRoom};
pub(crate) use slow_runs::SlowRuns;
pub(crate) use v0::static_cost;

/// The order of a block that nobody ran yet.
#[derive(Debug, Clone, Copy)]
pub struct BlockOrder<'a> {
    /// The protocol version that is settled for the block.
    pub protocol_version: ProtocolVersion,
    /// The height of Dash Core that the order before this one named.
    pub core_height: u32,
    /// The transactions.
    pub transactions: &'a [Vec<u8>],
    /// Their witnesses, or nothing when none has any.
    pub witnesses: &'a [Vec<u8>],
}

/// An order whose block has run.
#[derive(Debug, Clone, Copy)]
pub struct RanOrder<'a> {
    /// The order.
    pub order: BlockOrder<'a>,
    /// The height of the block.
    pub height: u64,
    /// The code of each one's result, by their places, or nothing for what the block lacks.
    pub results: &'a [Option<u32>],
}

/// What a proposer makes a new order of.
#[derive(Debug, Clone, Copy)]
pub struct OrderDraft<'a> {
    /// The protocol version that is settled for the block.
    pub protocol_version: ProtocolVersion,
    /// The height of the block.
    pub height: u64,
    /// The time of the new order, at which its block runs.
    pub time_ms: TimestampMillis,
    /// The height of Dash Core that the order before this one named.
    pub core_height: u32,
    /// The transactions that wait.
    pub waiting: &'a [WaitingTransaction<'a>],
    /// What the proposer knows of the orders before its own.
    pub earlier: EarlierOrders<'a>,
}

/// A transaction that waits for its order.
#[derive(Debug, Clone, Copy)]
pub struct WaitingTransaction<'a> {
    /// The transaction.
    pub transaction: &'a [u8],
    /// Its witness, or nothing.
    pub witness: &'a [u8],
    /// Whether it may have the place that each order keeps for one that nobody might pay for, as far
    /// as `check_tx` found. Of these the first ones have waited longest.
    pub may_have_place: bool,
    /// Whether it takes nearly all the time that an order may, or more, as far as `check_tx` found. Of
    /// these too the first ones have waited longest.
    pub is_long: bool,
}

/// The room in a new order.
pub trait OrderSpace {
    /// Takes the room for one of the transactions that wait, if there is enough.
    fn take(&mut self, index: usize) -> bool;

    /// How many transactions there is still room for.
    fn count_left(&self) -> usize;

    /// Whether to look at no more transactions.
    fn is_over(&self) -> bool;

    /// Whether a quarter of the time to look at them is over.
    fn is_quarter_over(&self) -> bool;

    /// Whether most of the time to look at them is over.
    fn is_late(&self) -> bool;
}

/// What a proposer knows of the orders before its own.
#[derive(Debug, Clone, Copy, Default)]
pub struct EarlierOrders<'a> {
    /// The transactions that are ordered and may not have run yet.
    pub open: &'a [&'a [u8]],
    /// Those that the last blocks left out, although they had room for them. Nobody paid.
    pub left_out: &'a [Vec<u8>],
}

/// Whether somebody pays for a transaction when a block runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// Somebody does.
    Funded,
    /// Somebody does, and it takes nearly all the time that an order may, or more. Few orders have
    /// room for one.
    Long,
    /// Nobody might: whoever is to pay has little more than the fee, or a sponsor pays as long as
    /// nothing goes wrong, and its signer could not pay for a refusal. Such transactions make way for
    /// all others.
    Doubtful,
    /// Nobody might pay for one that takes nearly all the time that an order may, or more. It would
    /// never be ordered. Names who has too little, unless what is paid in with it is.
    Refused(Option<Shortage>),
}

/// How much somebody lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortage {
    /// Who has too little.
    pub payer: [u8; 32],
    /// What that one has.
    pub balance: Credits,
    /// What it needs.
    pub needs: Credits,
}

/// Who stands behind a transaction that nobody might pay for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Party {
    /// Who is to pay: a sponsor, or else its signer.
    pub payer: Option<[u8; 32]>,
    /// Who signed it, if one identity did.
    pub signer: Option<[u8; 32]>,
    /// Whether it may have the place that each order keeps for one of these.
    pub may_have_place: bool,
}

/// What becomes of a transaction that waits when a new order is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderChoice {
    /// It goes into the order.
    Taken,
    /// It could not run after those before it, or nobody might pay for it.
    Refused,
    /// There was no room for it, or no time to look at it.
    Later,
}

/// What goes into a new order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OrderPick {
    /// What becomes of each of the transactions that wait.
    pub choices: Vec<OrderChoice>,
    /// The newest chain lock of Dash Core, if it is newer than the last one.
    pub chain_lock: Option<ChainLock>,
}

/// Whether orders have room for a transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Length {
    /// Each has room for one or more.
    Usual,
    /// It takes nearly all the time that an order may, or more. Few have room for one.
    Long {
        /// What it may cost, in microseconds.
        cost_us: u64,
        /// The most that one of the usual kind may cost.
        usual_us: u64,
        /// Whether it creates so much that expires that it has fewer turns than others.
        has_many_trees: bool,
    },
    /// None has, as all others would have to wait for it.
    TooLong {
        /// What it may cost, or more, in microseconds.
        cost_us: u64,
        /// The most that one may cost.
        longest_us: u64,
    },
    /// None has, as its documents would expire faster than blocks can delete them.
    TooMuchWeight {
        /// What those of its documents weigh together that expire.
        weight: u64,
        /// The most that they may, unless it is only one.
        most: u64,
    },
    /// None has, as it creates more that expires than blocks can remove.
    TooManyTrees {
        /// How many trees it may create that expire.
        trees: u64,
        /// The most that one may create.
        most: u64,
    },
}

impl<C> Platform<C> {
    /// What the contracts add to what a transition states to cost. It is what makes a block leave
    /// transitions out.
    ///
    /// # Arguments
    ///
    /// * `state_transition`: The transition.
    /// * `most`: How much of it matters. When there is more, the answer may be too small.
    /// * `costs`: What the parts cost.
    pub(crate) fn read_cost(
        &self,
        state_transition: &StateTransition,
        most: u64,
        transaction: TransactionArg,
        costs: &OrderCosts,
        platform_version: &PlatformVersion,
    ) -> Result<ReadCost, Error> {
        match platform_version.drive_abci.methods.engine.order_rules {
            Some(0) => {
                self.read_cost_v0(state_transition, most, transaction, costs, platform_version)
            }
            version => Err(unknown_version("read_cost", version)),
        }
    }
}

impl<C: CoreRPCLike> Platform<C> {
    /// Whether to vote for an order. It is judged by its bytes and by Dash Core alone, and never by
    /// the state, on which two validators could differ: whatever nobody can pay for is left out when
    /// the block runs.
    ///
    /// Without a chain lock that Dash Core takes, nobody could ever complete the block.
    ///
    /// # Arguments
    ///
    /// * `core_rpc`: A connection to Dash Core.
    /// * `order`: The order.
    /// * `chain_lock`: The chain lock in it.
    pub fn check_order(
        &self,
        core_rpc: &C,
        order: BlockOrder<'_>,
        chain_lock: Option<&ChainLock>,
    ) -> Result<bool, Error> {
        let platform_version = PlatformVersion::get(order.protocol_version)?;
        match platform_version.drive_abci.methods.engine.order_rules {
            Some(0) => self.check_order_v0(core_rpc, order, chain_lock, platform_version),
            version => Err(unknown_version("check_order", version)),
        }
    }

    /// Picks from the transactions that wait those of a new order.
    ///
    /// # Arguments
    ///
    /// * `core_rpc`: A connection to Dash Core.
    /// * `draft`: What waits, and what comes before.
    /// * `space`: The room in the order.
    pub fn pick_for_order(
        &self,
        core_rpc: &C,
        draft: OrderDraft<'_>,
        space: &mut dyn OrderSpace,
    ) -> Result<OrderPick, Error> {
        let platform_version = PlatformVersion::get(draft.protocol_version)?;
        match platform_version.drive_abci.methods.engine.order_rules {
            Some(0) => self.pick_for_order_v0(core_rpc, draft, space, platform_version),
            version => Err(unknown_version("pick_for_order", version)),
        }
    }

    /// Whether somebody pays for a transaction that is valid now. Keeps what it can cost for whoever
    /// orders it later. Before blocks are ordered ahead, nobody has to know.
    ///
    /// # Arguments
    ///
    /// * `transaction`: The transaction, without its witness.
    /// * `bill`: What it can cost, or nothing when that was not worked out again.
    /// * `height`: The last block when that was worked out. The bill of a transaction may be gone
    ///   since a later one, which can have run it, and is not kept then.
    pub fn standing(
        &self,
        transaction: &[u8],
        bill: Option<Bill>,
        height: u64,
        platform_version: &PlatformVersion,
    ) -> Result<Standing, Error> {
        let version = platform_version.drive_abci.methods.engine.order_rules;
        if version.is_none() {
            return Ok(Standing::Funded);
        }
        let hash = hash_single(transaction);
        let bill = match bill {
            Some(bill) => self.bills.insert(hash, bill, || {
                self.committed_block_height_guard.load(Ordering::Relaxed) == height
            }),
            None => self.bills.get(&hash),
        };
        match (version, bill) {
            (Some(0), Some(bill)) => self.standing_v0(&bill, platform_version),
            (Some(0), None) => Ok(Standing::Doubtful),
            (version, _) => Err(unknown_version("standing", version)),
        }
    }

    /// Which transactions of an order, by their places, its block had no room for. What else a block
    /// lacks was left out as nobody paid for it.
    ///
    /// # Arguments
    ///
    /// * `ran`: The order, and what its block has of it.
    pub fn crowded_out(&self, ran: RanOrder<'_>) -> Result<Vec<usize>, Error> {
        let platform_version = PlatformVersion::get(ran.order.protocol_version)?;
        match platform_version.drive_abci.methods.engine.order_rules {
            Some(0) => self.crowded_out_v0(&ran, platform_version),
            version => Err(unknown_version("crowded_out", version)),
        }
    }

    /// Whether orders have room for a transition. Before blocks are ordered ahead, that does not
    /// matter.
    ///
    /// # Arguments
    ///
    /// * `raw`: The transition, with its witness if it has one.
    pub(crate) fn length(
        &self,
        raw: &RawStateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<Length, Error> {
        match platform_version.drive_abci.methods.engine.order_rules {
            None => Ok(Length::Usual),
            Some(0) => self.length_v0(raw, platform_version),
            version => Err(unknown_version("length", version)),
        }
    }

    /// Who stands behind a transaction that `check_tx` found valid, and that nobody might pay for.
    ///
    /// # Arguments
    ///
    /// * `transaction`: The transaction.
    /// * `witness`: Its witness, or nothing.
    pub fn party(&self, transaction: &[u8], witness: &[u8]) -> Result<Party, Error> {
        let state = self.state.load();
        let platform_version = state.current_platform_version()?;
        match platform_version.drive_abci.methods.engine.order_rules {
            None => Ok(Party::default()),
            Some(0) => self.party_v0(transaction, witness, platform_version),
            version => Err(unknown_version("party", version)),
        }
    }
}

fn unknown_version(method: &str, version: Option<u16>) -> Error {
    let method = method.to_string();
    Error::Execution(match version {
        None => ExecutionError::VersionNotActive {
            method,
            known_versions: vec![0],
        },
        Some(received) => ExecutionError::UnknownVersionMismatch {
            method,
            known_versions: vec![0],
            received,
        },
    })
}

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) use super::run_cost::{load_of, usual_limit, RunCost};
    pub(crate) use super::v0::KEPT_SHARE;
    use super::*;
    use crate::abci::check_tx;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use dpp::block::block_info::BlockInfo;
    use dpp::state_transition::split_form::{DecodedStateTransition, RawStateTransition};
    use tenderdash_abci::proto::abci::{RequestCheckTx, ResponseCheckTx};

    /// An order of any size.
    struct Endless;

    impl OrderSpace for Endless {
        fn take(&mut self, _: usize) -> bool {
            true
        }

        fn count_left(&self) -> usize {
            usize::MAX
        }

        fn is_over(&self) -> bool {
            false
        }

        fn is_quarter_over(&self) -> bool {
            false
        }

        fn is_late(&self) -> bool {
            false
        }
    }

    /// Room for so many transactions, when it is late or not.
    pub(crate) struct Few {
        pub(crate) count: usize,
        pub(crate) is_late: bool,
    }

    impl OrderSpace for Few {
        fn take(&mut self, _: usize) -> bool {
            let has_room = self.count > 0;
            self.count -= usize::from(has_room);
            has_room
        }

        fn count_left(&self) -> usize {
            self.count
        }

        fn is_over(&self) -> bool {
            self.count == 0
        }

        fn is_quarter_over(&self) -> bool {
            self.is_late
        }

        fn is_late(&self) -> bool {
            self.is_late
        }
    }

    /// The height of an order after these. Those that are open wait for the block before it.
    fn next_height<C>(platform: &Platform<C>, earlier: EarlierOrders<'_>) -> u64 {
        let last = platform.state.load().last_committed_block_height();
        last + 1 + u64::from(!earlier.open.is_empty())
    }

    /// Which of these go into an order with so much room. This checks none of them.
    pub(crate) fn choose<C: CoreRPCLike>(
        platform: &Platform<C>,
        room: Few,
        waiting: &[&[u8]],
        earlier: EarlierOrders<'_>,
    ) -> Vec<usize> {
        choose_for(
            platform,
            next_height(platform, earlier),
            room,
            waiting,
            earlier,
        )
    }

    /// The same for an order of this height.
    pub(crate) fn choose_for<C: CoreRPCLike>(
        platform: &Platform<C>,
        height: u64,
        room: Few,
        waiting: &[&[u8]],
        earlier: EarlierOrders<'_>,
    ) -> Vec<usize> {
        let waiting: Vec<_> = waiting.iter().map(|one| (*one, false)).collect();
        choose_from(platform, height, room, &waiting, earlier)
    }

    /// The same where some may have the place for one that nobody might pay for.
    pub(crate) fn choose_from<C: CoreRPCLike>(
        platform: &Platform<C>,
        height: u64,
        room: Few,
        waiting: &[(&[u8], bool)],
        earlier: EarlierOrders<'_>,
    ) -> Vec<usize> {
        let choices = choices_from(platform, height, room, waiting, earlier).into_iter();
        let taken = choices.enumerate();
        let taken = taken.filter(|(_, choice)| *choice == OrderChoice::Taken);
        taken.map(|(index, _)| index).collect()
    }

    /// What becomes of each of these.
    pub(crate) fn choices_from<C: CoreRPCLike>(
        platform: &Platform<C>,
        height: u64,
        mut room: Few,
        waiting: &[(&[u8], bool)],
        earlier: EarlierOrders<'_>,
    ) -> Vec<OrderChoice> {
        let ordering = PlatformVersion::latest().consensus.ordering;
        let costs = ordering.unwrap().costs;
        let waiting = waiting
            .iter()
            .map(|(transaction, may_have_place)| WaitingTransaction {
                transaction,
                witness: &[],
                may_have_place: *may_have_place,
                is_long: run_cost(platform, transaction).is_long(&costs),
            });
        let draft = OrderDraft {
            protocol_version: PlatformVersion::latest().protocol_version,
            height,
            time_ms: 0,
            core_height: 1,
            waiting: &waiting.collect::<Vec<_>>(),
            earlier,
        };
        let picked = platform.pick_for_order(&platform.core_rpc, draft, &mut room);
        picked.unwrap().choices
    }

    /// Which one of these goes into an order that has room for one.
    pub(crate) fn first_of<C: CoreRPCLike>(
        platform: &Platform<C>,
        waiting: &[&[u8]],
        open: &[&[u8]],
        left_out: &[Vec<u8>],
    ) -> usize {
        let room = Few {
            count: 1,
            is_late: false,
        };
        choose(platform, room, waiting, EarlierOrders { open, left_out })[0]
    }

    /// Asks the handler of `check_tx` as the engine does. Gives the code and the priority.
    pub(crate) fn check<C: CoreRPCLike>(
        platform: &Platform<C>,
        transaction: &[u8],
        is_again: bool,
    ) -> (u32, i64) {
        let response = respond(platform, transaction, is_again);
        (response.code, response.priority)
    }

    /// The error that `check_tx` gives, with all that it says.
    pub(crate) fn refusal<C: CoreRPCLike>(
        platform: &Platform<C>,
        transaction: &[u8],
    ) -> (u32, String) {
        let response = respond(platform, transaction, false);
        (response.code, response.info)
    }

    fn respond<C: CoreRPCLike>(
        platform: &Platform<C>,
        transaction: &[u8],
        is_again: bool,
    ) -> ResponseCheckTx {
        let request = RequestCheckTx {
            tx: transaction.to_vec(),
            r#type: is_again.into(),
            witness: Vec::new(),
        };
        check_tx(platform, &platform.core_rpc, request).unwrap()
    }

    /// What a transaction costs by the estimate of `check_tx`.
    pub(crate) fn estimate<C: CoreRPCLike>(platform: &Platform<C>, transaction: &[u8]) -> Credits {
        respond(platform, transaction, false).gas_wanted as Credits
    }

    /// The state transition in the bytes of a transaction that needs no witness.
    pub(crate) fn decoded(transaction: &[u8]) -> StateTransition {
        let raw = RawStateTransition {
            transaction: transaction.to_vec(),
            witness: None,
        };
        match raw.decode(None, PlatformVersion::latest()).unwrap() {
            DecodedStateTransition::Legacy(transition) => transition,
            DecodedStateTransition::Split(_) => panic!("it needs a witness"),
        }
    }

    /// What a transaction costs the run of an order.
    pub(crate) fn run_cost<C: CoreRPCLike>(platform: &Platform<C>, transaction: &[u8]) -> RunCost {
        let (transition, size) = (decoded(transaction), transaction.len());
        let cost = platform.run_cost_v0(&transition, size, PlatformVersion::latest());
        cost.unwrap()
    }

    /// The most that an order may cost.
    pub(crate) fn cost_limit() -> u64 {
        let ordering = PlatformVersion::latest().consensus.ordering;
        ordering.unwrap().costs.limit.into()
    }

    /// What a check that ends now keeps and finds.
    pub(crate) fn standing_of<C: CoreRPCLike>(
        platform: &Platform<C>,
        transaction: &[u8],
        bill: Option<Bill>,
    ) -> Standing {
        let height = platform
            .committed_block_height_guard
            .load(Ordering::Relaxed);
        let standing = platform.standing(transaction, bill, height, PlatformVersion::latest());
        standing.unwrap()
    }

    /// Whether somebody pays for a valid transaction.
    pub(crate) fn standing<C: CoreRPCLike>(platform: &Platform<C>, transaction: &[u8]) -> Standing {
        check(platform, transaction, false);
        standing_of(platform, transaction, None)
    }

    /// The most that a valid transaction can cost the first who has to pay for it.
    pub(crate) fn cost<C: CoreRPCLike>(platform: &Platform<C>, transaction: &[u8]) -> Credits {
        assert_eq!(check(platform, transaction, false).0, 0);
        let bill = platform.bills.get(&hash_single(transaction)).unwrap();
        bill.owed[0].needs
    }

    /// What `check_tx` asks for of it.
    pub(crate) fn asked<C: CoreRPCLike>(platform: &Platform<C>, transaction: &[u8]) -> Credits {
        assert_eq!(check(platform, transaction, false).0, 0);
        let bill = platform.bills.get(&hash_single(transaction)).unwrap();
        bill.owed[0].asked
    }

    /// What `check_tx` asks for, and what it takes to pay for sure, of each who may have to pay for a
    /// valid transaction: the signer, a budgeted key of it, and its sponsors.
    pub(crate) fn owed<C: CoreRPCLike>(
        platform: &Platform<C>,
        transaction: &[u8],
    ) -> Vec<(Credits, Credits)> {
        assert_eq!(check(platform, transaction, false).0, 0);
        let bill = platform.bills.get(&hash_single(transaction)).unwrap();
        bill.owed.iter().map(|one| (one.asked, one.needs)).collect()
    }

    /// Checks transactions. Those that are not valid count as such that somebody pays for: this is
    /// for tests that look at something else.
    fn learn<'a, C: CoreRPCLike>(
        platform: &Platform<C>,
        transactions: impl IntoIterator<Item = &'a Vec<u8>>,
    ) {
        for transaction in transactions {
            if check(platform, transaction, false).0 != 0 {
                let bill = Some(Bill::default());
                assert_eq!(standing_of(platform, transaction, bill), Standing::Funded);
            }
        }
    }

    /// What goes into an order of the latest version that comes after one with this height of Dash
    /// Core.
    pub(crate) fn pick<C: CoreRPCLike>(
        platform: &Platform<C>,
        core_height: u32,
        offered: &[Vec<u8>],
        earlier: EarlierOrders<'_>,
    ) -> OrderPick {
        pick_at(platform, 0, core_height, offered, earlier)
    }

    /// The same for an order of this time.
    pub(crate) fn pick_at<C: CoreRPCLike>(
        platform: &Platform<C>,
        time_ms: TimestampMillis,
        core_height: u32,
        offered: &[Vec<u8>],
        earlier: EarlierOrders<'_>,
    ) -> OrderPick {
        let waiting = offered.iter().map(|transaction| WaitingTransaction {
            transaction,
            witness: &[],
            may_have_place: false,
            is_long: false,
        });
        let draft = OrderDraft {
            protocol_version: PlatformVersion::latest().protocol_version,
            height: next_height(platform, earlier),
            time_ms,
            core_height,
            waiting: &waiting.collect::<Vec<_>>(),
            earlier,
        };
        let pick = platform.pick_for_order(&platform.core_rpc, draft, &mut Endless);
        pick.unwrap()
    }

    /// Orders transitions that all pass `check_tx`, and runs the order at this time. Gives how many
    /// it takes, and how many of these nobody pays for.
    pub(crate) fn order_and_run<C: CoreRPCLike>(
        platform: &Platform<C>,
        offered: &[Vec<u8>],
        time_ms: TimestampMillis,
    ) -> (usize, usize) {
        for one in offered {
            assert_eq!(check(platform, one, false).0, 0, "all pass");
        }
        run_checked(platform, offered, time_ms)
    }

    /// Orders what `check_tx` let pass before and runs the order, as [`order_and_run`] does.
    pub(crate) fn run_checked<C: CoreRPCLike>(
        platform: &Platform<C>,
        offered: &[Vec<u8>],
        time_ms: TimestampMillis,
    ) -> (usize, usize) {
        let pick = pick_at(platform, time_ms, 1, offered, EarlierOrders::default());
        let taken = offered.iter().zip(&pick.choices);
        let taken = taken.filter(|(_, choice)| **choice == OrderChoice::Taken);
        let taken: Vec<_> = taken.map(|(one, _)| one.clone()).collect();
        let transaction = platform.drive.grove.start_transaction();
        let state = platform.state.load();
        let block = BlockInfo {
            time_ms,
            ..*state.last_block_info()
        };
        let ran = platform
            .process_raw_state_transitions(
                &taken,
                &state,
                &block,
                &transaction,
                PlatformVersion::latest(),
                true,
                None,
            )
            .unwrap();
        let is_paid = |one: &&StateTransitionExecutionResult| {
            matches!(
                one,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
                    | StateTransitionExecutionResult::PaidConsensusError { .. }
            )
        };
        let paid = ran.execution_results().iter().filter(is_paid).count();
        (taken.len(), taken.len() - paid)
    }

    /// Which transactions go into such an order.
    pub(crate) fn picks<C: CoreRPCLike>(
        platform: &Platform<C>,
        offered: &[Vec<u8>],
        open: &[Vec<u8>],
        left_out: &[Vec<u8>],
    ) -> Vec<bool> {
        learn(platform, offered.iter().chain(open).chain(left_out));
        let open: Vec<_> = open.iter().map(Vec::as_slice).collect();
        let earlier = EarlierOrders {
            open: &open,
            left_out,
        };
        let picked = pick(platform, 1, offered, earlier);
        let choices = picked.choices.into_iter();
        choices.map(|one| one == OrderChoice::Taken).collect()
    }
}
