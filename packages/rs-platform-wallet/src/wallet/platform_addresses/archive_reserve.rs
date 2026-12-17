//! What the row that pays the fee keeps for the archive fee, which Platform charges for the
//! bytes of a transition.

use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::LazyLock;

use dpp::address_funds::PlatformAddress;
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::fee::Credits;
#[cfg(test)]
use dpp::version::fee::v5::FEE_VERSION5;
use dpp::version::PlatformVersion;

use super::transfer::AutoSelectCandidates;
use crate::PlatformWalletError;

/// The archive fee of a transition spending a selection of inputs, worked out before the inputs
/// are signed.
///
/// `estimate_min_fee` counts inputs and outputs and not their bytes, and the network validates
/// with it, so the archive fee is added beside it here. The size of each input is measured once,
/// with its full witness, so that a fee can be asked for every selection tried.
pub(crate) struct ArchiveReserve<'v> {
    /// The size of the transition without inputs, and what each candidate adds to it.
    /// `None` where the version charges no archive fee.
    sizes: Option<(u64, BTreeMap<PlatformAddress, u64>)>,
    platform_version: &'v PlatformVersion,
}

#[cfg(test)]
impl ArchiveReserve<'static> {
    /// The reserve of a version that charges no archive fee.
    pub(crate) fn none() -> Self {
        Self {
            sizes: None,
            platform_version: PlatformVersion::first(),
        }
    }
}

impl<'v> ArchiveReserve<'v> {
    /// `size_of` gives the size of the transition spending the inputs it is given. It is not
    /// asked where `platform_version` charges no archive fee.
    pub(crate) fn new(
        candidates: &[(PlatformAddress, Credits)],
        size_of: impl Fn(&BTreeMap<PlatformAddress, Credits>) -> Result<usize, PlatformWalletError>,
        platform_version: &'v PlatformVersion,
    ) -> Result<Self, PlatformWalletError> {
        let sizes = if platform_version.dpp.methods.archive_fee.is_none() {
            None
        } else {
            let without_inputs = size_of(&BTreeMap::new())? as u64;
            let inputs = candidates
                .iter()
                .map(|(address, balance)| {
                    let with_input = size_of(&BTreeMap::from([(*address, *balance)]))? as u64;
                    Ok((*address, with_input.saturating_sub(without_inputs)))
                })
                .collect::<Result<_, PlatformWalletError>>()?;
            Some((without_inputs, inputs))
        };
        Ok(Self {
            sizes,
            platform_version,
        })
    }

    pub(crate) fn is_charged(&self) -> bool {
        self.sizes.is_some()
    }

    /// The archive fee of the transition spending `inputs`, all of them among the candidates.
    /// `Credits::MAX`, which no row can keep, when it cannot be worked out.
    pub(crate) fn for_inputs(&self, inputs: &AutoSelectCandidates) -> Credits {
        let Some((without_inputs, input_sizes)) = &self.sizes else {
            return 0;
        };
        inputs
            .iter()
            .try_fold(*without_inputs, |bytes, (address, _)| {
                bytes.checked_add(*input_sizes.get(address)?)
            })
            .map_or(Credits::MAX, |bytes| {
                archive_fee_of_size(bytes, self.platform_version)
            })
    }
}

/// The archive fee of a transition of `tx_bytes` bytes: 0 where `platform_version` charges none,
/// and `Credits::MAX` when it cannot be worked out.
pub(crate) fn archive_fee_of_size(tx_bytes: u64, platform_version: &PlatformVersion) -> Credits {
    archive_fee(
        ArchiveBytes {
            tx_bytes,
            ..Default::default()
        },
        platform_version,
    )
    .unwrap_or(Credits::MAX)
}

/// The latest version with the archive fee charged.
#[cfg(test)]
pub(crate) fn version_charging_archive_fee() -> PlatformVersion {
    let mut version = PlatformVersion::latest().clone();
    version.dpp.methods.archive_fee = Some(0);
    version.fee_version = FEE_VERSION5;
    version
}

/// The latest version with no archive fee charged, for tests of what a selection or a plan does
/// with a fee that depends on the number of inputs alone.
#[cfg(test)]
pub(crate) fn version_without_archive_fee() -> &'static PlatformVersion {
    static VERSION: LazyLock<PlatformVersion> = LazyLock::new(|| {
        let mut version = PlatformVersion::latest().clone();
        version.dpp.methods.archive_fee = None;
        version
    });
    &VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_not_ask_for_a_size_where_no_archive_fee_is_charged() {
        let candidates = vec![(PlatformAddress::P2pkh([1; 20]), 5)];
        let reserve = ArchiveReserve::new(
            &candidates,
            |_| unreachable!("no size is needed"),
            PlatformVersion::get(15).unwrap(),
        )
        .unwrap();
        assert!(!reserve.is_charged());
        assert_eq!(reserve.for_inputs(&candidates), 0);
    }

    #[test]
    fn should_charge_the_bytes_of_the_inputs_selected_and_no_others() {
        let version = version_charging_archive_fee();
        let (small, large) = (
            PlatformAddress::P2pkh([1; 20]),
            PlatformAddress::P2pqkh([2; 32]),
        );
        let size_of = |inputs: &BTreeMap<PlatformAddress, Credits>| {
            Ok(40
                + inputs
                    .keys()
                    .map(|a| if a.is_p2pqkh() { 5_000 } else { 100 })
                    .sum::<usize>())
        };
        let reserve = ArchiveReserve::new(&[(small, 1), (large, 1)], size_of, &version).unwrap();
        let per_byte = version.fee_version.archive.transaction_credit_per_byte;
        assert!(reserve.is_charged() && per_byte > 0);
        assert_eq!(reserve.for_inputs(&vec![(small, 1)]), 140 * per_byte);
        assert_eq!(
            reserve.for_inputs(&vec![(small, 1), (large, 1)]),
            5_140 * per_byte
        );
        let unknown = PlatformAddress::P2pkh([9; 20]);
        assert_eq!(reserve.for_inputs(&vec![(unknown, 1)]), Credits::MAX);
    }
}
