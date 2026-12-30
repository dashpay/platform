//! Drive-level tests of the public read of the open offers of a contract's fee shares for sale,
//! paged, with its proof, and of one seller's offer read through a page of one.

use crate::drive::contract::fee_pots::types::{
    ContractFeeShareHoldersQuery, ContractFeeShareOffer, ContractFeeShareOffersQuery,
    ContractFeeShareSellerOffer,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::util::batch::drive_op_batch::ContractFeePotOperationType;
use crate::util::batch::DriveOperation;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::balances::credits::Credits;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::PlatformVersion;

fn latest() -> &'static PlatformVersion {
    PlatformVersion::latest()
}

fn id(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

/// The fixture contract owned by `owner`, declaring one share for each of `holders`, or no fee
/// shares when there is none.
fn contract(owner: u8, holders: &[u8], platform_version: &PlatformVersion) -> DataContract {
    let mut contract =
        get_data_contract_fixture(Some(id(owner)), 0, platform_version.protocol_version)
            .data_contract_owned();
    if !holders.is_empty() {
        let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
            total: holders.len() as u32 * 1_000,
            locked_until: None,
            allocations: holders
                .iter()
                .map(|identity| ContractFeeShareAllocation {
                    identity: id(*identity),
                    shares: 1_000,
                    release: None,
                })
                .collect(),
        });
        contract.set_config(contract.config().clone().with_fee_shares(Some(fee_shares)));
    }
    contract
}

