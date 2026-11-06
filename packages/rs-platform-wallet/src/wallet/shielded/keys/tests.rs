use super::*;
use crate::test_support::fixtures;
use grovedb_commitment_tree::SpendingKey;

const TV_SK: [u8; 32] = [
    0x5d, 0x7a, 0x8f, 0x73, 0x9a, 0x2d, 0x9e, 0x94, 0x5b, 0x0c, 0xe1, 0x52, 0xa8, 0x04, 0x9e, 0x29,
    0x4c, 0x4d, 0x6e, 0x66, 0xb1, 0x64, 0x93, 0x9d, 0xaf, 0xfa, 0x2e, 0xf6, 0xee, 0x69, 0x21, 0x48,
];
const TV_IVK: [u8; 32] = [
    0x85, 0xc8, 0xb5, 0xcd, 0x1a, 0xc3, 0xec, 0x3a, 0xd7, 0x09, 0x21, 0x32, 0xf9, 0x7f, 0x01, 0x78,
    0xb0, 0x75, 0xc8, 0x1a, 0x13, 0x9f, 0xd4, 0x60, 0xbb, 0xe0, 0xdf, 0xcd, 0x75, 0x51, 0x47, 0x24,
];
const TV_OVK: [u8; 32] = [
    0xbc, 0xc7, 0x06, 0x5e, 0x59, 0x91, 0x0b, 0x35, 0x99, 0x3f, 0x59, 0x50, 0x5b, 0xe2, 0x09, 0xb1,
    0x4b, 0xf0, 0x24, 0x88, 0x75, 0x0b, 0xbc, 0x8b, 0x1a, 0xcd, 0xcf, 0x10, 0x8c, 0x36, 0x20, 0x04,
];
const TV_DK: [u8; 32] = [
    0x31, 0xd6, 0xa6, 0x85, 0xbe, 0x57, 0x0f, 0x9f, 0xaf, 0x3c, 0xa8, 0xb0, 0x52, 0xe8, 0x87, 0x84,
    0x0b, 0x2c, 0x9f, 0x8d, 0x67, 0x22, 0x4c, 0xa8, 0x2a, 0xef, 0xb9, 0xe2, 0xee, 0x5b, 0xed, 0xaf,
];
const TV_DEFAULT_D: [u8; 11] = [
    0x8f, 0xf3, 0x38, 0x69, 0x71, 0xcb, 0x64, 0xb8, 0xe7, 0x78, 0x99,
];
const TV_DEFAULT_PK_D: [u8; 32] = [
    0x08, 0xdd, 0x8e, 0xbd, 0x7d, 0xe9, 0x2a, 0x68, 0xe5, 0x86, 0xa3, 0x4d, 0xb8, 0xfe, 0xa9, 0x99,
    0xef, 0xd2, 0x01, 0x6f, 0xae, 0x76, 0x75, 0x0a, 0xfa, 0xe7, 0xee, 0x94, 0x16, 0x46, 0xbc, 0xb9,
];

#[test]
fn key_pipeline_matches_official_orchard_test_vector() {
    let sk = Option::<SpendingKey>::from(SpendingKey::from_bytes(TV_SK)).unwrap();
    let fvk = FullViewingKey::from(&sk);

    let ivk_bytes = fvk.to_ivk(Scope::External).to_bytes();
    assert_eq!(&ivk_bytes[..32], &TV_DK);
    assert_eq!(&ivk_bytes[32..], &TV_IVK);

    let ovk = fvk.to_ovk(Scope::External);
    assert_eq!(ovk.as_ref(), &TV_OVK);

    let raw = fvk.address_at(0u32, Scope::External).to_raw_address_bytes();
    assert_eq!(&raw[..11], &TV_DEFAULT_D);
    assert_eq!(&raw[11..], &TV_DEFAULT_PK_D);
}

