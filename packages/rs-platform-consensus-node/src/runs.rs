//! The thread that runs blocks which were ordered ahead. The state machine asks for one run at a
//! time and never waits for it.

use std::io;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use platform_consensus::machine::{Input, Output, Run, RunResult, Task};
use tracing::{error, warn};

use crate::deaths::Deaths;
use crate::inbox::Inbox;
use crate::runner::{Control, Runner};

/// How long to wait before something runs again that could not be run.
const RETRY: Duration = Duration::from_millis(500);
/// How long a run may stay in one transaction. Nothing can end it from outside but the end of the
/// process, and the next start takes that for a death.
const STUCK: Duration = Duration::from_secs(60);
/// How often to look whether a run is stuck, or called off while it waits.
const LOOK: Duration = Duration::from_millis(20);

/// How long the end of the node waits for the end of a run.
const LAST_WAIT: Duration = Duration::from_secs(1);

/// The stack of the thread, as large as that of the one that calls the application otherwise.
const STACK_SIZE: usize = 8 << 20;

struct Order {
    run: Run,
    control: Control,
}

/// The way to the thread.
pub(crate) struct Runs {
    orders: Option<Sender<Order>>,
    current: Option<Order>,
    thread: Option<JoinHandle<()>>,
    deaths: Arc<Mutex<Option<Deaths>>>,
}

impl Clone for Order {
    fn clone(&self) -> Self {
        Self {
            run: self.run.clone(),
            control: self.control.clone(),
        }
    }
}

impl Runs {
    /// Starts the thread. It ends when this is gone.
    pub(crate) fn start(runner: Runner, inbox: Arc<Inbox>, deaths: Deaths) -> io::Result<Self> {
        let (orders, asked) = channel();
        let (watched, watch) = channel();
        let deaths = Arc::new(Mutex::new(Some(deaths)));
        let noted = deaths.clone();
        let thread = thread::Builder::new()
            .name("runs".to_string())
            .stack_size(STACK_SIZE)
            .spawn(move || run_all(&asked, &watched, &runner, &inbox, &noted))?;
        thread::Builder::new()
            .name("watchdog".to_string())
            .spawn(move || watch_runs(&watch))?;
        Ok(Self {
            orders: Some(orders),
            current: None,
            thread: Some(thread),
            deaths,
        })
    }

    /// Follows what the state machine wants.
    pub(crate) fn follow(&mut self, output: &Output) {
        match output {
            Output::Run(run) => self.begin(run.clone(), Control::default()),
            Output::StopRun => self.stop(),
            Output::HurryRun { number, within } => {
                let Some(current) = self.current.clone() else {
                    return;
                };
                if current.run.number != *number {
                    return;
                }
                let spent = i64::try_from(current.control.elapsed().as_nanos());
                match spent.unwrap_or(i64::MAX) <= *within {
                    true => current.control.finish_at(*within),
                    // The others have to run the same transactions in the same time, so a run that
                    // took longer already starts over with fewer.
                    false => {
                        let control = Control::default();
                        control.finish_at(*within);
                        self.begin(current.run, control);
                    }
                }
            }
            _ => {}
        }
    }

    fn stop(&mut self) {
        if let Some(current) = self.current.take() {
            current.control.stop();
        }
    }

    fn begin(&mut self, run: Run, control: Control) {
        self.stop();
        let order = Order { run, control };
        self.current = Some(order.clone());
        // Without its thread this node runs nothing, and votes nil.
        let is_sent = self.orders.as_ref().map(|orders| orders.send(order));
        if !matches!(is_sent, Some(Ok(()))) {
            error!("nothing runs blocks any more");
        }
    }
}

