use super::super::{
    get_verifying_key, reconstruct_bundle, verify_bundle, FLAGS_SPENDS_AND_OUTPUTS,
};
use super::*;
use grovedb_commitment_tree::{redpallas, Proof};
use nonempty::NonEmpty;
use orchard::{builder::SpendInfo, bundle::EffectsOnly, circuit::Circuit};

// Transactional builders pad to two actions. Take one complete spend/output pair from
// a PCZT containing two equally valued pairs, then prove and sign just that instance.
fn one_action() -> Signed {
    let mut rng = StdRng::seed_from_u64(1);
    let sk = SpendingKey::from_bytes([7; 32]).unwrap();
    let fvk = FullViewingKey::from(&sk);
    let ask = SpendAuthorizingKey::from(&sk);
    let fee = compute_minimum_shielded_fee(1, PlatformVersion::latest()).unwrap();
    let (anchor, spends) = notes(&fvk, 2, 1);
    let mut builder = Builder::<DashMemo>::new(BundleType::DEFAULT, anchor);
    for spend in spends {
        builder
            .add_spend(fvk.clone(), spend.note, spend.merkle_path)
            .unwrap();
        builder
            .add_output(
                None,
                fvk.address_at(0u32, Scope::External),
                NoteValue::from_raw(NOTE_VALUE - fee),
                [0; 36],
            )
            .unwrap();
    }
    let (pczt, _) = builder.build_for_pczt(&mut rng).unwrap();
    let action = &pczt.actions()[0];
    let input = action.spend();
    let output = action.output();
    let old = Note::from_parts(
        input.recipient().unwrap(),
        input.value().unwrap(),
        input.rho().unwrap(),
        input.rseed().unwrap(),
    )
    .unwrap();
    let new = Note::from_parts(
        output.recipient().unwrap(),
        output.value().unwrap(),
        Rho::from_bytes(&input.nullifier().to_bytes()).unwrap(),
        output.rseed().unwrap(),
    )
    .unwrap();
    let spend = SpendInfo::new(fvk, old, input.witness().clone().unwrap()).unwrap();
    let alpha = input.alpha().unwrap();
    let rcv = action.rcv().clone().unwrap();
    let binding = redpallas::SigningKey::<redpallas::Binding>::try_from(rcv.to_bytes()).unwrap();
    let circuit = Circuit::from_action_context(spend, new, alpha, rcv).unwrap();
    let effects = pczt.extract_effects::<i64>().unwrap().unwrap();
    let single = Bundle::from_parts(
        NonEmpty::new(effects.actions()[0].clone()),
        *effects.flags(),
        fee as i64,
        anchor,
        EffectsOnly,
    );
    let sighash = compute_platform_sighash(&single.commitment().into(), &[]);
    let instance = single.actions()[0].to_instance(*single.flags(), anchor);
    let proof = Proof::create(get_proving_key(), &[circuit], &[instance], &mut rng).unwrap();
    single.map_authorization(
        &mut rng,
        |rng, _, _| ask.randomize(&alpha).sign(rng, &sighash),
        |rng, _| Authorized::from_parts(proof, binding.sign(rng, &sighash)),
    )
}

fn measure(bundle: Signed, n: usize, case: &str) {
    assert_eq!(bundle.actions().len(), n);
    let sighash = compute_platform_sighash(&bundle.commitment().into(), &[]);
    let instances: Vec<_> = bundle
        .actions()
        .iter()
        .map(|a| a.to_instance(*bundle.flags(), *bundle.anchor()))
        .collect();
    let auth = bundle.authorization();
    assert_eq!(
        auth.proof().verify(get_verifying_key(), &instances).is_ok(),
        case != "proof"
    );
    assert_eq!(
        bundle
            .binding_validating_key()
            .verify(&sighash, auth.binding_signature())
            .is_ok(),
        case != "binding"
    );
    for (i, action) in bundle.actions().iter().enumerate() {
        assert_eq!(
            action.rk().verify(&sighash, action.authorization()).is_ok(),
            i != 0 || case != "spend"
        );
    }
    if matches!(case, "valid" | "proof") {
        let samples = sample(
            || auth.proof().verify(get_verifying_key(), &instances).is_ok(),
            case == "valid",
        );
        report(json!({"path":"halo2","actions":n,"case":case}), &samples);
    }
    let samples = sample(|| verify_bundle(&bundle, &sighash).is_ok(), case == "valid");
    report(json!({"path":"batch","actions":n,"case":case}), &samples);
}

#[test]
#[ignore = "release benchmark"]
fn should_measure_bundles_and_check_tx() {
    if cfg!(debug_assertions) {
        panic!("run with --release");
    }
    warmup_shielded_verifying_key();
    measure(one_action(), 1, "valid");
    for n in [2, 4, 8, 16] {
        let tx = prove_transfer(n, n as u64);
        let cases: &[&str] = if matches!(n, 2 | 16) {
            &["valid", "proof", "spend", "binding"]
        } else {
            &["valid"]
        };
        for &case in cases {
            let mut t = tx.clone();
            match case {
                "valid" => (),
                "proof" => corrupt(&mut t.proof),
                "spend" => corrupt(&mut t.actions[0].spend_auth_sig),
                "binding" => corrupt(&mut t.binding_signature),
                _ => unreachable!(),
            }
            let bundle = reconstruct_bundle(
                &t.actions,
                FLAGS_SPENDS_AND_OUTPUTS,
                t.value_balance as i64,
                &t.anchor,
                &t.proof,
                &t.binding_signature,
            )
            .unwrap();
            measure(bundle, n, case);
        }
        if n == 16 {
            admission::measure(tx);
        }
    }
}
