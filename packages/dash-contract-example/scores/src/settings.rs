//! What the owner of the score board can change.

use dash_sdk_contract::prelude::*;

/// The settings. There is one document of this type, which only code writes.
#[persistent(collection = "settings", singleton)]
pub struct Settings {
    #[document_id]
    pub id: DocumentId,
    #[field(position = 0, name = "maxPoints", min = 1, max = 1_000_000)]
    pub max_points: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            id: DocumentId::UNSAVED,
            max_points: 1_000,
        }
    }
}

/// Changes the most points a score can have. Scores above it stay as they are.
#[entry(name = "settings.setMaxPoints")]
pub fn set_max_points(ctx: &mut Context, max_points: i64) -> Result<()> {
    ctx.require_owner()?;
    ctx.singleton_mut::<Settings>().edit(|settings| {
        settings.max_points = max_points;
        Ok(())
    })
}
