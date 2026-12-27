use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::fee::Credits;
use grovedb::Element;

pub(super) fn decode_archive_fee_sum_item(element: Element) -> Result<Credits, Error> {
    let Element::SumItem(value, _) = element else {
        return Err(Error::Drive(DriveError::CorruptedCodeExecution(
            "archive fees must be a sum item",
        )));
    };
    Credits::try_from(value).map_err(|_| {
        Error::Drive(DriveError::CorruptedCodeExecution(
            "archive fees cannot be negative",
        ))
    })
}