#[test]
fn from_seed_is_deterministic_and_domain_separated() {
    let seed = [0x42u8; 64];

    let a = fixtures::orchard_keys(&seed, 0);
    let b = fixtures::orchard_keys(&seed, 0);
    assert_eq!(
        a.default_address.to_raw_address_bytes(),
        b.default_address.to_raw_address_bytes()
    );
    assert_eq!(
        a.incoming_viewing_key.to_bytes(),
        b.incoming_viewing_key.to_bytes()
    );

    // coin_type 5 vs 1 — a mainnet wallet must not share keys
    // with a testnet wallet on the same seed.
    let mainnet = OrchardKeySet::from_seed(&seed, Network::Mainnet, 0).unwrap();
    assert_ne!(
        mainnet.default_address.to_raw_address_bytes(),
        a.default_address.to_raw_address_bytes()
    );

    let devnet = OrchardKeySet::from_seed(&seed, Network::Devnet, 0).unwrap();
    assert_eq!(
        devnet.default_address.to_raw_address_bytes(),
        a.default_address.to_raw_address_bytes()
    );

    let account1 = fixtures::orchard_keys(&seed, 1);
    assert_ne!(
        account1.default_address.to_raw_address_bytes(),
        a.default_address.to_raw_address_bytes()
    );

    assert!(OrchardKeySet::from_seed(&seed, Network::Testnet, 1 << 31).is_err());
    assert!(OrchardKeySet::from_seed(&[0u8; 16], Network::Testnet, 0).is_err());
}

#[test]
fn from_seed_known_answer_pin() {
    let seed = [0x42u8; 64];
    let ks = fixtures::orchard_keys(&seed, 0);

    let addr = ks.default_address.to_raw_address_bytes();
    let ivk = ks.incoming_viewing_key.to_bytes();

    const EXPECTED_ADDRESS: &str =
        "ee9f8174f92a3f035570ecbfe969aeb46f5e2f64ad69f78d34316c47ea38c2f0085b5788bebf478ce736a8";
    const EXPECTED_IVK: &str =
        "fae18cbcf032c37f646b0e3f211bda62dc79535f5276abbf274f46ba1d28d571946102f72db50fd672aadddc8346c513221c82e3fbc0c62058a2effb9669f228";
    assert_eq!(hex::encode(addr), EXPECTED_ADDRESS);
    assert_eq!(hex::encode(ivk), EXPECTED_IVK);
}

#[test]
fn viewing_keys_round_trip_through_fvk_bytes() {
    let seed = [0x42u8; 64];
    let ks = fixtures::orchard_keys(&seed, 0);
    let original = ks.viewing_keys();

    let fvk_bytes = original.to_fvk_bytes();
    let restored = AccountViewingKeys::from_fvk_bytes(&fvk_bytes).unwrap();

    assert_eq!(
        restored.full_viewing_key.to_bytes(),
        original.full_viewing_key.to_bytes()
    );
    assert_eq!(
        restored.incoming_viewing_key.to_bytes(),
        original.incoming_viewing_key.to_bytes()
    );
    assert_eq!(
        restored.outgoing_viewing_key.as_ref(),
        original.outgoing_viewing_key.as_ref()
    );
    assert_eq!(
        restored.default_address.to_raw_address_bytes(),
        original.default_address.to_raw_address_bytes()
    );

    assert!(AccountViewingKeys::from_fvk_bytes(&[0xFFu8; 96]).is_err());
}

#[test]
fn fresh_address_differs_per_call_and_never_equals_default() {
    let seed = [0x42u8; 64];
    let views = fixtures::orchard_keys(&seed, 0).viewing_keys();
    let default_raw = views.default_address.to_raw_address_bytes();

    let a = views.fresh_address().unwrap().to_raw_address_bytes();
    let b = views.fresh_address().unwrap().to_raw_address_bytes();
    assert_ne!(a, b);
    assert_ne!(a, default_raw);
    assert_ne!(b, default_raw);
}

/// A randomness source that hands out scripted 11-byte draws, then fails.
struct ScriptedRng(Vec<[u8; 11]>);

impl dpp::dashcore::key::rand::TryRngCore for ScriptedRng {
    type Error = &'static str;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        Err("unused")
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        Err("unused")
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        if self.0.is_empty() {
            return Err("exhausted");
        }
        dst.copy_from_slice(&self.0.remove(0));
        Ok(())
    }
}

