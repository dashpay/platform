use super::*;
use drive_abci::gate13_bench::Work;

fn account(
    p: &Platform,
    g: &Group,
    contract: Identifier,
    tx: &Transaction,
    v: &PlatformVersion,
) -> (u64, i64) {
    let id = g.owner.to_buffer();
    (
        p.drive
            .fetch_identity_contract_nonce(id, contract.to_buffer(), true, Some(tx), v)
            .unwrap()
            .unwrap_or_default()
            & IDENTITY_NONCE_VALUE_FILTER,
        p.drive
            .fetch_identity_balance_include_debt(id, Some(tx), v)
            .unwrap()
            .unwrap(),
    )
}

impl Request<'_> {
    pub(super) fn verify(
        &self,
        a: &Args,
        p: &Platform,
        contract: Identifier,
        tx: &Transaction,
        s: &Sample,
        v: &PlatformVersion,
    ) -> u64 {
        let t = &s.trace;
        assert!(!p
            .drive
            .cache
            .data_contracts
            .is_modified_in_block(contract.to_buffer()));
        let mut debits = 0;
        let mut charged = 0;
        let mut paid = 0;
        for (i, result) in s.results.iter().enumerate() {
            if i < self.start || i >= self.start + self.targets.len() {
                assert!(
                    matches!(result, Outcome::SuccessfulExecution { .. }),
                    "prefix/suffix {i} {result:?}"
                );
                continue;
            }
            let j = i - self.start;
            let g = self.targets[j];
            let (nonce, balance) = account(p, g, contract, tx, v);
            let debit = 100_000_000_000_000 - balance;
            let w = &t.work[j];
            if j >= self.attempted() {
                assert_eq!(
                    result,
                    &Outcome::NotExecuted(Reason::ProposerRewindCapReached)
                );
                assert!(w.indices.is_empty());
                if self.role != "repeat" {
                    assert_eq!((nonce, debit), (1, 0));
                }
                continue;
            }
            if self.success() {
                let Outcome::SuccessfulExecution { fee_result, .. } = result else {
                    panic!("expected success {result:?}")
                };
                assert_eq!(nonce, 1 + a.n as u64);
                let refund = fee_result
                    .fee_refunds
                    .calculate_refunds_amount_for_identity(g.owner)
                    .unwrap_or_default();
                assert_eq!(
                    debit,
                    fee_result.checked_total_fee().unwrap() as i64 - refund as i64
                );
                if a.n > 1 {
                    assert_eq!(w.writes.len(), a.n);
                }
                continue;
            }
            let fail = a.fail.unwrap();
            let injected = self.role == "full" && j < a.c - 2;
            let attempts = if injected { fail } else { fail + 1 };
            assert_eq!(w.indices, (0..attempts).collect::<Vec<_>>(), "{result:?}");
            assert_eq!(w.writes.len(), fail, "{result:?}");
            if self.role == "full" {
                let Outcome::InternalError(msg) = result else {
                    panic!("{result:?}")
                };
                assert!(
                    msg.contains(if injected { "post-write" } else { "post-nonce" }),
                    "{msg}"
                );
                assert_eq!((nonce, debit), (1, 0));
            } else if j >= a.r {
                assert_eq!(
                    result,
                    &Outcome::NotExecuted(Reason::PaidRewindLimitReached)
                );
                assert_eq!((nonce, debit), (1, 0));
            } else {
                let Outcome::PaidConsensusError {
                    item_index,
                    actual_fees,
                    ..
                } = result
                else {
                    panic!("expected paid refusal {result:?}")
                };
                assert_eq!(*item_index, Some(fail as u32));
                assert_eq!(nonce, 2);
                let archive = g.raw.transaction.len() as u64 * 6750 + g.declared(v) * 844;
                assert_eq!(actual_fees.archive_fee, archive);
                assert_eq!(actual_fees.storage_fee, 0);
                assert_eq!(debit as u64, actual_fees.processing_fee + archive);
                let fee = if fail > 0 { a.fee } else { 0 };
                assert_eq!(t.surcharges[j], fee);
                assert!(actual_fees.processing_fee >= fee);
                debits += debit as u64;
                charged += fee;
                paid += u16::from(fail > 0);
            }
        }
        assert_eq!(t.paid, paid);
        let expected = if self.success() || a.fail == Some(0) {
            0
        } else if self.role == "full" && self.attempted() == a.c - 1 {
            a.c
        } else {
            self.attempted()
        };
        assert_eq!(t.rewinds.len(), expected);
        assert_eq!(t.grove.len(), expected);
        assert_eq!(t.local as usize, if self.proposer { expected } else { 0 });
        if self.role == "full" && self.attempted() == a.c - 1 {
            assert_eq!(t.outer.iter().filter(|&&b| b).count(), 1);
            assert_eq!(t.outer.last(), Some(&true));
            assert_eq!(t.work[0].start, s.end);
        } else {
            assert!(t.outer.iter().all(|b| !*b));
        }
        debits - charged
    }

    fn run(
        &self,
        a: &Args,
        f: &Fixture,
        v: &PlatformVersion,
        control: bool,
        bare: Option<usize>,
    ) -> (Sample, u64) {
        f.p.drive.cache.data_contracts.clear_block_cache();
        let tx = f.p.drive.grove.start_transaction();
        let s = self.execute(&f.p, &tx, self.plan(a, control, bare), v);
        let debit = if bare.is_none() {
            self.verify(a, &f.p, f.contract, &tx, &s, v)
        } else {
            0
        };
        (s, debit)
    }

    // A separate truncated request replays all earlier writes, compensations and debits.
    // Only the final position is bare. Its writes die with the transaction.
    fn bare(&self, a: &Args, f: &Fixture, v: &PlatformVersion) -> Vec<Sample> {
        (0..self.attempted())
            .map(|j| self.run(a, f, v, false, Some(self.start + j)).0)
            .collect()
    }

    fn pair(&self, a: &Args, f: &Fixture, v: &PlatformVersion, trial: usize, reverse: bool) {
        let mut first = Time::default();
        let mut again = Time::default();
        let mut admissions = vec![];
        for g in &self.targets {
            let checks = fixture::admit(&f.p, &g.raw, v);
            for (check, expected) in checks.iter().zip(&g.checks) {
                assert_eq!((check.1, check.2), (expected.1, expected.2));
            }
            admissions.push(checks.map(|(_, gas, reserve)| (gas, reserve)));
            first += checks[0].0;
            again += checks[1].0;
        }
        let mut controls = vec![];
        let mut negative = vec![];
        let mut measured = None;
        let mut order = ["journal", "control", "negative"];
        if reverse {
            order.reverse();
        }
        for arm in order {
            match arm {
                "journal" => measured = Some(self.run(a, f, v, false, None)),
                "control" if self.success() => controls.push(self.run(a, f, v, true, None).0),
                "control" => controls = self.bare(a, f, v),
                _ if !self.success() => negative = self.bare(a, f, v),
                _ => {}
            }
        }
        let (s, debit) = measured.unwrap();
        if self.success() {
            assert_eq!(s.results, controls[0].results);
            assert_eq!(s.end, controls[0].end);
            assert_eq!(s.trace.work, controls[0].trace.work);
        } else {
            for arm in [&controls, &negative] {
                for (j, b) in arm.iter().enumerate() {
                    assert_eq!(b.trace.work.len(), 1);
                    assert_eq!(b.trace.work[0], s.trace.work[j]);
                    assert_eq!(&b.results[..self.start + j], &s.results[..self.start + j]);
                    assert!(
                        b.trace.rewinds.is_empty()
                            && b.trace.scopes.wall == 0
                            && b.trace.settlement.wall == 0
                    );
                    assert_eq!(b.end, b.trace.work[0].forward);
                }
            }
        }
        for b in controls.iter().chain(&negative) {
            assert_eq!(s.start, b.start);
            assert_eq!(s.proc, b.proc);
        }
        let t = &s.trace;
        // A post-nonce fault computes a surcharge but rolls it back before payment.
        let charged = &t.surcharges[..usize::from(t.paid)];
        let target = self.targets[0];
        let work_hash = |work: &[Work]| {
            blake3::hash(&serde_json::to_vec(work).unwrap())
                .to_hex()
                .to_string()
        };
        println!(
            "{}",
            json!({
                "role":self.role,"trial":trial,"reverse":reverse,"fit":self.fit,
                "trace":compact(&s),"control":controls.iter().map(compact).collect::<Vec<_>>(),
                "negative":negative.iter().map(compact).collect::<Vec<_>>(),
                "target_bytes":target.raw.transaction.len(),"declared":target.declared(v),
                "admission_gas_reserve":admissions,"check_tx_first":first,"check_tx_recheck":again,
                "surcharges":charged,"debit_paid":debit+charged.iter().sum::<u64>(),
                "proc":s.proc,"debit_base":debit,"start":hex::encode(s.start),"end":hex::encode(s.end),
                "work":work_hash(&t.work),"divergence":0,"paid":t.paid,"local":t.local,
                "unpaid":s.results.iter().filter(|o|matches!(o,Outcome::NotExecuted(Reason::PaidRewindLimitReached))).count(),
                "cap":s.results.last()==Some(&Outcome::NotExecuted(Reason::ProposerRewindCapReached)),
            })
        );
    }

    fn validate_kept(&self, a: &Args, f: &Fixture, v: &PlatformVersion) {
        let (s, _) = self.run(a, f, v, false, None);
        let kept = s
            .results
            .iter()
            .take_while(|o| {
                matches!(
                    o,
                    Outcome::SuccessfulExecution { .. } | Outcome::PaidConsensusError { .. }
                )
            })
            .count();
        let mut validator = Request {
            info: self.info,
            role: "kept",
            proposer: !self.proposer,
            filler: self.filler,
            start: self.start,
            targets: self.targets.clone(),
            txs: self.txs[..kept].to_vec(),
            witnesses: self.witnesses[..kept.min(self.witnesses.len())].to_vec(),
            fit: Value::Null,
        };
        validator.targets.truncate(kept.saturating_sub(self.start));
        f.p.drive.cache.data_contracts.clear_block_cache();
        let tx = f.p.drive.grove.start_transaction();
        let other = validator.execute(&f.p, &tx, validator.plan(a, false, None), v);
        assert_eq!(other.results, s.results[..kept]);
        assert_eq!(other.end, s.end);
    }
}

