use super::*;
use crate::{
    case,
    cases::{self, DRAINED_CASE, LATER_BALANCE_TIMEOUT},
    config::E2eConfig,
    context::{offline, CaseContext, HarnessError, NetworkFacts, WriteKind::*},
    core::{funding::schedule as funding_schedule, lock_stream::LockLimits},
};
use anyhow::bail;
use dash_sdk::platform::transition::broadcast::{StateBeforeBlockVerification, TypedWaitResult};
use dpp::state_transition::proof_result::StateTransitionProofGuarantee::{
    AffectedState, ExecutionProved,
};
use regex::Regex;
use std::{
    collections::HashSet,
    fs,
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Arc, OnceLock,
    },
    time::Duration,
};
use tokio::{
    runtime::Builder,
    time::{sleep, Instant},
};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::prelude::*;
use Outcome::*;
use Planned::{Run, Skip as Missing};

const SECOND: Duration = Duration::from_secs(1);

fn pass() -> Case {
    case!("core::should_pass", Smoke, |_| async { Ok(()) })
}

fn serial() -> RunOptions {
    RunOptions {
        jobs: 1,
        ..Default::default()
    }
}

#[tokio::test]
async fn should_filter_and_skip_missing_capabilities() {
    let mut ctx = offline(15);
    let cases = [
        pass(),
        Case {
            name: "platform::should_fetch",
            tier: Tier::Full,
            ..pass()
        },
    ];
    let mut opts = Selection::default();
    let choose = |opts: &Selection| select(&cases, opts, &ctx.facts, &ctx.config).len();
    assert_eq!(choose(&opts), 2);
    opts.tier = Tier::Smoke;
    assert_eq!(choose(&opts), 1);
    opts.tier = Tier::Full;
    opts.filters = vec!["core".into(), "fetch".into()];
    assert_eq!(choose(&opts), 2);
    opts.skip.push("platform".into());
    assert_eq!(choose(&opts), 1);
    opts.exact = true;
    assert_eq!(choose(&opts), 0);
    opts.filters.push(cases[0].name.into());
    assert_eq!(choose(&opts), 1);
    let cases = [
        Case {
            requires: &[Requirement::MinProtocol(16)],
            ..pass()
        },
        Case {
            requires: &[Requirement::CoreRpc],
            ..pass()
        },
        Case {
            requires: &[Requirement::FastBlocks],
            ..pass()
        },
        Case {
            requires: &[Requirement::Faucet],
            ..pass()
        },
    ];
    let selected = select(&cases, &opts, &ctx.facts, &ctx.config);
    assert!(
        matches!(&selected[..],[Missing(_,why),Missing(..),Run(_),Missing(..)] if why.contains("15")&&why.contains("16"))
    );
    Arc::get_mut(&mut ctx).unwrap().facts.core_block_seconds = 150;
    assert!(matches!(
        select(&cases, &opts, &ctx.facts, &ctx.config)[2],
        Missing(..)
    ));
}

