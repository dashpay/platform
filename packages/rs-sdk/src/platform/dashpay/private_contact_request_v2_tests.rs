use super::*;
use crate::platform::private_document_exchange::{ExchangeEntryMatch, ExchangeEntryOutcome};
use crate::platform::private_document_seal::PrivateDocumentSealError;
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::SeedableRng;
use dpp::data_contract::document_type::encode_private_document_payload;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};

const SHARED_SECRET: [u8; 32] = [0x5E; 32];
/// The key exchange contract's bucket of the test's exchange.
const EXCHANGE_BUCKET: u8 = 0x6C;

fn dashpay() -> DataContract {
    load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest())
        .expect("DashPay v4")
}

fn alice() -> Identifier {
    Identifier::new([0xA1; 32])
}

fn bob() -> Identifier {
    Identifier::new([0xB0; 32])
}

/// The largest request the type takes: every field present, each at its longest.
fn largest_request() -> PrivateContactRequestV2 {
    PrivateContactRequestV2 {
        account_reference: u32::MAX,
        address_roots: std::array::from_fn(|index| [index as u8 + 1; 32]),
        account_label: Some("a".repeat(63)),
        auto_accept_proof: Some(vec![0x22; 102]),
        shielded_address: Some([0x33; PRIVATE_CONTACT_REQUEST_SHIELDED_ADDRESS_LEN]),
    }
}

fn smallest_request() -> PrivateContactRequestV2 {
    PrivateContactRequestV2 {
        account_reference: 0,
        address_roots: [[0x44; 32]; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS],
        account_label: None,
        auto_accept_proof: None,
        shielded_address: None,
    }
}

fn seal(
    contract: &DataContract,
    writer_id: Identifier,
    counter: u64,
    request: &PrivateContactRequestV2,
) -> BinaryData {
    seal_private_contact_request_v2(
        contract,
        ExchangeSecret::new(&SHARED_SECRET),
        EXCHANGE_BUCKET,
        writer_id,
        counter,
        request,
        &[counter as u8 + 1; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN],
        PlatformVersion::latest(),
    )
    .expect("sealed")
}

/// A reader of `owner`'s requests with `counterparty`, its exchanges read to every height.
fn reader_of(
    contract: &DataContract,
    owner: Identifier,
    counterparty: Identifier,
) -> (ExchangeDocumentReader, PrivateContactRequestV2Channels) {
    let mut reader = private_contact_request_v2_reader(contract);
    reader.set_exchanges_read_to(u64::MAX);
    let channels = add_private_contact_request_v2_channels(
        &mut reader,
        contract,
        ExchangeSecret::new(&SHARED_SECRET),
        EXCHANGE_BUCKET,
        &owner,
        &counterparty,
        None,
        None,
    )
    .expect("channels");
    (reader, channels)
}

/// `entry` matched and opened by `reader`, as its channel and request.
fn open(
    reader: &mut ExchangeDocumentReader,
    contract: &DataContract,
    entry: &[u8],
) -> (ExchangeChannelId, PrivateContactRequestV2) {
    let bucket = private_contact_request_v2_bucket(contract, EXCHANGE_BUCKET).expect("bucket");
    let ExchangeEntryMatch::Matched(matched) = reader.match_entry(bucket, 10, entry) else {
        panic!("the entry matches a channel");
    };
    match reader
        .open_matched(matched, ExchangeSecret::new(&SHARED_SECRET), entry)
        .expect("the channel's exchange")
    {
        ExchangeEntryOutcome::Opened {
            channel, payload, ..
        } => (
            channel,
            PrivateContactRequestV2::from_payload(contract, &payload, PlatformVersion::latest())
                .expect("a request"),
        ),
        other => panic!("the entry opens: {other:?}"),
    }
}

/// A request sealed by one party under the exchange opens for the other as the same request,
/// in the counterparty's channel, and for its writer in its own channel, so a wallet restored
/// from seed reads what it sent and its next counter. The largest request fills the 784-byte
/// entry exactly.
#[test]
fn should_seal_a_request_through_an_exchange_and_open_it_in_both_directions() {
    let contract = dashpay();
    for request in [largest_request(), smallest_request()] {
        let entry = seal(&contract, bob(), 0, &request);
        assert_eq!(entry.len(), 784);

        let (mut alices, alices_channels) = reader_of(&contract, alice(), bob());
        let (channel, opened) = open(&mut alices, &contract, entry.as_slice());
        assert_eq!(channel, alices_channels.counterparty);
        assert_eq!(opened, request);

        let (mut bobs, bobs_channels) = reader_of(&contract, bob(), alice());
        let (channel, opened) = open(&mut bobs, &contract, entry.as_slice());
        assert_eq!(channel, bobs_channels.own);
        assert_eq!(opened, request);
        assert_eq!(bobs.next_counter(bobs_channels.own), Ok(1));
        assert_eq!(bobs.next_counter(bobs_channels.counterparty), Ok(0));
    }

    // The largest request encodes to the entry less version 2's envelope (51 bytes): it fills
    // the entry exactly
    let properties = largest_request().to_properties();
    let document_type = contract
        .document_type_for_name(PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)
        .expect("the type");
    let payload = encode_private_document_payload(document_type, properties).expect("encoded");
    assert_eq!(payload.len() + 51, 784);
    let to_payload = largest_request().to_payload(&contract).expect("encoded");
    assert_eq!(*to_payload, payload, "what the entry opens to");
}