fn drive_with(contracts: &[&DataContract], platform_version: &PlatformVersion) -> Drive {
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    for contract in contracts {
        drive
            .apply_contract(
                contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("expected to apply the contract");
    }
    drive
}

fn run(drive: &Drive, operation: ContractFeePotOperationType, version: &PlatformVersion) {
    drive
        .apply_drive_operations(
            vec![DriveOperation::ContractFeePotOperation(operation)],
            true,
            &BlockInfo::default(),
            None,
            version,
        )
        .expect("expected to apply the operation");
}

fn offer(shares: u32, price_per_share: Credits) -> ContractFeeShareOffer {
    ContractFeeShareOffer {
        shares,
        price_per_share,
    }
}

fn set_offer(
    drive: &Drive,
    contract: &DataContract,
    seller: u8,
    offer: ContractFeeShareOffer,
    version: &PlatformVersion,
) {
    run(
        drive,
        ContractFeePotOperationType::SetFeeShareOffer {
            contract_id: contract.id(),
            seller_id: id(seller),
            offer,
        },
        version,
    );
}

fn remove_offer(drive: &Drive, contract: &DataContract, seller: u8, version: &PlatformVersion) {
    run(
        drive,
        ContractFeePotOperationType::RemoveFeeShareOffer {
            contract_id: contract.id(),
            seller_id: id(seller),
        },
        version,
    );
}

fn root_hash(drive: &Drive, platform_version: &PlatformVersion) -> [u8; 32] {
    drive
        .grove
        .root_hash(None, &platform_version.drive.grove_version)
        .unwrap()
        .expect("expected the root hash")
}

fn page(start_after: Option<Identifier>, limit: u16) -> ContractFeeShareOffersQuery {
    ContractFeeShareOffersQuery { start_after, limit }
}

/// One proved page of offers, checked to be of the drive's root hash and to be what the
/// unproved read gives.
fn offers_of(
    drive: &Drive,
    contract_id: Identifier,
    query: &ContractFeeShareOffersQuery,
    platform_version: &PlatformVersion,
) -> Vec<ContractFeeShareSellerOffer> {
    let proof = drive
        .prove_contract_fee_share_offers(contract_id, query, None, platform_version)
        .expect("expected to prove the page");
    let (proved_root_hash, offers) =
        Drive::verify_contract_fee_share_offers(&proof, contract_id, query, platform_version)
            .expect("expected the proof to verify");
    assert_eq!(proved_root_hash, root_hash(drive, platform_version));
    assert_eq!(
        offers,
        drive
            .fetch_contract_fee_share_offers(contract_id, query, None, platform_version)
            .expect("expected to read the page")
    );
    offers
}

/// The sellers of the test contract, declared out of id order, each offering its own number of
/// shares at its own price. The prices fall as the ids rise, so a page in price order would be
/// the reverse of a page in seller order.
const SELLERS: [u8; 7] = [9, 3, 200, 41, 7, 120, 66];

fn offer_of(seller: u8) -> ContractFeeShareOffer {
    offer(u32::from(seller), 1_000_000 - Credits::from(seller))
}

fn drive_with_offers(version: &PlatformVersion) -> (Drive, DataContract) {
    let contract = contract(0x40, &SELLERS, version);
    // A neighbour whose offers must not leak into the pages.
    let neighbour = self::contract(0x50, &[1, 255], version);
    let drive = drive_with(&[&contract, &neighbour], version);
    for seller in SELLERS {
        set_offer(&drive, &contract, seller, offer_of(seller), version);
    }
    for seller in [1, 255] {
        set_offer(&drive, &neighbour, seller, offer(1, 1), version);
    }
    (drive, contract)
}

#[test]
fn should_find_every_offer_once_over_pages_of_any_size_in_seller_order() {
    let version = latest();
    let (drive, contract) = drive_with_offers(version);

    let mut sellers = SELLERS;
    sellers.sort_unstable();
    let expected: Vec<ContractFeeShareSellerOffer> = sellers
        .into_iter()
        .map(|seller| ContractFeeShareSellerOffer {
            seller_id: id(seller),
            offer: offer_of(seller),
        })
        .collect();

    for limit in [1u16, 2, 3, 6, 7, 8, 100] {
        let mut found = vec![];
        let mut query = page(None, limit);
        loop {
            let offers = offers_of(&drive, contract.id(), &query, version);
            assert!(offers.len() <= usize::from(limit));
            let last = offers.last().map(|entry| entry.seller_id);
            let was_last = offers.len() < usize::from(limit);
            found.extend(offers);
            if was_last {
                break;
            }
            query.start_after = last;
        }
        assert_eq!(found, expected, "pages of {limit}");
    }

    // The order is the sellers', not the prices': the cheapest offer is the last one.
    let cheapest = expected
        .iter()
        .min_by_key(|entry| entry.offer.price_per_share)
        .expect("expected an offer");
    assert_eq!(expected.last(), Some(cheapest));

    // The cursor need not be a seller, and nothing follows the last one.
    let after = |start_after| {
        offers_of(
            &drive,
            contract.id(),
            &page(Some(id(start_after)), 100),
            version,
        )
        .len()
    };
    assert_eq!((after(8), after(9), after(199), after(200)), (5, 4, 1, 0));
}

#[test]
fn should_prove_an_empty_page_where_there_are_no_offers() {
    let version = latest();
    let without_fee_shares = contract(0x40, &[], version);
    let without_offers = contract(0x50, &[1, 2], version);
    let drive = drive_with(&[&without_fee_shares, &without_offers], version);

    // A contract that declares no fee shares, and one that declares them and has no offer.
    let queries = [page(None, 100), page(None, 1), page(Some(id(3)), 5)];
    for contract_id in [without_fee_shares.id(), without_offers.id()] {
        for query in &queries {
            let offers = offers_of(&drive, contract_id, query, version);
            assert!(offers.is_empty(), "{contract_id}: {offers:?}");
        }
    }

    // The proof does not tell a contract that does not exist from one without fee shares: the
    // node refuses the query for one before it proves anything.
    for query in &queries {
        let proof = drive
            .prove_contract_fee_share_offers(id(0x77), query, None, version)
            .expect("expected to prove the page");
        let (proved_root_hash, offers) =
            Drive::verify_contract_fee_share_offers(&proof, id(0x77), query, version)
                .expect("expected the proof to verify");
        assert_eq!(proved_root_hash, root_hash(&drive, version));
        assert!(offers.is_empty(), "{offers:?}");
    }
}

#[test]
fn should_follow_an_offer_that_is_replaced_and_removed() {
    let version = latest();
    let contract = contract(0x40, &[5, 6], version);
    let drive = drive_with(&[&contract], version);
    let all = page(None, 100);

    set_offer(&drive, &contract, 6, offer(10, 7), version);
    assert_eq!(
        offers_of(&drive, contract.id(), &all, version),
        [ContractFeeShareSellerOffer {
            seller_id: id(6),
            offer: offer(10, 7),
        }]
    );

    set_offer(&drive, &contract, 6, offer(3, Credits::MAX), version);
    set_offer(&drive, &contract, 5, offer(u32::MAX, 1), version);
    assert_eq!(
        offers_of(&drive, contract.id(), &all, version),
        [
            ContractFeeShareSellerOffer {
                seller_id: id(5),
                offer: offer(u32::MAX, 1),
            },
            ContractFeeShareSellerOffer {
                seller_id: id(6),
                offer: offer(3, Credits::MAX),
            },
        ]
    );

    remove_offer(&drive, &contract, 5, version);
    remove_offer(&drive, &contract, 6, version);
    assert!(offers_of(&drive, contract.id(), &all, version).is_empty());
}

/// One seller's offer needs no query of its own: the page of one that starts right before the
/// seller proves the offer, or that the seller has none.
#[test]
fn should_read_one_sellers_offer_or_its_absence_through_a_page_of_one() {
    let version = latest();
    let (drive, contract) = drive_with_offers(version);
    let offer_of_seller = |seller_id: Identifier| {
        let query = ContractFeeShareOffersQuery::of_seller(seller_id);
        assert_eq!(query.limit, 1);
        offers_of(&drive, contract.id(), &query, version)
            .into_iter()
            .find(|entry| entry.seller_id == seller_id)
            .map(|entry| entry.offer)
    };

    for seller in SELLERS {
        assert_eq!(offer_of_seller(id(seller)), Some(offer_of(seller)));
    }
    // An identity between two sellers, one before the first and one after the last have none:
    // the page then starts with a later seller, or is empty.
    for seller in [0, 1, 8, 10, 199, 201, 255] {
        assert_eq!(offer_of_seller(id(seller)), None, "identity {seller}");
    }
    // The first identifier there is has no identifier before it: the page starts at the top.
    assert_eq!(
        ContractFeeShareOffersQuery::of_seller(id(0)).start_after,
        None
    );

    // A seller that withdrew is read as having none.
    remove_offer(&drive, &contract, 41, version);
    assert_eq!(offer_of_seller(id(41)), None);
}

#[test]
fn should_refuse_the_proof_of_another_contract() {
    let version = latest();
    let contract = contract(0x40, &[0x41, 0x42], version);
    let other = self::contract(0x50, &[0x41], version);
    let drive = drive_with(&[&contract, &other], version);
    set_offer(&drive, &contract, 0x41, offer(5, 9), version);
    set_offer(&drive, &other, 0x41, offer(1, 1), version);

    let query = page(None, 1);
    let proof = drive
        .prove_contract_fee_share_offers(contract.id(), &query, None, version)
        .expect("expected to prove the page");
    let result = Drive::verify_contract_fee_share_offers(&proof, other.id(), &query, version);
    assert!(result.is_err(), "{result:?}");

    // The proof of the holders of the same contract is not one of its offers.
    let holders = ContractFeeShareHoldersQuery {
        start_after: None,
        limit: 1,
    };
    let proof = drive
        .prove_contract_fee_share_holders(contract.id(), &holders, None, version)
        .expect("expected to prove the holders");
    let result = Drive::verify_contract_fee_share_offers(&proof, contract.id(), &query, version);
    assert!(result.is_err(), "{result:?}");
}

/// A page is complete: the proof of another page either is refused or, when it happens to cover
/// the page asked for, gives exactly that page. It never gives a page with an offer left out.
#[test]
fn should_refuse_the_proof_of_another_page_that_does_not_cover_the_page_asked_for() {
    let version = latest();
    let sellers: Vec<u8> = (1..=9).collect();
    let contract = contract(0x40, &sellers, version);
    let drive = drive_with(&[&contract], version);
    for seller in &sellers {
        set_offer(&drive, &contract, *seller, offer(1, 1), version);
    }
    let state_root_hash = root_hash(&drive, version);
    let verify = |proved: &ContractFeeShareOffersQuery, asked: &ContractFeeShareOffersQuery| {
        let proof = drive
            .prove_contract_fee_share_offers(contract.id(), proved, None, version)
            .expect("expected to prove the page");
        Drive::verify_contract_fee_share_offers(&proof, contract.id(), asked, version)
    };

    for (proved, asked) in [
        (page(None, 2), page(None, 5)),
        (page(None, 5), page(None, 100)),
        (page(Some(id(2)), 2), page(None, 2)),
        (page(Some(id(4)), 100), page(None, 100)),
        (page(Some(id(4)), 2), page(Some(id(4)), 100)),
        (page(Some(id(4)), 100), page(Some(id(2)), 100)),
        (page(Some(id(9)), 1), page(None, 1)),
    ] {
        let result = verify(&proved, &asked);
        assert!(
            result.is_err(),
            "the proof of {proved:?} for {asked:?}: {result:?}"
        );
    }

    let cursors = [None, Some(id(2)), Some(id(4)), Some(id(9))];
    let pages: Vec<_> = cursors
        .into_iter()
        .flat_map(|cursor| [1, 2, 5, 100].map(|limit| page(cursor, limit)))
        .collect();
    for asked in &pages {
        let genuine = offers_of(&drive, contract.id(), asked, version);
        for proved in &pages {
            match verify(proved, asked) {
                Ok(answer) => assert_eq!(
                    answer,
                    (state_root_hash, genuine.clone()),
                    "the proof of {proved:?} for {asked:?}"
                ),
                Err(_) => assert_ne!(proved, asked),
            }
        }
    }
}

#[test]
fn should_refuse_a_tampered_proof() {
    let version = latest();
    let (drive, contract) = drive_with_offers(version);
    let state_root_hash = root_hash(&drive, version);

    // Whatever one byte becomes, no other page is of the state's root hash, which is what a
    // quorum signed.
    let query = page(None, 100);
    let genuine = offers_of(&drive, contract.id(), &query, version);
    let proof = drive
        .prove_contract_fee_share_offers(contract.id(), &query, None, version)
        .expect("expected to prove the page");
    for index in 0..proof.len() {
        let mut tampered = proof.clone();
        tampered[index] ^= 0x01;
        if let Ok((proved_root_hash, offers)) =
            Drive::verify_contract_fee_share_offers(&tampered, contract.id(), &query, version)
        {
            assert!(
                proved_root_hash != state_root_hash || offers == genuine,
                "byte {index} changed the page under the same root hash"
            );
        }
    }
}

#[test]
fn should_refuse_a_page_out_of_bounds_alike_when_reading_proving_and_verifying() {
    let version = latest();
    let contract = contract(0x40, &[0x41], version);
    let drive = drive_with(&[&contract], version);
    let most = version.drive_abci.query.max_returned_elements;
    let good_proof = drive
        .prove_contract_fee_share_offers(contract.id(), &page(None, most), None, version)
        .expect("expected the largest page to be proved");

    for limit in [0, most + 1, u16::MAX] {
        let query = page(None, limit);
        let refusals = [
            drive
                .fetch_contract_fee_share_offers(contract.id(), &query, None, version)
                .map(|_| ()),
            drive
                .prove_contract_fee_share_offers(contract.id(), &query, None, version)
                .map(|_| ()),
            Drive::verify_contract_fee_share_offers(&good_proof, contract.id(), &query, version)
                .map(|_| ()),
        ];
        for refusal in refusals {
            assert!(
                matches!(
                    &refusal,
                    Err(Error::Query(QuerySyntaxError::InvalidLimit(message)))
                        if message.contains("offers limit must be between 1 and")
                ),
                "{refusal:?}"
            );
        }
    }
}

/// The verifier refuses a V0 proof envelope itself: a caller that reaches it without the SDK's
/// own check is still protected.
#[test]
fn should_refuse_a_v0_proof_envelope() {
    let version = latest();
    let v0_envelope =
        bincode::encode_to_vec(0u32, PLATFORM_BINCODE_CONFIG).expect("expected to encode");
    let result =
        Drive::verify_contract_fee_share_offers(&v0_envelope, id(1), &page(None, 1), version);
    assert!(
        matches!(
            result,
            Err(Error::Proof(
                ProofError::UnsupportedGroveDBProofEnvelopeVersion { version: 0, .. }
            ))
        ),
        "{result:?}"
    );
    // Bytes that are no envelope at all are refused as such, before GroveDB reads them.
    let result = Drive::verify_contract_fee_share_offers(&[], id(1), &page(None, 1), version);
    assert!(
        matches!(
            result,
            Err(Error::Proof(ProofError::InvalidGroveDBProofEnvelope { .. }))
        ),
        "{result:?}"
    );
}

#[test]
fn should_refuse_the_query_before_protocol_version_16() {
    let version = PlatformVersion::get(15).expect("expected protocol version 15");
    let drive = setup_drive_with_initial_state_structure(Some(version));
    let query = page(None, 1);
    let results = [
        drive
            .prove_contract_fee_share_offers(id(1), &query, None, version)
            .map(|_| ()),
        drive
            .fetch_contract_fee_share_offers(id(1), &query, None, version)
            .map(|_| ()),
        Drive::verify_contract_fee_share_offers(&[], id(1), &query, version).map(|_| ()),
    ];
    for result in results {
        assert!(
            matches!(
                result,
                Err(Error::Drive(DriveError::VersionNotActive { .. }))
            ),
            "{result:?}"
        );
    }
}

#[test]
fn should_report_a_generation_of_the_query_it_does_not_know() {
    let mut version = latest().clone();
    let drive = setup_drive_with_initial_state_structure(Some(latest()));
    let methods = &mut version.drive.methods.contract.fee_shares;
    methods.prove_contract_fee_share_offers = Some(1);
    methods.fetch_contract_fee_share_offers = Some(1);
    version
        .drive
        .methods
        .verify
        .contract_moderation
        .verify_contract_fee_share_offers = Some(1);

    let query = page(None, 1);
    let results = [
        drive
            .prove_contract_fee_share_offers(id(1), &query, None, &version)
            .map(|_| ()),
        drive
            .fetch_contract_fee_share_offers(id(1), &query, None, &version)
            .map(|_| ()),
        Drive::verify_contract_fee_share_offers(&[], id(1), &query, &version).map(|_| ()),
    ];
    for result in results {
        assert!(
            matches!(
                result,
                Err(Error::Drive(DriveError::UnknownVersionMismatch {
                    received: 1,
                    ..
                }))
            ),
            "{result:?}"
        );
    }
}