#[tokio::test(start_paused = true)]
async fn should_bound_concurrency_and_join_all_cases() {
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    let case = Case {
        run: |_| {
            Box::pin(async {
                assert!(LIVE.fetch_add(1, SeqCst) < 2);
                sleep(SECOND).await;
                LIVE.fetch_sub(1, SeqCst);
                Ok(())
            })
        },
        ..pass()
    };
    let start = Instant::now();
    let opts = RunOptions {
        jobs: 2,
        ..Default::default()
    };
    let r = run((0..6).map(|_| Run(case)).collect(), offline(16), &opts).await;
    assert_eq!(exit_code(&r, &opts), 0);
    assert_eq!(r.results.len(), 6);
    assert_eq!(start.elapsed(), SECOND * 3);
    assert_eq!(LIVE.load(SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn should_time_out_at_scaled_block_budget_and_keep_the_step() {
    let case = Case {
        steps: &["first", "next"],
        timeout: SECOND * 2,
        core_blocks: 2,
        run: |ctx| {
            Box::pin(async move {
                ctx.step("first")?;
                sleep(SECOND * 1000).await;
                Ok(())
            })
        },
        ..pass()
    };
    let start = Instant::now();
    let r = run(
        vec![Run(case)],
        offline(15),
        &RunOptions {
            timeout_scale: 0.5,
            ..serial()
        },
    )
    .await;
    assert_eq!(start.elapsed(), SECOND * 181);
    assert_eq!(r.results[0].outcome, Timeout);
    assert_eq!(r.results[0].reached, ["first"]);
}

#[tokio::test(start_paused = true)]
async fn should_abort_and_drain_before_returning() {
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            DROPS.fetch_add(1, SeqCst);
        }
    }
    let case = Case {
        run: |_| {
            Box::pin(async {
                let _guard = Guard;
                sleep(SECOND * 10).await;
                Ok(())
            })
        },
        ..pass()
    };
    let opts = RunOptions {
        deadline: Some(Instant::now() + SECOND),
        ..serial()
    };
    let r = run(vec![Run(case), Run(pass())], offline(16), &opts).await;
    assert_eq!(DROPS.load(SeqCst), 1);
    assert_eq!(exit_code(&r, &opts), 4);
    assert_eq!(r.results[0].outcome, Timeout);
    assert_eq!(r.results[1].outcome, NotRun);
    assert!(opts.cancel.is_cancelled());
}

#[test]
fn should_bound_shutdown_when_a_runtime_worker_blocks() {
    let rt = Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()
        .unwrap();
    let case = Case {
        steps: &["quorum key"],
        run: |ctx| {
            Box::pin(async move {
                ctx.step("quorum key")?;
                // The SDK can block a runtime worker directly during proof verification.
                std::thread::sleep(SECOND * 12);
                Ok(())
            })
        },
        ..pass()
    };
    let start = Instant::now();
    let opts = RunOptions {
        deadline: Some(start + Duration::from_millis(500)),
        ..serial()
    };
    let r = rt.block_on(run(vec![Run(case)], offline(16), &opts));
    rt.shutdown_background();
    assert!(start.elapsed() < SECOND * 10);
    assert_eq!(exit_code(&r, &opts), 4);
    assert_eq!(r.results[0].outcome, Timeout);
    assert_eq!(r.results[0].reached, ["quorum key"]);
}

#[tokio::test]
async fn should_keep_a_failure_ready_at_cancellation() {
    static CANCEL: OnceLock<CancellationToken> = OnceLock::new();
    let opts = serial();
    CANCEL.set(opts.cancel.clone()).unwrap();
    let case = Case {
        run: |_| {
            Box::pin(async {
                CANCEL.get().unwrap().cancel();
                bail!("completed failure")
            })
        },
        ..pass()
    };
    let report = run(vec![Run(case), Run(pass())], offline(16), &opts).await;
    assert_eq!(exit_code(&report, &opts), 4);
    assert_eq!(report.results[0].outcome, Fail("completed failure".into()));
    assert_eq!(report.results[1].outcome, NotRun);
}

#[test]
fn should_report_before_blocking_io_finishes() {
    const CHILD: &str = "E2E_TEST_REPORT_PATH";
    if let Some(path) = std::env::var_os(CHILD) {
        let rt = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let code = rt.block_on(async {
            let opts = RunOptions {
                deadline: Some(Instant::now() + Duration::from_millis(250)),
                ..serial()
            };
            let case = Case {
                steps: &["blocking"],
                run: |ctx| {
                    Box::pin(async move {
                        ctx.step("blocking")?;
                        tokio::task::spawn_blocking(|| std::thread::sleep(SECOND * 30)).await?;
                        Ok(())
                    })
                },
                ..pass()
            };
            let start = Instant::now();
            let r = run(vec![Run(case)], offline(16), &opts).await;
            r.write_junit(path.as_ref(), &opts).unwrap();
            assert!(start.elapsed() < SECOND * 30);
            exit_code(&r, &opts)
        });
        rt.shutdown_timeout(SECOND * 10);
        std::process::exit(code);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.xml");
    let start = Instant::now();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "runner::tests::should_report_before_blocking_io_finishes",
        ])
        .env(CHILD, &path)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(4));
    assert!(start.elapsed() < SECOND * 45);
    let xml = fs::read_to_string(path).unwrap();
    assert!(xml.contains("TIMEOUT") && xml.contains("blocking"));
}