/// An entry under another exchange, or in another bucket than the exchange's, is not the
/// reader's: passed over, never an error.
#[test]
fn should_pass_over_a_request_of_another_exchange_or_bucket() {
    let contract = dashpay();
    let other_secret = [0x6F; 32];
    let entry = seal_private_contact_request_v2(
        &contract,
        ExchangeSecret::new(&other_secret),
        EXCHANGE_BUCKET,
        bob(),
        0,
        &smallest_request(),
        &[1; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN],
        PlatformVersion::latest(),
    )
    .expect("sealed");
    let (reader, _) = reader_of(&contract, alice(), bob());
    let bucket = private_contact_request_v2_bucket(&contract, EXCHANGE_BUCKET).expect("bucket");
    assert!(matches!(
        reader.match_entry(bucket, 10, entry.as_slice()),
        ExchangeEntryMatch::NotMine
    ));

    let ours = seal(&contract, bob(), 0, &smallest_request());
    assert!(matches!(
        reader.match_entry(bucket + 1, 10, ours.as_slice()),
        ExchangeEntryMatch::NotMine
    ));
}

/// Every entry under an exchange goes to the exchange's own bucket: DashPay v4's 256 buckets
/// take the key exchange contract's as they are. A wallet reads each exchange's bucket once.
#[test]
fn should_route_an_exchanges_requests_to_its_own_bucket() {
    let contract = dashpay();
    for exchange_bucket in [0u8, 1, 0x6C, 255] {
        assert_eq!(
            private_contact_request_v2_bucket(&contract, exchange_bucket).expect("bucket"),
            u16::from(exchange_bucket)
        );
    }
    assert_eq!(
        private_contact_request_v2_buckets_to_read(&contract, [0x6C, 3, 0x6C, 255])
            .expect("buckets"),
        BTreeSet::from([3, 0x6C, 255])
    );

    let classical_only = load_system_data_contract(
        SystemDataContract::Dashpay,
        PlatformVersion::get(15).unwrap(),
    )
    .expect("DashPay v3");
    assert!(matches!(
        private_contact_request_v2_bucket(&classical_only, 0x6C),
        Err(Error::InvalidRequest(_))
    ));
}

/// A request out of the schema's bounds is not sealed, and properties that are not a request
/// (not exactly 16 roots, a shielded address of another size, an unknown or missing property)
/// are not read as one.
#[test]
fn should_refuse_a_request_out_of_its_bounds() {
    let contract = dashpay();
    // On the smallest request, so that the schema refuses them and nothing else could: the
    // payload is far below the entry's size
    let mut too_long = smallest_request();
    too_long.account_label = Some("a".repeat(64));
    let mut too_short = smallest_request();
    too_short.auto_accept_proof = Some(vec![0x22; 37]);
    smallest_request()
        .validate(&contract, PlatformVersion::latest())
        .expect("in bounds");
    for request in [too_long, too_short] {
        request
            .validate(&contract, PlatformVersion::latest())
            .expect_err("checked as sealing checks it");
        let refused = seal_private_contact_request_v2(
            &contract,
            ExchangeSecret::new(&SHARED_SECRET),
            EXCHANGE_BUCKET,
            bob(),
            0,
            &request,
            &[1; PRIVATE_DOCUMENT_EXCHANGE_SALT_LEN],
            PlatformVersion::latest(),
        )
        .expect_err("out of the schema's bounds");
        assert!(
            matches!(
                refused,
                ExchangeDocumentSealError::Request(
                    PrivateDocumentSealError::InvalidProperties { .. }
                )
            ),
            "{refused:?}"
        );
    }

    let with = |name: &str, value: Value| {
        let mut properties = smallest_request().to_properties();
        properties.insert(name.to_string(), value);
        properties
    };
    for properties in [
        with(ADDRESS_ROOTS, Value::Bytes(vec![0x44; 15 * 32])),
        with(ADDRESS_ROOTS, Value::Bytes(vec![0x44; 17 * 32])),
        with(SHIELDED_ADDRESS, Value::Bytes(vec![0x33; 42])),
        with("extendedPublicKey", Value::Bytes(vec![0x55; 69])),
    ] {
        assert!(PrivateContactRequestV2::from_properties(properties).is_err());
    }
    let mut without_roots = smallest_request().to_properties();
    without_roots.remove(ADDRESS_ROOTS);
    assert!(PrivateContactRequestV2::from_properties(without_roots).is_err());

    // An optional property read back as null is absent; an unknown one is refused, null or not
    let mut optionals_null = smallest_request().to_properties();
    for name in [ACCOUNT_LABEL, AUTO_ACCEPT_PROOF, SHIELDED_ADDRESS] {
        optionals_null.insert(name.to_string(), Value::Null);
    }
    assert_eq!(
        PrivateContactRequestV2::from_properties(optionals_null).expect("read"),
        smallest_request()
    );
    assert!(
        PrivateContactRequestV2::from_properties(with("extendedPublicKey", Value::Null)).is_err()
    );

    assert_eq!(
        PrivateContactRequestV2::from_properties(largest_request().to_properties()).expect("read"),
        largest_request()
    );
}