impl Drop for Runs {
    fn drop(&mut self) {
        self.stop();
        self.orders = None;
        // A panic in a transaction stops the program in good order as well. That is a death, and the
        // note stays. A run that waits for Dash Core may not end at all.
        let start = Instant::now();
        let thread = self.thread.take();
        while thread.as_ref().is_some_and(|thread| !thread.is_finished())
            && start.elapsed() < LAST_WAIT
        {
            thread::sleep(Duration::from_millis(5));
        }
        let ended = thread.filter(JoinHandle::is_finished).map(JoinHandle::join);
        let has_panicked = matches!(ended, Some(Err(_)));
        // Otherwise somebody stops the node, and no block is at fault for that. Nothing is noted from
        // here on.
        let deaths = lock(&self.deaths).take();
        if let Some(mut deaths) = deaths.filter(|_| !has_panicked) {
            deaths.end();
        }
    }
}

fn lock(deaths: &Mutex<Option<Deaths>>) -> MutexGuard<'_, Option<Deaths>> {
    deaths.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waits, unless the run is called off meanwhile.
fn rest(control: &Control, mut time: Duration) {
    while !control.is_off() && !time.is_zero() {
        let step = time.min(LOOK);
        thread::sleep(step);
        time -= step;
    }
}

fn run_all(
    asked: &Receiver<Order>,
    watched: &Sender<Option<(Control, i64)>>,
    runner: &Runner,
    inbox: &Inbox,
    deaths: &Mutex<Option<Deaths>>,
) {
    let quarantine = lock(deaths).as_ref().map(Deaths::quarantine);
    let quarantine = quarantine.unwrap_or_default();
    while let Ok(Order { run, control }) = asked.recv() {
        let pause = lock(deaths).as_ref().map(|deaths| deaths.pause(run.height));
        let own_pause = Duration::from_nanos(run.pause.unsigned_abs());
        rest(&control, own_pause.max(pause.unwrap_or_default()));
        while !control.is_off() {
            if let Some(place) = quarantine.blocks(&run) {
                let result = match &run.task {
                    Task::Build { .. } => RunResult::Failed { at: Some(place) },
                    Task::Check(request) => {
                        runner.refuse(request);
                        RunResult::Checked
                    }
                };
                warn!(
                    height = run.height,
                    place, "a block holds what this node keeps out"
                );
                inbox.push_own(Input::Ran {
                    height: run.height,
                    number: run.number,
                    result,
                });
                break;
            }
            let noted = match lock(deaths).as_mut() {
                Some(deaths) => deaths.begin(&run),
                None => return,
            };
            // The time counts from here, whatever it waited for.
            let noted = noted.map(|place| control.start(place));
            // Enough others ran what is needed, so it ends some time.
            let is_watched = !run.is_needed;
            let _ = watched.send(is_watched.then(|| (control.clone(), run.height)));
            let result = noted
                .map_err(|error| format!("cannot note the run: {error}"))
                .and_then(|()| runner.run(&run.task, &control));
            let _ = watched.send(None);
            if let Some(deaths) = lock(deaths).as_mut() {
                deaths.end();
            }
            let result = match result {
                Ok(Some(result)) => result,
                Ok(None) => break,
                Err(error) => {
                    warn!(height = run.height, %error, "cannot run a block");
                    rest(&control, RETRY);
                    continue;
                }
            };
            if let (RunResult::Failed { at }, Task::Build { .. }) = (&result, &run.task) {
                warn!(height = run.height, ?at, "cannot run a transaction");
            }
            inbox.push_own(Input::Ran {
                height: run.height,
                number: run.number,
                result,
            });
            break;
        }
    }
}

