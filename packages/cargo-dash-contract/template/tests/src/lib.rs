//! Run these with `cargo dash-contract test`, which builds the contract first.

#![cfg(test)]

use dash_contract_test::{arguments, package, Compiled, MemoryHost};

/// Fast, as the functions run as ordinary Rust code.
#[test]
fn should_count_the_calls() {
    let mut host = MemoryHost::for_package(package());
    for calls in 1..=3 {
        assert_eq!(host.serve(|ctx| counter::add(ctx)), Ok(calls));
    }
    assert_eq!(host.serve(|ctx| counter::get(ctx)), Ok(3));
}

/// Runs what is deployed in the engine of the network.
#[test]
fn should_count_the_calls_of_the_built_module() {
    let contract = Compiled::new(package());
    let mut host = MemoryHost::for_package(package());
    for calls in 1..=3u32 {
        let answer = contract
            .call::<u32>(&mut host, "count.add", arguments![])
            .expect("expected the count");
        assert_eq!(answer.value, calls);
    }
}
