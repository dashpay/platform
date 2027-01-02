use dashvm_abi::codec::{decode, decode_canonical, decode_counted, encode, CodecError};
use dashvm_abi::host::{Condition, DocumentQuery, HostRequest, Operator, Select};
use dashvm_abi::manifest::{
    Callers, Capability, Deposits, Manifest, ManifestV0, Method, Module, Policy,
};
use dashvm_abi::value::{Properties, Value, MAX_VALUE_DEPTH};
use dashvm_abi::ABI_VERSION;

fn nested(depth: usize) -> Value {
    (0..depth).fold(Value::Null, |value, _| Value::Array(vec![value]))
}

fn manifest() -> Manifest {
    Manifest::V0(ManifestV0 {
        abi_version: ABI_VERSION,
        modules: vec![Module {
            name: "main".to_string(),
            code_hash: [7; 32],
            exports: vec![],
            dependencies: vec![],
        }],
        methods: vec![Method {
            name: "score.add".to_string(),
            module: "main".to_string(),
            export: "score_add".to_string(),
            callers: Callers::default(),
            deposits: Deposits::default(),
            while_frozen: false,
        }],
        predicates: vec![],
        capabilities: vec![Capability::ReadDocuments, Capability::WriteDocuments],
        policy: Policy::default(),
    })
}

#[test]
fn should_encode_a_manifest_to_the_pinned_bytes() {
    let mut expected = vec![0, 1, 1, 4];
    expected.extend(b"main");
    expected.extend([7; 32]);
    expected.extend([0, 0, 1, 9]);
    expected.extend(b"score.add");
    expected.push(4);
    expected.extend(b"main");
    expected.push(9);
    expected.extend(b"score_add");
    // every caller, no deposit, the main bucket
    expected.extend([1, 1, 1, 0, 0, 4]);
    expected.extend(b"main");
    // not while frozen, no predicate, two capabilities, the default policy
    expected.extend([0, 0, 2, 0, 1, 0, 0, 0, 0, 0, 4]);
    expected.extend(b"main");
    assert_eq!(encode(&manifest()).expect("encode"), expected);
    assert_eq!(decode_canonical::<Manifest>(&expected), Ok(manifest()));
}

#[test]
fn should_refuse_bytes_after_a_value() {
    let mut bytes = encode(&manifest()).expect("encode");
    bytes.push(0);
    assert_eq!(decode::<Manifest>(&bytes), Err(CodecError::TrailingBytes));
}

#[test]
fn should_refuse_a_second_encoding_of_the_same_value() {
    // 251 introduces a two byte integer: 1 written in three bytes decodes to the same value
    let canonical = encode(&1u16).expect("encode");
    assert_eq!(canonical, [1]);
    assert_eq!(decode::<u16>(&[251, 0, 1]), Ok(1));
    assert_eq!(
        decode_canonical::<u16>(&[251, 0, 1]),
        Err(CodecError::NotCanonical)
    );
}

#[test]
fn should_refuse_a_length_the_bytes_do_not_hold() {
    // 253 introduces an eight byte length: this text claims 2^62 bytes
    let bytes = [7, 253, 0x40, 0, 0, 0, 0, 0, 0, 0, b'a'];
    assert_eq!(decode::<Value>(&bytes), Err(CodecError::Decode));
    let array = [10, 253, 0x40, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(decode::<Value>(&array), Err(CodecError::Decode));
}

#[test]
fn should_bound_how_deeply_a_value_nests() {
    let deepest = nested(MAX_VALUE_DEPTH);
    let bytes = encode(&deepest).expect("encode");
    assert_eq!(decode::<Value>(&bytes), Ok(deepest));
    assert_eq!(
        encode(&nested(MAX_VALUE_DEPTH + 1)),
        Err(CodecError::Encode)
    );
    // An array of one, one million times over, is refused before it recurses that far.
    let bomb = [10u8, 1].repeat(1_000_000);
    assert_eq!(decode::<Value>(&bomb), Err(CodecError::Decode));
}

#[test]
fn should_count_what_it_reads() {
    let map = Value::Map(Properties::from_iter([("a".to_string(), Value::Null)]));
    let list = Value::Array(vec![map; 100]);
    let bytes = encode(&list).expect("encode");
    // For each map its tag, its length, the length and the text of the key and the tag of the value.
    let items = 2 + 100 * 5;
    assert_eq!(decode_counted(&bytes, u64::MAX), (Ok(list.clone()), items));
    assert_eq!(decode_counted(&bytes, items), (Ok(list), items));
    assert_eq!(
        decode_counted::<Value>(&bytes, 100),
        (Err(CodecError::Decode), 101)
    );

    let long = encode(&Value::Bytes(vec![7; 2_049])).expect("encode");
    assert_eq!(decode_counted::<Value>(&long, u64::MAX).1, 3 + 3);
    let (value, _) = decode_counted::<Value>(&[0, 0], u64::MAX);
    assert_eq!(value, Err(CodecError::TrailingBytes));
}

#[test]
fn should_refuse_a_map_with_repeated_or_unordered_keys() {
    for keys in [["a", "a"], ["b", "a"]] {
        let mut bytes = vec![11, 2];
        for key in keys {
            bytes.push(1);
            bytes.extend(key.as_bytes());
            bytes.push(0);
        }
        assert_eq!(decode::<Value>(&bytes), Err(CodecError::Decode));
    }
}

#[test]
fn should_round_trip_a_query() {
    let request = HostRequest::QueryDocuments(DocumentQuery {
        contract_id: None,
        document_type: "score".to_string(),
        select: Select::CountAndSum("points".to_string()),
        conditions: vec![Condition {
            property: "class".to_string(),
            operator: Operator::Equal,
            value: Value::Map(Properties::from_iter([(
                "float".to_string(),
                Value::F64(-0.0),
            )])),
        }],
        window: None,
        having: None,
        offset: None,
        group_by: vec!["class".to_string()],
        order_by: vec![],
        limit: Some(10),
        start: None,
    });
    let bytes = encode(&request).expect("encode");
    assert_eq!(decode::<HostRequest>(&bytes), Ok(request));
}
