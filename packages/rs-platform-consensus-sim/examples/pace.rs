//! Measures, in simulated time, how fast the engine's own code decides blocks between nodes at given
//! places: `pace GEO_JSON NODES HEIGHTS SEED [INTERVAL]`. Nothing takes processor time in it.
use platform_consensus_sim::cluster::{Cluster, Settings};
use serde_json::Value;

fn kilometres(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (a, b) = (
        (a.0.to_radians(), a.1.to_radians()),
        (b.0.to_radians(), b.1.to_radians()),
    );
    let h = ((b.0 - a.0) / 2.0).sin().powi(2)
        + a.0.cos() * b.0.cos() * ((b.1 - a.1) / 2.0).sin().powi(2);
    12742.0 * h.sqrt().asin()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let (nodes, heights, seed) = (
        arguments[1].parse::<usize>()?,
        arguments[2].parse()?,
        arguments[3].parse::<u64>()?,
    );
    let places: Value = serde_json::from_str(&std::fs::read_to_string(&arguments[0])?)?;
    let places: Vec<_> = places
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|place| Some((place["lat"].as_f64()?, place["lon"].as_f64()?)))
        .collect();
    let mut draw = seed;
    let chosen: Vec<_> = (0..nodes)
        .map(|_| {
            draw = draw
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            places[(draw >> 33) as usize % places.len()]
        })
        .collect();
    let latency: Vec<Vec<i64>> = chosen
        .iter()
        .map(|a| {
            chosen
                .iter()
                .map(|b| ((1.5 + 1.7 * kilometres(*a, *b) / 100.0) / 2.0 * 1000.0) as i64)
                .collect()
        })
        .collect();
    let mut one_way: Vec<_> = latency.iter().flatten().copied().collect();
    one_way.sort_unstable();
    let cluster = Cluster::new(Settings {
        seed,
        validators: nodes,
        others: 0,
        byzantine: 0,
        crashes: false,
        lost_logs: false,
        partitions: false,
        quiet: false,
        interval: arguments
            .get(4)
            .map_or(Ok(0), |interval| interval.parse())?,
        real_signatures: false,
        initial_height: 1,
        seconds: 0,
    })?;
    let pace = cluster.measure(latency, heights)?;
    let mut waits: Vec<_> = pace
        .decided
        .windows(2)
        .skip(2)
        .map(|pair| pair[1] - pair[0])
        .collect();
    waits.sort_by(f64::total_cmp);
    let per = |count: u64| count as f64 / heights as f64 / nodes as f64;
    println!("{nodes} nodes, one-way p50 {:.1} ms, p90 {:.1} ms: interval p50 {:.0} ms, max {:.0} ms; messages per node and height: {:?}",
        one_way[one_way.len() / 2] as f64 / 1000.0, one_way[one_way.len() * 9 / 10] as f64 / 1000.0,
        waits[waits.len() / 2], waits[waits.len() - 1],
        pace.messages.iter().map(|(kind, count)| (*kind, per(*count).round())).collect::<Vec<_>>());
    Ok(())
}