/// No root is given out to pay while Dash Core does not protect the output: neither a derived one
/// nor the zeros of an earlier request, paid before or not.
#[test]
fn should_give_no_root_to_pay_while_the_output_is_not_active() {
    let mut rng = StdRng::seed_from_u64(7);
    let real = std::array::from_fn(|index| [0xa0 + index as u8; 32]);
    for roots in [real, [[0; 32]; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS]] {
        for paid in [false, true] {
            let paid = [paid; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS];
            assert_eq!(
                private_contact_request_v2_root_to_pay(&roots, &paid, &mut rng),
                Err(AddressRootNotPayable::OutputNotActive)
            );
        }
    }
}

/// Once the output is active, the payer pays the lowest root not paid yet, and once all 16 are
/// paid one chosen uniformly at random, each of them in time. A zero root is still not paid.
#[test]
fn should_pay_the_lowest_unpaid_root_then_any_at_random_once_the_output_is_active() {
    let mut rng = StdRng::seed_from_u64(7);
    let roots = std::array::from_fn(|index| [0xa0 + index as u8; 32]);
    let mut paid = [false; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS];
    for expected in 0..PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS {
        assert_eq!(
            root_to_pay(true, &roots, &paid, &mut rng),
            Ok(roots[expected])
        );
        paid[expected] = true;
    }
    paid[9] = false;
    assert_eq!(root_to_pay(true, &roots, &paid, &mut rng), Ok(roots[9]));

    let all_paid = [true; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS];
    let mut seen = [0usize; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS];
    for _ in 0..1_600 {
        let root = root_to_pay(true, &roots, &all_paid, &mut rng).expect("one of them");
        seen[usize::from(root[0] - 0xa0)] += 1;
    }
    assert!(seen.iter().all(|count| *count > 50), "{seen:?}");

    let zeros = [[0; 32]; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS];
    for paid in [[false; 16], all_paid] {
        assert_eq!(
            root_to_pay(true, &zeros, &paid, &mut rng),
            Err(AddressRootNotPayable::NoAddress)
        );
    }
}

/// The request prints neither its roots nor its shielded address.
#[test]
fn should_not_print_the_payment_destinations() {
    let printed = format!("{:?}", largest_request());
    assert!(!printed.contains("address_roots"), "{printed}");
    // The roots' bytes (1 to 16) and the shielded address's (51)
    assert!(!printed.contains("[1, 1"), "{printed}");
    assert!(!printed.contains("51, 51"), "{printed}");
    assert!(printed.contains("shielded_address: true"), "{printed}");
}

/// Below protocol version 16 the type does not exist: an SDK pinned there refuses a page with
/// the structured activation error before any store is read, which the mock, expecting
/// nothing, would fail otherwise.
#[cfg(feature = "mocks")]
#[tokio::test]
async fn should_refuse_a_page_below_protocol_version_16() {
    let sdk: Sdk = crate::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(15).expect("protocol version 15"))
        .build()
        .expect("a mock sdk");
    for bucket in [0, 108] {
        let refused = sdk
            .fetch_private_contact_request_v2_page(dashpay().id(), bucket, 0)
            .await
            .map(|_| ());
        assert!(
            matches!(
                refused,
                Err(Error::ProtocolVersionNotActive {
                    required: 16,
                    pinned: true,
                    ..
                })
            ),
            "{refused:?}"
        );
    }
}