#[tokio::test]
async fn should_keep_running_after_panic_unless_bailing() {
    for bail in [false, true] {
        let opts = RunOptions { bail, ..serial() };
        let case = Case {
            run: |_| Box::pin(async { panic!("panic text") }),
            ..pass()
        };
        let r = run(vec![Run(case), Run(pass())], offline(16), &opts).await;
        assert!(matches!(&r.results[0].outcome,Fail(text) if text.contains("panic text")));
        assert_eq!(r.results[1].outcome, if bail { NotRun } else { Pass });
    }
}

#[tokio::test]
async fn should_enforce_steps_even_if_a_case_swallows_an_error() {
    let base = Case {
        steps: &["a", "b"],
        ..pass()
    };
    let r = run(
        vec![
            Run(base),
            Run(Case {
                run: |c| Box::pin(async move { c.step("b") }),
                ..base
            }),
            Run(Case {
                run: |c| {
                    Box::pin(async move {
                        let _ = c.step("x");
                        c.step("a")?;
                        c.step("b")
                    })
                },
                ..base
            }),
        ],
        offline(15),
        &serial(),
    )
    .await;
    assert!(
        matches!(&r.results[0].outcome,Fail(s) if s.contains("steps not reached")&&s.contains('b'))
    );
    assert!(r.results.iter().all(|res| matches!(res.outcome, Fail(_))));
}

#[tokio::test(start_paused = true)]
async fn should_only_xfail_a_matching_assertion_and_report_other_outcomes() {
    let base = Case {
        steps: &["a", "b"],
        expected_failure: Some(ExpectedFailure {
            step: "b",
            fingerprint: Fingerprint::ErrorContains("known"),
            issue: "issue-1",
        }),
        ..pass()
    };
    let scenario = |run: CaseFn| Run(Case { run, ..base });
    let opts = serial();
    let r = run(
        vec![
            scenario(|c| {
                Box::pin(async move {
                    c.step("a")?;
                    c.step("b")?;
                    bail!("known & <bad>")
                })
            }),
            scenario(|c| {
                Box::pin(async move {
                    c.step("a")?;
                    bail!("known")
                })
            }),
            scenario(|c| {
                Box::pin(async move {
                    c.step("a")?;
                    c.step("b")?;
                    bail!("different")
                })
            }),
            scenario(|c| {
                Box::pin(async move {
                    c.step("a")?;
                    c.step("b")?;
                    Err(anyhow::anyhow!("known").context(HarnessError("setup failed".into())))
                })
            }),
            scenario(|c| {
                Box::pin(async move {
                    c.step("a")?;
                    c.step("b")?;
                    panic!("known")
                })
            }),
            scenario(|c| {
                Box::pin(async move {
                    c.step("a")?;
                    c.step("b")?;
                    sleep(SECOND * 301).await;
                    Ok(())
                })
            }),
            scenario(|c| {
                Box::pin(async move {
                    c.step("a")?;
                    c.step("b")
                })
            }),
            Missing(pass(), "missing".into()),
            Run(pass()),
        ],
        offline(16),
        &opts,
    )
    .await;
    assert_eq!(r.results[0].outcome, Xfail("issue-1"));
    assert!(r.results[1..5]
        .iter()
        .all(|res| matches!(res.outcome, Fail(_))));
    assert!(matches!(&r.results[3].outcome, Fail(error) if error.contains("setup failed: known")));
    assert_eq!(r.results[5].outcome, Timeout);
    assert!(matches!(&r.results[6].outcome,Fail(s) if s.contains("XPASS")));
    assert!(r.summary().contains("13/14") && r.summary().contains("weak refusals=0"));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.xml");
    r.write_junit(&path, &opts).unwrap();
    let xml = fs::read_to_string(path).unwrap();
    assert_eq!(xml.matches("<testcase ").count(), 9);
    for text in [
        "<failure",
        "<skipped",
        "<system-out>",
        "name=\"XFAIL\"",
        "issue-1",
        "a, b",
    ] {
        assert!(xml.contains(text), "{xml}");
    }
    let only = Report {
        results: r.results.into_iter().take(1).collect(),
        ..Default::default()
    };
    assert_eq!(exit_code(&only, &opts), 0);
    assert_eq!(
        exit_code(
            &only,
            &RunOptions {
                strict: true,
                ..serial()
            }
        ),
        1
    );
}