#[test]
fn fresh_address_redraws_index_zero() {
    let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    let mut next = [0u8; 11];
    next[0] = 7;
    let mut rng = ScriptedRng(vec![[0u8; 11], next]);

    let address = views.fresh_address_from(&mut rng).unwrap();
    assert!(rng.0.is_empty());
    assert_eq!(
        address.to_raw_address_bytes(),
        views
            .full_viewing_key
            .address_at(zip32::DiversifierIndex::from(next), Scope::External)
            .to_raw_address_bytes()
    );
}

#[test]
fn should_redraw_a_fresh_index_in_the_contact_range() {
    let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    let mut first = [0u8; 11];
    first[10] = 0x80;
    let mut below = [0xFFu8; 11];
    below[10] = 0x7F;
    let mut rng = ScriptedRng(vec![first, [0xFFu8; 11], below]);

    let address = views.fresh_address_from(&mut rng).unwrap();
    assert!(rng.0.is_empty());
    assert_eq!(
        address.to_raw_address_bytes(),
        views
            .full_viewing_key
            .address_at(zip32::DiversifierIndex::from(below), Scope::External)
            .to_raw_address_bytes()
    );
    assert_eq!(views.contact_index_of(&address), None);
    assert!(views.is_own_recipient(&address.to_raw_address_bytes()));

    for _ in 0..64 {
        let fresh = views.fresh_address().unwrap();
        assert_eq!(views.contact_index_of(&fresh), None);
    }
}

#[test]
fn fresh_address_reports_a_randomness_failure() {
    let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    std::assert_matches!(
        views.fresh_address_from(&mut ScriptedRng(vec![])),
        Err(PlatformWalletError::ShieldedKeyDerivation(_))
    );
    std::assert_matches!(
        views.fresh_address_from(&mut ScriptedRng(vec![[0u8; 11]])),
        Err(PlatformWalletError::ShieldedKeyDerivation(_))
    );
}

#[test]
fn is_own_recipient_recognises_default_and_fresh_only() {
    let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    let foreign = fixtures::orchard_keys(&[0x24u8; 64], 0).viewing_keys();

    assert!(views.is_own_recipient(&views.default_address.to_raw_address_bytes()));
    let fresh = views.fresh_address().unwrap();
    assert!(views.is_own_recipient(&fresh.to_raw_address_bytes()));

    let foreign_fresh = foreign.fresh_address().unwrap();
    assert!(!views.is_own_recipient(&foreign.default_address.to_raw_address_bytes()));
    assert!(!views.is_own_recipient(&foreign_fresh.to_raw_address_bytes()));

    let raw = fresh.to_raw_address_bytes();
    assert!(!views.is_own_recipient(&raw[..42]));
    assert!(!views.is_own_recipient(&[0xFFu8; 43]));
}

const DIP_SEED: &str = "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc1\
     9a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4";
const DIP_IDENTITY_ACCOUNT: u32 = 0x4000_0000;
const DIP_OWNER: [u8; 32] = [0x11; 32];
const DIP_BOB: [u8; 32] = [0x22; 32];
const DIP_CAROL: [u8; 32] = [0x33; 32];

fn dip_account(network: Network, account: u32) -> AccountViewingKeys {
    let seed = hex::decode(DIP_SEED).unwrap();
    OrchardKeySet::from_seed(&seed, network, account)
        .unwrap()
        .viewing_keys()
}

