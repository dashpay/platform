//! The limits on the keywords and the description an update changes, at their edges, at every
//! protocol version whose contracts have them.

use crate::block::block_info::BlockInfo;
use crate::consensus::basic::data_contract::{
    DuplicateKeywordsError, InvalidDescriptionLengthError, InvalidKeywordCharacterError,
    InvalidKeywordLengthError, TooManyKeywordsError,
};
use crate::consensus::ConsensusError;
use crate::data_contract::accessors::v0::DataContractV0Setters;
use crate::data_contract::accessors::v1::DataContractV1Setters;
use crate::data_contract::methods::validate_update::DataContractUpdateValidationMethodsV0;
use crate::data_contract::DataContract;
use crate::tests::fixtures::get_data_contract_fixture;
use platform_value::Identifier;
use platform_version::version::{PlatformVersion, LATEST_VERSION};

/// Contracts have keywords and a description from this protocol version.
const FIRST_VERSION_WITH_KEYWORDS: u32 = 9;

/// The errors of updating a contract without keywords or a description by `change`, at each
/// protocol version, once the contracts are given ids of their own: `stored_id` for the one
/// updated and `submitted_id` for the update.
fn assert_update_errors(
    change: impl Fn(&mut DataContract),
    expected: impl Fn(Identifier, Identifier) -> Vec<ConsensusError>,
) {
    let stored_id = Identifier::new([1; 32]);
    let submitted_id = Identifier::new([2; 32]);
    for protocol_version in FIRST_VERSION_WITH_KEYWORDS..=LATEST_VERSION {
        let platform_version = PlatformVersion::get(protocol_version).expect("expected a version");
        let mut stored = get_data_contract_fixture(None, 0, protocol_version).data_contract_owned();
        stored.set_id(stored_id);
        let mut submitted = stored.clone();
        submitted.set_id(submitted_id);
        submitted.increment_version();
        change(&mut submitted);

        let result = stored
            .validate_update(&submitted, &BlockInfo::default(), platform_version)
            .expect("expected the update to be judged");
        assert_eq!(
            result.errors,
            expected(stored_id, submitted_id),
            "protocol version {protocol_version}"
        );
    }
}

fn assert_keywords_errors(
    keywords: Vec<String>,
    expected: impl Fn(Identifier, Identifier) -> Vec<ConsensusError>,
) {
    assert_update_errors(|contract| contract.set_keywords(keywords.clone()), expected);
}

fn assert_description_errors(
    description: String,
    expected: impl Fn(Identifier, Identifier) -> Vec<ConsensusError>,
) {
    assert_update_errors(
        |contract| contract.set_description(Some(description.clone())),
        expected,
    );
}

fn numbered_keywords(count: usize) -> Vec<String> {
    (0..count)
        .map(|number| format!("keyword{number}"))
        .collect()
}

#[test]
fn should_take_fifty_keywords_of_three_to_fifty_bytes_in_an_update() {
    assert_keywords_errors(numbered_keywords(50), |_, _| vec![]);
    assert_keywords_errors(numbered_keywords(51), |stored_id, _| {
        vec![TooManyKeywordsError::new(stored_id, 51).into()]
    });

    // A character of 3 bytes is a keyword on its own, and 17 of them are too long
    for keyword in ["abc".to_string(), "x".repeat(50), "字".to_string()] {
        assert_keywords_errors(vec![keyword], |_, _| vec![]);
    }
    for keyword in ["ab".to_string(), "x".repeat(51), "字".repeat(17)] {
        assert_keywords_errors(vec![keyword.clone()], |stored_id, _| {
            vec![InvalidKeywordLengthError::new(stored_id, keyword.clone()).into()]
        });
    }
}

#[test]
fn should_refuse_the_first_keyword_breaking_a_rule_for_the_first_rule_it_breaks_in_an_update() {
    let keywords = |keywords: &[&str]| keywords.iter().map(|k| k.to_string()).collect::<Vec<_>>();

    // Too short comes before the space it holds
    assert_keywords_errors(keywords(&["fine", "a ", "fine"]), |stored_id, _| {
        vec![InvalidKeywordLengthError::new(stored_id, "a ".to_string()).into()]
    });
    // The one error that names the submitted contract
    assert_keywords_errors(
        keywords(&["with space", "with space"]),
        |_, submitted_id| {
            vec![InvalidKeywordCharacterError::new(submitted_id, "with space".to_string()).into()]
        },
    );
    assert_keywords_errors(keywords(&["same", "same", "ab"]), |stored_id, _| {
        vec![DuplicateKeywordsError::new(stored_id, "same".to_string()).into()]
    });
    // Keywords come before the description
    assert_update_errors(
        |contract| {
            contract.set_keywords(vec!["ab".to_string()]);
            contract.set_description(Some("ab".to_string()));
        },
        |stored_id, _| vec![InvalidKeywordLengthError::new(stored_id, "ab".to_string()).into()],
    );
}

#[test]
fn should_take_a_description_of_three_to_a_hundred_characters_in_an_update() {
    // 100 characters taking 400 bytes are within the limits here at every protocol version,
    // where contract create counts bytes before 16
    for description in ["abc".to_string(), "x".repeat(100), "🦀".repeat(100)] {
        assert_description_errors(description, |_, _| vec![]);
    }
    // And 2 characters taking 8 bytes are not
    for description in ["ab".to_string(), "x".repeat(101), "🦀🦀".to_string()] {
        assert_description_errors(description.clone(), |stored_id, _| {
            vec![InvalidDescriptionLengthError::new(stored_id, description.clone()).into()]
        });
    }
}