#[tokio::test]
async fn should_distinguish_empty_setup_and_skips() {
    let opts = serial();
    assert_eq!(exit_code(&Report::default(), &opts), 3);
    assert_eq!(
        exit_code(
            &Report {
                setup_error: Some("config".into()),
                ..Default::default()
            },
            &opts
        ),
        2
    );
    let r = run(vec![Missing(pass(), "no key".into())], offline(16), &opts).await;
    assert_eq!(exit_code(&r, &opts), 0);
    assert_eq!(
        exit_code(
            &r,
            &RunOptions {
                strict: true,
                ..serial()
            }
        ),
        1
    );
    assert_eq!(
        exit_code(
            &r,
            &RunOptions {
                require_all: true,
                ..serial()
            }
        ),
        1
    );
}

#[tokio::test]
async fn should_limit_weak_success_to_seven_older_writes() {
    for pv in [15, 16] {
        let c = CaseContext::new(offline(pv), pass(), &serial());
        for kind in [
            IdentityCreate,
            IdentityTopUp,
            IdentityUpdate,
            CreditTransfer,
            Withdrawal,
            ContractCreate,
            ContractUpdate,
            DocumentCreate,
            DocumentReplace,
            DocumentDelete,
            DocumentErase,
            IndexOnlyCreate,
            IndexOnlyDelete,
        ] {
            let weak = pv < 16
                && matches!(
                    kind,
                    IdentityTopUp
                        | CreditTransfer
                        | Withdrawal
                        | ContractUpdate
                        | DocumentErase
                        | IndexOnlyCreate
                        | IndexOnlyDelete
                );
            for guarantee in [AffectedState, ExecutionProved] {
                let waited = TypedWaitResult {
                    value: (),
                    guarantee,
                    owner_balance: None,
                    metadata: Default::default(),
                    receipt: None,
                    state_before_block: StateBeforeBlockVerification::NotInResponse,
                };
                assert_eq!(
                    c.accept(&waited, kind).is_ok(),
                    weak || guarantee == ExecutionProved
                );
            }
        }
        assert_eq!(c.weak_writes(), if pv == 15 { 7 } else { 0 });
    }
}

#[test]
fn should_report_junit_setup_errors_and_policy_failures() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.xml");
    let setup = Report {
        setup_error: Some("missing <setting>".into()),
        results: vec![CaseResult::idle(pass(), NotRun)],
        ..Default::default()
    };
    setup.write_junit(&path, &serial()).unwrap();
    let xml = fs::read_to_string(&path).unwrap();
    assert!(
        xml.contains("errors=\"1\"")
            && xml.contains("<error")
            && xml.contains("missing &lt;setting&gt;")
    );
    let report = Report {
        results: vec![
            CaseResult::idle(pass(), Skip("no key".into())),
            CaseResult::idle(pass(), Xfail("issue")),
        ],
        ..Default::default()
    };
    for (strict, require_all, failures) in [(false, false, 0), (false, true, 1), (true, false, 2)] {
        let opts = RunOptions {
            strict,
            require_all,
            ..serial()
        };
        report.write_junit(&path, &opts).unwrap();
        let xml = fs::read_to_string(&path).unwrap();
        assert!(xml.contains(&format!("failures=\"{failures}\"")));
        assert_eq!(xml.matches("<failure ").count(), failures);
        assert_eq!(xml.matches("<skipped ").count(), 2 - failures);
        assert!(xml.contains("name=\"XFAIL\""));
    }
}