#[test]
fn should_derive_the_identity_shielded_accounts_of_the_dip_vectors() {
    for (network, account, fvk, profile_address) in [
        (
            Network::Mainnet,
            DIP_IDENTITY_ACCOUNT,
            "c0120eb660f8dd2f769e199bcc540476fec169b60f3e7508ffd42a21bd274337\
             b2301310b489575eb68a8adacfed66b88fd07b961d1ca366c7e7e6e619b29a2b\
             fce2cf9cb05a6439997f6f7ad4d9eb4b3d5a0672e571036cff9c8a600439063d",
            "e126993647eb0c9a4b476e2823380ead099e803ea52c980146e6fa42cfeb9d2ef8f7b1d6e764821d706397",
        ),
        (
            Network::Mainnet,
            DIP_IDENTITY_ACCOUNT + 1,
            "5317987e38a2dd272cebe41d317c33980e53d77c14ed166abc097aaaa1612837\
             d315ce0f5dc87a85557ce30362cd330aaf0396b51c4970e2ddd7e7861dc06922\
             4581992d96f19f367bff3f7bbfee475fd5f61e8edccc550d98d9e2f98f7fdb0c",
            "936389bea5f4472a82d8c933ce9763f88ce0d8955ebc61b0cbe42914350f1c9b38978c673e4a1247b890ba",
        ),
        (
            Network::Testnet,
            DIP_IDENTITY_ACCOUNT,
            "e82418aaf0c953565e04048cedfecb0fcd0bd1f9a5ab05be2d36a4fbcc5cd404\
             6aecdbc3837ace5abf1b727bded47346872cdee34bdd36521ae81031fd92f00e\
             cfd073865caa1e41baae4f378be748672b77c55e631f2ac2e7ccb2d205095c35",
            "335feafaef3927edd1dffc09b7af7f2d14be582f5ba3a4501c691f044a4af5a881ddd3951496c6a877c32f",
        ),
    ] {
        let keys = dip_account(network, account);
        assert_eq!(hex::encode(keys.to_fvk_bytes()), fvk);
        assert_eq!(
            hex::encode(keys.default_address.to_raw_address_bytes()),
            profile_address
        );
    }
}

#[test]
fn should_give_each_contact_request_the_address_of_the_dip_vectors() {
    let keys = dip_account(Network::Mainnet, DIP_IDENTITY_ACCOUNT);
    for (to_user_id, account_reference, index, address) in [
        (
            DIP_BOB,
            0x0123_4567,
            "f90d5349d8530cf76835d0",
            "25611685f1aa7c3b7a2f7a758ea2f98ca16e32e20e0d3b403a1d81421f1185d67f47054ae98e55e05e839c",
        ),
        (
            DIP_CAROL,
            0x0123_4567,
            "a5ca8646a33e3db572ca94",
            "a7a566b9a2ff0c79c3155371ca1936c6e0ccfd19d772e290cbf9cfb35c763f5cee6733e89c300960ade0a7",
        ),
        // The same contact under the next DIP-15 version: another address.
        (
            DIP_BOB,
            0x1123_4567,
            "4d2ff123168ee0a07ff5b2",
            "8b9e1e782d79eae3c6d4420caf1bd38ef3385383d88f1a87a69a4b048f8602964e5be3b9de6fa8f289c527",
        ),
    ] {
        let derived = keys.contact_address(&DIP_OWNER, &to_user_id, account_reference);
        assert_eq!(hex::encode(derived.to_raw_address_bytes()), address);
        assert_eq!(
            keys.contact_index_of(&derived).map(hex::encode),
            Some(index.to_string())
        );
    }
}

#[test]
fn should_find_a_contact_index_only_for_this_accounts_contact_addresses() {
    let keys = dip_account(Network::Mainnet, DIP_IDENTITY_ACCOUNT);
    let to_bob = keys.contact_address(&DIP_OWNER, &DIP_BOB, 0x0123_4567);

    assert_eq!(keys.contact_index_of(&keys.default_address), None);
    let wallet_local = keys.full_viewing_key.address_at(7u32, Scope::External);
    assert_eq!(keys.contact_index_of(&wallet_local), None);

    let other = dip_account(Network::Mainnet, DIP_IDENTITY_ACCOUNT + 1);
    assert_ne!(
        other
            .contact_address(&DIP_OWNER, &DIP_BOB, 0x0123_4567)
            .to_raw_address_bytes(),
        to_bob.to_raw_address_bytes()
    );
    assert_eq!(other.contact_index_of(&to_bob), None);
}

/// Round-trip: a freshly generated one-time key's returned address is
/// exactly what [`orchard_address_from_spending_key`] re-derives from the
/// returned spending key. This is the invariant the inviter/claimer split
/// relies on — the inviter funds the returned address; the claimer, given
/// only the spending key, must re-derive the same recipient.
#[test]
fn one_time_key_generate_roundtrips_to_its_address() {
    let (sk, address) = generate_one_time_orchard_key().expect("OS RNG available");
    let rederived = orchard_address_from_spending_key(&sk)
        .expect("a freshly generated sk is a valid Orchard SpendingKey");
    assert_eq!(
        address, rederived,
        "generated address must equal the deriver's output for the same sk"
    );
}