fn compact(s: &Sample) -> Value {
    let t = &s.trace;
    json!({"items":t.items,"scopes":t.scopes,"rewinds":t.rewinds,"grove":t.grove,
        "outer":t.outer,"settlement":t.settlement,"filler":t.filler,"suffix":t.suffix,
        "request":s.total,"usage":s.usage})
}

pub(super) fn run(a: &Args, f: &Fixture, v: &PlatformVersion) {
    let mut roles = vec![];
    if a.success {
        roles.extend(["A", "B"]);
    }
    if a.fail == Some(0) {
        roles.extend(["first", "firstP"]);
    } else if a.fail.is_some() {
        roles.extend(["R", "R+1", "ordinary", "full"]);
    }
    let mut requests: Vec<_> = roles
        .into_iter()
        .map(|role| Request::new(a, f, role))
        .collect();
    for request in &requests {
        request.validate_kept(a, f, v);
    }
    if a.fail.is_some_and(|i| i > 0) {
        Request::new(a, f, "repeat").validate_kept(a, f, v);
    }
    let mut rng = StdRng::seed_from_u64(a.seed);
    let mut order: Vec<_> = (0..a.trials).map(|i| i % 2 == 1).collect();
    order.shuffle(&mut rng);
    for i in 0..a.trials + 5 {
        requests.shuffle(&mut rng);
        for r in &requests {
            r.pair(a, f, v, i, if i < 5 { i % 2 == 0 } else { order[i - 5] });
        }
    }
}
