//! The shape a leaf of a shared role is held to, in a build of dpp without `validation`: the
//! role compiler refuses a leaf outside the shape of a reference whatever the build's features,
//! so a declaration compiles, or does not, alike in every build.

use dpp::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use dpp::data_contract::config::role::ContractRole;
use dpp::data_contract::document_type::class_methods::compile_role;
use dpp::platform_value::{platform_value, Value};
use dpp::version::PlatformVersion;

// The assertion below is about the build without `validation`, which a build of the workspace
// turns on for every member: this refuses to compile then.
const _: () = assert!(
    !dpp::BUILT_WITH_VALIDATION,
    "dpp is built with `validation` here, which another crate of this build turned on: run these \
     tests alone, `cargo test -p dpp-default-features-tests --test role_shape`"
);

/// A role finding the admins whose rank is one of the first `ranks` numbers.
fn ranked_admin_role(ranks: u64) -> ContractRole {
    let ranks = Value::Array((0..ranks).map(Value::U64).collect());
    dpp::platform_value::from_value(platform_value!({
        "$formatVersion": "0",
        "documentType": "admin",
        "findBy": { "identityId": "$actorId" },
        "where": { "rank": { "in": ranks } }
    }))
    .expect("the role reads")
}

/// A role's `where` lists at most 30 values in an `in`, as a reference's does, in a build
/// without `validation` as in one with it.
#[test]
fn should_hold_a_role_where_in_to_30_values_without_the_validation_feature() {
    compile_role(
        ranked_admin_role(30).declaration(),
        PlatformVersion::latest(),
    )
    .expect("the latest protocol version selects a role compiler")
    .expect("a role listing 30 values compiles");
    let refusal = compile_role(
        ranked_admin_role(31).declaration(),
        PlatformVersion::latest(),
    )
    .expect("the latest protocol version selects a role compiler")
    .expect_err("a role listing 31 values is refused");
    assert!(
        refusal.contains(
            "breaks the shape of a reference at where.rank.in: 31 entries are not 2 to 30"
        ),
        "{refusal}"
    );
}

/// The members of a role's `in` are one value however an integer is written: `1` and `1.0`
/// repeat, as the reference parse reads them.
#[test]
fn should_refuse_a_role_where_in_repeating_a_value_written_two_ways() {
    let role: ContractRole = dpp::platform_value::from_value(platform_value!({
        "$formatVersion": "0",
        "documentType": "admin",
        "findBy": { "identityId": "$actorId" },
        "where": { "rank": { "in": [Value::U64(1), Value::Float(1.0)] } }
    }))
    .expect("the role reads");
    let refusal = compile_role(role.declaration(), PlatformVersion::latest())
        .expect("the latest protocol version selects a role compiler")
        .expect_err("a value written twice is refused");
    assert!(
        refusal
            .contains("breaks the shape of a reference at where.rank.in: two entries are the same"),
        "{refusal}"
    );
}