/// Ownership: a real Orchard note sent to the generated address is
/// recognized by the generated key's incoming viewing key (the claimer
/// discovers it on scan) and its nullifier derives cleanly under that
/// key's full viewing key (the claimer can spend it). Mirrors the
/// note-shaping the foreign-key scan in `operations.rs` performs.
#[test]
fn generated_key_owns_a_note_sent_to_its_address() {
    use grovedb_commitment_tree::{
        ExtractedNoteCommitment, FullViewingKey, Note, NoteValue, RandomSeed, Rho, Scope,
        SpendingKey,
    };

    let (sk_bytes, address_bytes) = generate_one_time_orchard_key().expect("OS RNG available");

    // Re-derive exactly the viewing keys a claimer would hold.
    let sk: SpendingKey = Option::from(SpendingKey::from_bytes(*sk_bytes))
        .expect("generated sk is a valid Orchard SpendingKey");
    let fvk = FullViewingKey::from(&sk);
    let ivk = fvk.to_ivk(Scope::External);
    let recipient = fvk.address_at(0u32, Scope::External);

    // The generated raw address is precisely this recipient.
    assert_eq!(
        recipient.to_raw_address_bytes(),
        address_bytes,
        "the generated address is the key's default payment address"
    );

    // The claimer's IVK owns (recognizes) that address.
    assert!(
        ivk.diversifier_index(&recipient).is_some(),
        "the generated key's ivk must own the generated address"
    );

    // Build a real note to the address (canonical rho / rseed, exactly as
    // the foreign-key scan reconstructs one) and confirm it is well-formed
    // and spendable under the generated fvk: the nullifier derives without
    // panicking, which is the quantity the claimer's scan stamps.
    let rho = (1u16..=u16::MAX)
        .find_map(|n| {
            let mut b = [0u8; 32];
            b[0..2].copy_from_slice(&n.to_le_bytes());
            Rho::from_bytes(&b).into_option()
        })
        .expect("a canonical rho exists");
    let rseed = (1u16..=u16::MAX)
        .find_map(|m| {
            let mut b = [0u8; 32];
            b[2..4].copy_from_slice(&m.to_le_bytes());
            RandomSeed::from_bytes(b, &rho).into_option()
        })
        .expect("a canonical rseed exists");
    let note = Note::from_parts(recipient, NoteValue::from_raw(10_000_000_000), rho, rseed)
        .into_option()
        .expect("valid note parts");

    let _cmx = ExtractedNoteCommitment::from(note.commitment()).to_bytes();
    let _nullifier = note.nullifier(&fvk).to_bytes();
    assert_eq!(
        note.recipient().to_raw_address_bytes(),
        address_bytes,
        "the note's recipient is the generated address"
    );
}

/// Determinism: the deriver is a pure function of the spending key —
/// same sk in, same address out — and it agrees with what the generator
/// returned.
#[test]
fn address_from_spending_key_is_deterministic() {
    let (sk, address) = generate_one_time_orchard_key().expect("OS RNG available");
    let a = orchard_address_from_spending_key(&sk).expect("valid sk");
    let b = orchard_address_from_spending_key(&sk).expect("valid sk");
    assert_eq!(a, b, "same sk must derive the same address");
    assert_eq!(
        a, address,
        "the deriver agrees with the generator for the generated sk"
    );
}

/// Two generations draw distinct keys (the OS CSPRNG is not seeded to a
/// fixed value). A collision here would be a catastrophic RNG failure.
#[test]
fn generate_produces_distinct_keys() {
    let (sk_a, addr_a) = generate_one_time_orchard_key().expect("OS RNG available");
    let (sk_b, addr_b) = generate_one_time_orchard_key().expect("OS RNG available");
    assert_ne!(*sk_a, *sk_b, "distinct draws must differ");
    assert_ne!(
        addr_a, addr_b,
        "distinct keys must derive distinct addresses"
    );
}
