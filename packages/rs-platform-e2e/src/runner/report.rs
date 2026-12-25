use super::{Case, RunOptions};
use crate::context::CaseContext;
use std::{fmt::Write, fs, path::Path, time::Duration};

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Fail(String),
    Timeout,
    Skip(String),
    NotRun,
    Xfail(&'static str),
}

impl Outcome {
    pub(super) fn failed(&self, opts: &RunOptions) -> bool {
        match self {
            Self::Pass | Self::NotRun => false,
            Self::Fail(_) | Self::Timeout => true,
            Self::Skip(_) => opts.require_all || opts.strict,
            Self::Xfail(_) => opts.strict,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail(_) => "FAIL",
            Self::Timeout => "TIMEOUT",
            Self::Skip(_) => "SKIP",
            Self::NotRun => "NOT RUN",
            Self::Xfail(_) => "XFAIL",
        }
    }

    fn detail(&self) -> &str {
        match self {
            Self::Fail(text) | Self::Skip(text) => text,
            Self::Xfail(issue) => issue,
            _ => "",
        }
    }
}

pub struct CaseResult {
    pub case: Case,
    pub outcome: Outcome,
    pub reached: Vec<&'static str>,
    pub elapsed: Duration,
    pub logs: String,
    pub weak_refusals: usize,
    pub weak_writes: usize,
}

impl CaseResult {
    pub fn idle(case: Case, outcome: Outcome) -> Self {
        Self {
            case,
            outcome,
            reached: vec![],
            elapsed: Duration::ZERO,
            logs: String::new(),
            weak_refusals: 0,
            weak_writes: 0,
        }
    }
    pub(super) fn finished(ctx: &CaseContext, elapsed: Duration, mut outcome: Outcome) -> Self {
        let mut logs = ctx.logs.lines();
        if let Some(rpc) = &ctx.e2e().config.core_rpc {
            let secret = rpc.password.expose();
            logs = logs.replace(secret, "***");
            if let Outcome::Fail(text) = &mut outcome {
                *text = text.replace(secret, "***")
            }
        }
        Self {
            case: ctx.case,
            outcome,
            reached: ctx.reached().to_vec(),
            elapsed,
            logs,
            weak_refusals: ctx.weak_refusals(),
            weak_writes: ctx.weak_writes(),
        }
    }
}

#[derive(Default)]
pub struct Report {
    pub results: Vec<CaseResult>,
    pub setup_error: Option<String>,
    pub cancelled: bool,
    pub spent_duffs: u64,
}

impl Report {
    pub fn record(&mut self, r: CaseResult) {
        println!(
            "{} {} ({:.3}s) {}",
            r.outcome.label(),
            r.case.name,
            r.elapsed.as_secs_f64(),
            r.outcome.detail()
        );
        if matches!(r.outcome, Outcome::Fail(_) | Outcome::Timeout) {
            eprintln!(
                "Step {}\n{}",
                r.reached.last().unwrap_or(&"(setup)"),
                r.logs
            );
        }
        self.results.push(r);
    }

    fn count(&self, label: &str) -> usize {
        self.results
            .iter()
            .filter(|r| r.outcome.label() == label)
            .count()
    }

    pub fn summary(&self) -> String {
        let totals = ["PASS", "FAIL", "TIMEOUT", "SKIP", "NOT RUN", "XFAIL"]
            .map(|s| format!("{s}={}", self.count(s)))
            .join(" ");
        let reached: usize = self.results.iter().map(|r| r.reached.len()).sum();
        let declared: usize = self.results.iter().map(|r| r.case.steps.len()).sum();
        let weak: usize = self.results.iter().map(|r| r.weak_refusals).sum();
        let writes: usize = self.results.iter().map(|r| r.weak_writes).sum();
        format!(
            "{totals} steps={reached}/{declared} weak refusals={weak} weak writes={writes} faucet={}.{:08} DASH",
            self.spent_duffs / 100_000_000, self.spent_duffs % 100_000_000
        )
    }

    pub fn write_junit(&self, path: &Path) -> anyhow::Result<()> {
        let mut xml = format!(
            r#"<testsuite name="platform-e2e" tests="{}" failures="{}" skipped="{}">"#,
            self.results.len(),
            self.count("FAIL") + self.count("TIMEOUT"),
            self.count("SKIP") + self.count("NOT RUN") + self.count("XFAIL")
        );
        for r in &self.results {
            let label = r.outcome.label();
            let detail = escape(r.outcome.detail());
            writeln!(
                xml,
                r#"<testcase name="{}" time="{:.3}">"#,
                escape(r.case.name),
                r.elapsed.as_secs_f64()
            )?;
            match &r.outcome {
                Outcome::Pass => {}
                Outcome::Fail(_) | Outcome::Timeout => writeln!(
                    xml,
                    r#"<failure message="{label} {detail}">Step {}&#10;{detail}&#10;{}</failure>"#,
                    escape(r.reached.last().unwrap_or(&"(setup)")),
                    escape(&r.logs)
                )?,
                Outcome::Xfail(_) | Outcome::Skip(_) | Outcome::NotRun => {
                    if matches!(r.outcome, Outcome::Xfail(_)) {
                        writeln!(
                            xml,
                            r#"<properties><property name="XFAIL" value="{detail}"/></properties>"#
                        )?;
                    }
                    writeln!(xml, r#"<skipped message="{label} {detail}"/>"#)?;
                }
            }
            writeln!(
                xml,
                "<system-out>{}</system-out></testcase>",
                escape(&r.reached.join(", "))
            )?;
        }
        writeln!(
            xml,
            "<system-out>{}</system-out></testsuite>",
            escape(&self.summary())
        )?;
        fs::write(path, xml)?;
        Ok(())
    }
}

fn escape(text: &str) -> String {
    text.chars()
        .filter(|c| matches!(c, '\n' | '\r' | '\t' | ' '..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn exit_code(r: &Report, opts: &RunOptions) -> i32 {
    if r.cancelled {
        4
    } else if r.setup_error.is_some() {
        2
    } else if r.results.is_empty() {
        3
    } else {
        i32::from(r.results.iter().any(|case| case.outcome.failed(opts)))
    }
}
