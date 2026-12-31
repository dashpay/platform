//! Field presence distinguishes historical finalized epochs from V1 with zero archive fees.
#![cfg(all(
    feature = "platform",
    any(feature = "client", feature = "server", target_arch = "wasm32")
))]

use dapi_grpc::platform::v0::get_finalized_epoch_infos_response::get_finalized_epoch_infos_response_v0::FinalizedEpochInfo;
use dapi_grpc::Message;

#[test]
fn should_preserve_archive_field_presence_on_the_wire() {
    let historical = [0x08, 1];
    let zero_fees = [0x08, 1, 0x70, 0, 0x78, 0];
    for (wire, expected) in [
        (historical.as_slice(), None),
        (zero_fees.as_slice(), Some(0)),
    ] {
        let epoch = FinalizedEpochInfo::decode(wire).unwrap();
        assert_eq!(epoch.total_distributed_archive_fees, expected);
        assert_eq!(epoch.total_created_archive_fees, expected);
        assert_eq!(epoch.encode_to_vec(), wire);
    }
}
