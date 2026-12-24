//! What a quorum's signatures cost in processor time.
use platform_consensus::{Bls, QuorumKey, SignatureScheme};
use std::time::Duration;

fn cpu() -> Duration {
    let stat = std::fs::read_to_string("/proc/self/schedstat").unwrap_or_default();
    Duration::from_nanos(
        stat.split(' ')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0),
    )
}

fn measure(name: &str, times: u32, mut work: impl FnMut()) {
    let start = cpu();
    (0..times).for_each(|_| work());
    println!(
        "{name}: {:.2} ms",
        (cpu() - start).as_secs_f64() * 1000.0 / f64::from(times)
    );
}

fn main() {
    let members: Vec<[u8; 32]> = (0..100u8).map(|index| [index + 1; 32]).collect();
    let (_, keys) = QuorumKey::split(&[7; 32], 67, &members).expect("a quorum");
    let hash = [9; 32];
    let signed: Vec<_> = keys
        .iter()
        .map(|key| (key.public_key(), key.sign(&hash)))
        .collect();
    let slices: Vec<(&[u8], &[u8])> = signed.iter().map(|(k, s)| (&k[..], &s[..])).collect();
    let shares: Vec<_> = members
        .iter()
        .zip(&signed)
        .take(67)
        .map(|(m, (_, s))| (*m, *s))
        .collect();
    measure("sign", 100, || {
        keys[0].sign(&hash);
    });
    measure("verify 1", 100, || {
        assert!(Bls.verify(slices[0].0, &hash, slices[0].1))
    });
    measure("verify 8 together", 30, || {
        assert!(Bls.verify_each(&hash, &slices[..8]).iter().all(|ok| *ok))
    });
    measure("verify 67 together", 20, || {
        assert!(Bls.verify_each(&hash, &slices[..67]).iter().all(|ok| *ok))
    });
    measure("recover from 67", 20, || {
        Bls.recover_signature(&shares).expect("a signature");
    });
}
