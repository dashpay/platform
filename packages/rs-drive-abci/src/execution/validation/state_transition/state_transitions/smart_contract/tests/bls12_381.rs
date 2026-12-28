//! Operations on BLS12-381 a contract has the host do, and what they cost.

use super::*;
use dpp::smart_contract::abi::host::{Bls12381Operation, G1Point, G2Point, HashFunction};
use dpp::util::bls12_381::hash_to_g2;

const DOMAIN: &[u8] = b"BLS_SIG_BLS12381G2_XMD:SHA-256_SSWU_RO_POP_";
/// The generator of G1, which is the public key of the secret key one.
const GENERATOR: &str = concat!(
    "97f1d3a73197d7942695638c4fa9ac0fc3688c4f9774b905a14e3a3f171bac58",
    "6c55e83ff97a1aeffb3af00adb22c6bb"
);

pub(super) fn generator() -> G1Point {
    let bytes = hex::decode(GENERATOR).expect("expected hex");
    bytes.try_into().expect("expected a point")
}

fn negated(mut point: G1Point) -> G1Point {
    point[0] ^= 0x20;
    point
}

pub(super) fn hashed(message: &[u8]) -> G2Point {
    hash_to_g2(message, DOMAIN).expect("expected a point")
}

fn sum(points: Vec<G1Point>) -> HostRequest {
    HostRequest::Bls12381(Bls12381Operation::SumG1 { points })
}

fn check(pairs: Vec<(G1Point, G2Point)>) -> HostRequest {
    HostRequest::Bls12381(Bls12381Operation::CheckPairing { pairs })
}

fn hash(message: &[u8], domain: &[u8]) -> HostRequest {
    HostRequest::Bls12381(Bls12381Operation::HashToG2 {
        message: message.to_vec(),
        domain: domain.to_vec(),
    })
}

#[tokio::test]
async fn should_check_a_signature() {
    let world = World::new().await;
    // The signature of the secret key one is the hash itself.
    let signature = hashed(b"block");
    let HostResponse::Point(message) = world.ask(hash(b"block", DOMAIN)).await else {
        panic!("expected a point");
    };
    assert_eq!(message, signature);
    for (message, valid) in [(b"block", true), (b"other", false)] {
        let pairs = vec![
            (negated(generator()), signature),
            (generator(), hashed(message)),
        ];
        assert_eq!(world.ask(check(pairs)).await, HostResponse::Flag(valid));
    }

    let two = world.ask(sum(vec![generator(); 2])).await;
    let three = world.ask(sum(vec![generator(); 3])).await;
    let (HostResponse::Point(two), HostResponse::Point(three)) = (two, three) else {
        panic!("expected points");
    };
    let two: G1Point = two.try_into().expect("expected a point of G1");
    let again = world.ask(sum(vec![two, generator()])).await;
    assert_eq!(again, HostResponse::Point(three));
}

#[tokio::test]
async fn should_refuse_what_is_no_point() {
    let world = World::new().await;
    for request in [
        sum(vec![]),
        sum(vec![generator(), [0xff; 48]]),
        check(vec![(generator(), [0; 96])]),
    ] {
        assert_eq!(
            world.refused(request).await,
            ContractRequestRefusal::InvalidPoint
        );
    }
    assert!(matches!(
        world.ask(hash(b"", &[7; 255])).await,
        HostResponse::Point(point) if point.len() == 96
    ));
    assert_eq!(
        world.refused(hash(b"", &[7; 256])).await,
        ContractRequestRefusal::TooLong
    );
}

#[tokio::test]
async fn should_charge_for_every_point_and_pairing() {
    let world = World::new().await;
    let prices = PlatformVersion::latest()
        .fee_version
        .smart_contract
        .bls12_381;
    let fee = |call: CallResult| {
        assert_success(&call.result);
        call.receipt.expect("expected a receipt").v0().fee
    };
    // The first call of an identity stores more than the next ones.
    assert_success(&world.call(run(&[])).await.result);
    let nothing = fee(world.call(run(&[])).await);
    let hashed_one = fee(world.call(run(&[Step::Ask(hash(b"block", DOMAIN))])).await);
    assert!(hashed_one - nothing >= prices.hash_to_g2);
    let no_pairs = fee(world.call(run(&[Step::Ask(check(vec![]))])).await);
    assert!(no_pairs - nothing >= prices.pairing_product);

    let few = fee(world
        .call(run(&[Step::Ask(sum(vec![generator(); 2]))]))
        .await);
    let many = fee(world
        .call(run(&[Step::Ask(sum(vec![generator(); 102]))]))
        .await);
    assert!(many - few >= 100 * prices.g1_point);

    let pair = (generator(), hashed(b"block"));
    let one = fee(world.call(run(&[Step::Ask(check(vec![pair]))])).await);
    let five = fee(world.call(run(&[Step::Ask(check(vec![pair; 5]))])).await);
    assert!(five - one >= 4 * (prices.g1_point + prices.g2_point + prices.pairing));
}

/// All points are charged before the first is looked at, so a call cannot have the host work for
/// nothing.
#[tokio::test]
async fn should_charge_for_points_that_are_not_valid() {
    let world = World::new().await;
    let no_points = vec![[0xff; 48]; 2_000];
    let fees = &PlatformVersion::latest().fee_version.smart_contract;
    let price_of_the_points = 2_000 * fees.bls12_381.g1_point;
    let before = world.balance(&world.user);
    let call = world.call(run(&[Step::Ask(sum(no_points))])).await;
    assert_eq!(
        call.failure(),
        ContractCallFailure::Request {
            refusal: ContractRequestRefusal::InvalidPoint
        }
    );
    assert!(before - world.balance(&world.user) >= price_of_the_points);
}

/// A request that is refused for its price was not computed, so it takes nothing from the block.
#[tokio::test]
async fn should_leave_the_block_to_others_when_a_call_cannot_pay_for_the_curve() {
    let world = World::new().await;
    let pairs = vec![(generator(), hashed(b"block")); 300];
    let as_long = HostRequest::Hash {
        function: HashFunction::Blake3,
        data: vec![1; 300 * (48 + 96)],
    };
    world
        .assert_leaves_room(&Step::Ask(check(pairs)), &Step::Ask(as_long))
        .await;
}
