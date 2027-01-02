//! Counts how often it was called.

#![no_std]

use dash_sdk_contract::prelude::*;

/// The count. There is one document of this type, which only this code writes and everybody can
/// read.
#[persistent(collection = "count", singleton)]
#[derive(Default)]
pub struct Count {
    #[document_id]
    pub id: DocumentId,
    #[field(position = 0)]
    pub value: u32,
}

/// Counts a call, and returns how many there were.
#[entry(name = "count.add")]
pub fn add(ctx: &mut Context) -> Result<u32> {
    ctx.singleton_mut::<Count>().edit(|count| {
        count.value = count.value.checked_add(1).ok_or(Error::ARITHMETIC)?;
        Ok(count.value)
    })
}

/// Returns how many calls there were.
#[entry(name = "count.get")]
pub fn get(ctx: &Context) -> Result<u32> {
    Ok(ctx.singleton::<Count>().load()?.value)
}
