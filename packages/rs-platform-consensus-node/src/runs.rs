//! The thread that runs blocks which were ordered ahead. The state machine asks for one run at a
//! time and never waits for it.

use std::io;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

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

/// The stack of the thread, as large as that of the one that calls the application otherwise.
const STACK_SIZE: usize = 8 << 20;

struct Order {
    run: Run,
    control: Control,
}

/// The way to the thread.
pub(crate) struct Runs {
    orders: Sender<Order>,
    current: Option<Order>,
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
        thread::Builder::new()
            .name("runs".to_string())
            .stack_size(STACK_SIZE)
            .spawn(move || run_all(&asked, &watched, &runner, &inbox, &noted))?;
        thread::Builder::new()
            .name("watchdog".to_string())
            .spawn(move || watch_runs(&watch))?;
        Ok(Self {
            orders,
            current: None,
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
        if self.orders.send(order).is_err() {
            error!("nothing runs blocks any more");
        }
    }
}

impl Drop for Runs {
    fn drop(&mut self) {
        self.stop();
        // Somebody stops the node, and no block is at fault for that. Nothing is noted from here on.
        if let Some(mut deaths) = lock(&self.deaths).take() {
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