#[test]
fn should_omit_step_for_a_case_without_declared_steps() {
    let report = Report {
        results: vec![CaseResult::idle(pass(), Fail("assertion".into()))],
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.xml");
    report.write_junit(&path, &serial()).unwrap();
    assert!(!fs::read_to_string(path).unwrap().contains("Step (setup)"));
}

#[test]
fn should_price_shared_fixtures_once_and_charge_no_fee_for_readers() {
    assert_eq!(declared_cost(&[pass()]), (0, 0));
    let case = Case {
        funding: &[
            Funding::AssetLock(1000),
            Funding::UnbroadcastAssetLock(1000),
            Funding::Payment(1000),
        ],
        fixtures: &[Fixture::SharedDocumentsContract],
        ..pass()
    };
    assert_eq!(declared_cost(&[case, case]), (7, 30_118_000));
}

#[tokio::test(start_paused = true)]
async fn should_allow_all_sequential_lock_waits_before_the_case_timeout() {
    for seconds in [10, 60, 150] {
        let mut ctx = offline(15);
        Arc::get_mut(&mut ctx).unwrap().facts.core_block_seconds = seconds;
        let mut planned = Vec::new();
        let mut drained = 0;
        for mut case in cases::all()
            .into_iter()
            .filter(|c| c.requires.contains(&Requirement::Faucet))
        {
            drained += usize::from(case.name == DRAINED_CASE);
            case.steps = &[];
            case.run = |ctx| {
                Box::pin(async move {
                    // Any case using the shared fixture may have to fund it first.
                    let locks = funding_schedule(&[&ctx.case])
                        .into_iter()
                        .filter(|s| matches!(s.kind, Funding::AssetLock(_)))
                        .count();
                    let limit = LockLimits::new(ctx.e2e().facts.core_block_seconds).overall;
                    // The drained identity uses one of two funding alternatives and
                    // also waits for a new Platform block after the admission refusal.
                    let budget = if ctx.case.name == DRAINED_CASE {
                        let locks = locks
                            .checked_sub(1)
                            .expect("the drained case has two funding locks");
                        limit * locks as u32 + LATER_BALANCE_TIMEOUT
                    } else {
                        limit * locks as u32
                    };
                    sleep(budget + SECOND).await;
                    Ok(())
                })
            };
            planned.push(Run(case));
        }
        assert_eq!(
            drained, 1,
            "the drained case is no longer registered as {DRAINED_CASE}"
        );
        let report = run(planned, ctx, &serial()).await;
        for result in report.results {
            assert_eq!(result.outcome, Pass, "{} at {seconds}s", result.case.name);
        }
    }
}

#[test]
fn should_require_protocol_15_for_smoke_writes_using_new_contract_schemas() {
    for case in cases::all() {
        if case.tier == Tier::Smoke
            && case.requires.contains(&Requirement::Faucet)
            && ["contracts::", "documents::", "dpns::"]
                .iter()
                .any(|prefix| case.name.starts_with(prefix))
        {
            assert!(
                case.requires.contains(&Requirement::MinProtocol(15)),
                "{}",
                case.name
            );
        }
    }
}

#[test]
fn should_keep_the_readme_funding_table_in_sync() {
    let readme = include_str!("../../README.md");
    for tier in [Tier::Smoke, Tier::Full] {
        let cases = Selection {
            tier,
            ..Default::default()
        }
        .matching(&cases::all());
        let (slots, cost) = declared_cost(&cases);
        let row = format!("| {tier:?} | {} | {slots} | {cost} |", cases.len());
        assert!(readme.lines().any(|l| l == row), "Expected {row}");
    }
}

#[tokio::test]
async fn should_bound_and_isolate_logs_by_case_span() {
    let subscriber = tracing_subscriber::registry().with(LogCapture);
    // Use one subscriber across the runtime, as in the runner binary. Other
    // tests can register the same callsites concurrently on their own threads.
    tracing::subscriber::set_global_default(subscriber).unwrap();
    let case = Case {
        run: |_| {
            Box::pin(async {
                for i in 0..201 {
                    tracing::info!("line-{i:03}");
                }
                tracing::trace!(target: "h2", "frame dump");
                tracing::trace!(target: "rs_dapi_client", "response dump");
                tracing::debug!(target: "dash_sdk", "sdk diagnostic");
                tracing::warn!(target: "h2", "connection error");
                tracing::trace!("long line {}", "界".repeat(4096));
                bail!("fail")
            })
        },
        ..pass()
    };
    let r = run(vec![Run(case), Run(pass())], offline(16), &serial()).await;
    let logs = &r.results[0].logs;
    assert_eq!(logs.lines().count(), 200);
    assert!(!logs.contains("line-000") && logs.contains("line-200"));
    assert!(!logs.contains("dump"));
    assert!(logs.contains("sdk diagnostic") && logs.contains("connection error"));
    assert!(logs.contains("long line"));
    assert!(logs.lines().all(|line| line.len() <= 2048));
    assert!(r.results[1].logs.is_empty());
}

#[test]
fn should_leave_only_unfunded_cases_runnable_without_a_faucet() {
    let ctx = offline(16);
    let plans = select(
        &cases::all(),
        &Selection::default(),
        &ctx.facts,
        &ctx.config,
    );
    let mut missing = 0;
    let mut runnable = Vec::new();
    for plan in plans {
        match plan {
            Run(case) => runnable.push(case),
            Missing(case, reason) if case.requires.contains(&Requirement::Faucet) => {
                assert_eq!(reason, "no faucet key");
                missing += 1;
            }
            Missing(..) => {}
        }
    }
    assert_eq!(
        missing,
        cases::all()
            .iter()
            .filter(|case| case.requires.contains(&Requirement::Faucet))
            .count()
    );
    assert_eq!(declared_cost(&runnable), (0, 0));
}

#[test]
fn should_schedule_no_funding_on_keyless_testnet() {
    let config =
        E2eConfig::from_lookup(&|name| (name == "DASH_E2E_NETWORK").then(|| "testnet".into()))
            .unwrap();
    let facts = NetworkFacts {
        protocol_version: 15,
        core_block_seconds: config.core_block_seconds,
    };
    let mut runnable = Vec::new();
    let mut all = cases::all();
    for requires in [
        &[Requirement::CoreRpc][..],
        &[Requirement::FastBlocks][..],
        &[Requirement::MinProtocol(16)][..],
    ] {
        all.push(Case { requires, ..pass() });
    }
    for plan in select(&all, &Selection::default(), &facts, &config) {
        match plan {
            Run(c) => {
                assert!(c.requires.is_empty(), "{}", c.name);
                runnable.push(c);
            }
            Missing(c, why) => assert_eq!(
                why,
                match c.requires[0] {
                    Requirement::Faucet => "no faucet key",
                    Requirement::CoreRpc => "no Core RPC",
                    Requirement::FastBlocks => "Core block interval 150s exceeds 60s",
                    Requirement::MinProtocol(16) => "requires protocol 16, network is at 15",
                    _ => panic!("Unexpected skip {}", c.name),
                }
            ),
        }
    }
    assert!(!runnable.is_empty());
    assert!(funding_schedule(&runnable.iter().collect::<Vec<_>>()).is_empty());
    assert_eq!(declared_cost(&runnable), (0, 0));
}

#[test]
fn should_register_unique_cases_with_consistent_funding() {
    let cases = cases::all();
    let mut names = HashSet::new();
    let grammar = Regex::new(concat!(
        r"^(platform|identities|contracts|documents|dpns|dashpay|withdrawals|core|streams)::",
        r"([a-z][a-z0-9]*(_[a-z0-9]+)*::)*should_[a-z0-9]+(_[a-z0-9]+)*$"
    ))
    .unwrap();
    assert!(grammar.is_match("documents::index_only::should_read"));
    assert!(!grammar.is_match("documents::Bad::should_read"));
    assert_eq!(cases.len(), 61);
    assert_eq!(cases.iter().filter(|c| c.tier == Tier::Smoke).count(), 15);
    for case in cases {
        assert!(
            grammar.is_match(case.name) && names.insert(case.name),
            "{}",
            case.name
        );
        assert_eq!(
            case.requires.contains(&Requirement::Faucet),
            !case.funding.is_empty() || !case.fixtures.is_empty()
        );
    }
}
