use anyhow::{ensure, Context, Result};
use clap::Parser;
use platform_test_suite::{
    cases,
    config::E2eConfig,
    context::E2eContext,
    core::funding::{schedule, Faucet},
    preflight::preflight,
    runner::{
        declared_cost, exit_code, run, select, Case, CaseResult, LogCapture, Outcome, Planned,
        Report, RunOptions, Selection,
    },
    sdk::build_sdk,
};
use std::{path::PathBuf, process, sync::Arc, thread::available_parallelism, time::Duration};
use tokio::{runtime::Builder, time::Instant};
use tracing_subscriber::prelude::*;

#[derive(Parser)]
#[command(about = "Run Dash Platform end-to-end cases")]
struct Args {
    #[command(flatten)]
    selection: Selection,
    /// Show the selection and funding without loading any configuration.
    #[arg(long)]
    list: bool,
    /// Maximum number of concurrent cases.
    #[arg(long)]
    jobs: Option<usize>,
    /// Stop scheduling new cases after the first failure.
    #[arg(long)]
    bail: bool,
    /// Fail when a selected case lacks a capability.
    #[arg(long)]
    require_all: bool,
    /// Fail on skips and expected failures.
    #[arg(long)]
    strict: bool,
    /// Bound the whole run, including preflight.
    #[arg(long, value_name = "SECS")]
    deadline: Option<u64>,
    #[arg(long)]
    env_file: Option<PathBuf>,
    #[arg(long)]
    junit: Option<PathBuf>,
    #[arg(long, default_value = "1")]
    timeout_scale: f64,
}

fn main() {
    tracing_subscriber::registry().with(LogCapture).init();
    process::exit(execute(Args::parse()));
}

fn execute(args: Args) -> i32 {
    let selected = args.selection.matching(&cases::all());
    if selected.is_empty() {
        eprintln!("No cases selected");
        return 3;
    }
    if args.list {
        for c in &selected {
            println!(
                "{} {:?} requires={:?} steps={:?} funding={:?} fixtures={:?}",
                c.name, c.tier, c.requires, c.steps, c.funding, c.fixtures
            );
        }
        let (slots, cost) = declared_cost(&selected);
        println!(
            "{} cases, {slots} funding slots, {cost} duffs",
            selected.len()
        );
        return 0;
    }
    let mut opts = RunOptions {
        strict: args.strict,
        require_all: args.require_all,
        bail: args.bail,
        timeout_scale: args.timeout_scale,
        ..Default::default()
    };
    if let Some(seconds) = args.deadline {
        let Some(end) = Instant::now().checked_add(Duration::from_secs(seconds)) else {
            eprintln!("Deadline out of range");
            return 2;
        };
        opts.deadline = Some(end);
    }
    // Load dotenv before creating worker threads.
    let setup = || -> Result<_> {
        ensure!(!opts.stopped(), "Deadline expired");
        let cfg = E2eConfig::from_env(args.env_file.as_deref())?;
        let jobs = args.jobs.unwrap_or(cfg.jobs);
        ensure!(
            jobs > 0 && args.timeout_scale.is_finite() && args.timeout_scale > 0.,
            "Jobs and timeout scale must be positive"
        );
        // Quorum key lookups can block a worker per case. Keep timers and
        // cancellation responsive even when every active case is blocked.
        let cores = available_parallelism().map_or(1, usize::from);
        let rt = Builder::new_multi_thread()
            .worker_threads(cores.max(jobs.min(selected.len()) + 2))
            .thread_stack_size(16 * 1024 * 1024)
            .enable_all()
            .build()?;
        Ok((cfg, jobs, rt))
    };
    let (report, runtime) = match setup() {
        Ok((cfg, jobs, rt)) => {
            opts.jobs = jobs;
            let report = rt
                .block_on(live(cfg, &selected, &args.selection, &opts))
                .unwrap_or_else(|err| unfinished(&selected, &opts, err));
            (report, Some(rt))
        }
        Err(err) => (unfinished(&selected, &opts, err), None),
    };
    if let Some(msg) = &report.setup_error {
        eprintln!("{msg}")
    }
    println!("{}", report.summary());
    let mut code = exit_code(&report, &opts);
    if let Some(path) = args.junit {
        if let Err(err) = report.write_junit(&path, &opts) {
            eprintln!("Could not write JUnit report: {err:#}");
            if code != 4 {
                code = 2
            }
        }
    }
    if let Some(rt) = runtime {
        rt.shutdown_timeout(Duration::from_secs(10));
    }
    code
}

fn unfinished(cases: &[Case], opts: &RunOptions, err: anyhow::Error) -> Report {
    let mut report = Report {
        cancelled: opts.stopped(),
        setup_error: Some(format!("{err:#}")),
        ..Default::default()
    };
    for case in cases {
        report.record(CaseResult::idle(*case, Outcome::NotRun))
    }
    report
}

async fn live(
    config: E2eConfig,
    cases: &[Case],
    selection: &Selection,
    opts: &RunOptions,
) -> Result<Report> {
    let cancel = opts.cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            cancel.cancel()
        }
    });
    // The trusted provider resolves its host synchronously during construction.
    let (config, sdk) = tokio::select! {
        biased;
        _ = opts.cancelled() => anyhow::bail!("Cancelled during SDK setup"),
        result = tokio::task::spawn_blocking(move || {
            let sdk = build_sdk(&config).context("Building SDK")?;
            Ok::<_, anyhow::Error>((config, sdk))
        }) => result??,
    };
    let facts = tokio::select! {
        biased;
        _ = opts.cancelled() => anyhow::bail!("Cancelled during preflight"),
        result = preflight(&sdk, &config) => result?,
    };
    let planned = select(cases, selection, &facts, &config);
    let slots = schedule(
        &planned
            .iter()
            .filter_map(|c| match c {
                Planned::Run(case) => Some(case),
                Planned::Skip(..) => None,
            })
            .collect::<Vec<_>>(),
    );
    let faucet = if slots.is_empty() {
        None
    } else {
        Some(tokio::select! {
            biased;
            _ = opts.cancelled() => anyhow::bail!("Cancelled during funding"),
            result = Faucet::start_with_options(&config, &sdk, slots, opts) => result?,
        })
    };
    let ctx = Arc::new(E2eContext {
        config,
        sdk,
        facts,
        faucet,
        shared_documents: Default::default(),
    });
    let mut report = run(planned, ctx.clone(), opts).await;
    report.spent_duffs = ctx.faucet.as_ref().map_or(0, Faucet::spent_duffs);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn should_list_and_filter_without_loading_an_env_file() {
        for (filter, code) in [("platform", 0), ("missing", 3)] {
            assert_eq!(
                execute(Args::parse_from([
                    "e2e",
                    "--env-file",
                    "nonexistent",
                    "--list",
                    filter
                ])),
                code
            )
        }
    }

    #[test]
    fn should_write_not_run_cases_if_deadline_expires_before_setup() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("result.xml");
        let args = Args::parse_from(["e2e", "--deadline", "0", "--junit", file.to_str().unwrap()]);
        assert_eq!(execute(args), 4);
        assert_eq!(
            std::fs::read_to_string(file)
                .unwrap()
                .matches("NOT RUN ")
                .count(),
            cases::all().len()
        );
    }
}