/// Ends the process when a run gets stuck inside a transaction.
fn watch_runs(watch: &Receiver<Option<(Control, i64)>>) {
    let mut watched: Option<(Control, i64)> = None;
    loop {
        match watch.recv_timeout(Duration::from_secs(1)) {
            Ok(next) => watched = next,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if let Some((control, height)) = &watched {
            if control.silence() > STUCK {
                error!(height, "a run is stuck, so this process ends");
                std::process::abort();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use platform_consensus::proto::abci::{
        RequestExtendVote, RequestFinalizeBlock, RequestInitChain, RequestPrepareProposal,
        RequestProcessProposal, RequestVerifyVoteExtension, ResponseExtendVote,
        ResponseFinalizeBlock, ResponseInitChain, ResponsePrepareProposal, ResponseProcessProposal,
        ResponseVerifyVoteExtension,
    };

    use super::*;
    use crate::app::{AppInfo, Application, Built};

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Fault {
        /// It looks whether it should stop.
        None,
        /// It is stuck for longer than the end of the node waits for it.
        Stuck,
        Panic,
    }

    /// Tells when it is in the second transaction, and then goes wrong.
    struct Faulty {
        is_there: Sender<()>,
        fault: Fault,
    }

    impl Application for Faulty {
        fn info(&mut self) -> Result<AppInfo, String> {
            unimplemented!()
        }
        fn init_chain(&mut self, _: RequestInitChain) -> Result<ResponseInitChain, String> {
            unimplemented!()
        }
        fn prepare_proposal(
            &mut self,
            _: RequestPrepareProposal,
        ) -> Result<ResponsePrepareProposal, String> {
            unimplemented!()
        }
        fn process_proposal(
            &mut self,
            _: RequestProcessProposal,
        ) -> Result<ResponseProcessProposal, String> {
            unimplemented!()
        }
        fn build(
            &mut self,
            _: &RequestProcessProposal,
            _: &BTreeSet<usize>,
            control: &Control,
        ) -> Result<Built, String> {
            control.next(0);
            control.next(1);
            let _ = self.is_there.send(());
            match self.fault {
                Fault::None => rest(control, Duration::from_secs(60)),
                Fault::Stuck => thread::sleep(LAST_WAIT * 2),
                Fault::Panic => panic!("a fault in the second transaction"),
            }
            Ok(Built::Stopped)
        }
        fn extend_vote(&mut self, _: RequestExtendVote) -> Result<ResponseExtendVote, String> {
            unimplemented!()
        }
        fn verify_vote_extension(
            &mut self,
            _: RequestVerifyVoteExtension,
        ) -> Result<ResponseVerifyVoteExtension, String> {
            unimplemented!()
        }
        fn finalize_block(
            &mut self,
            _: RequestFinalizeBlock,
        ) -> Result<ResponseFinalizeBlock, String> {
            unimplemented!()
        }
    }

    fn run() -> Run {
        let order = RequestProcessProposal {
            height: 5,
            txs: vec![vec![1], vec![2]],
            ..Default::default()
        };
        Run {
            height: 5,
            number: 1,
            pause: 0,
            is_needed: false,
            task: Task::Build {
                order: Arc::new(order),
                without: BTreeSet::new(),
            },
        }
    }

    /// A program that is stopped in good order while a block runs. Gives the place of the
    /// transaction that the next one keeps out.
    fn live(path: &Path, fault: Fault) -> Option<usize> {
        let (sender, is_there) = channel();
        let mut runner = Runner::new(Box::new(Faulty {
            is_there: sender,
            fault,
        }));
        runner.run_beside(true);
        let deaths = Deaths::open(path).expect("it opens");
        let mut runs = Runs::start(runner, Arc::default(), deaths).expect("a thread");
        runs.follow(&Output::Run(run()));
        is_there
            .recv_timeout(Duration::from_secs(10))
            .expect("it runs");
        drop(runs);
        let deaths = Deaths::open(path).expect("it opens");
        assert_eq!(deaths.careful_height(), None);
        deaths.quarantine().blocks(&run())
    }

    #[test]
    fn should_take_a_panic_for_a_death_and_a_stop_for_none() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("run.json");
        for fault in [Fault::None, Fault::Stuck, Fault::Stuck, Fault::None] {
            assert_eq!(live(&path, fault), None, "{fault:?}");
        }
        assert_eq!(live(&path, Fault::Panic), None);
        let after = "a stop forgives nothing";
        assert_eq!(live(&path, Fault::None), None, "{after}");
        assert_eq!(live(&path, Fault::Panic), Some(1));
    }
}
