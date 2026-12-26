//! Comments, which players write as documents of their own.

use crate::Score;
use dash_sdk_contract::declare::{CollectionSpec, IndexSpec};
use dash_sdk_contract::prelude::*;

/// A comment on a score.
#[persistent(collection = "comment", configure = configure)]
pub struct Comment {
    #[document_id]
    pub id: DocumentId,
    #[field(position = 0, immutable)]
    pub score: DocumentId,
    #[field(position = 1, min_chars = 1, max_chars = 280)]
    pub text: String,
}

/// What the attributes have no option for, by the names of Platform's document schema.
fn configure(comments: CollectionSpec) -> CollectionSpec {
    comments
        .field_option(
            "score",
            "refersTo",
            r#"{"type": "permanentDocument", "documentType": "score"}"#,
        )
        .system_field("$createdAt")
        .index(IndexSpec::new("byScore", &["score", "$createdAt"]))
}

/// The comment is written in capital letters only.
pub const SHOUTING: Error = Error::new(100, "do not shout");
/// The score is nothing to comment on yet.
pub const NO_POINTS: Error = Error::new(101, "the score has no points");

/// Lets a comment through if it does not shout and its score has points.
#[predicate(actions(create, replace), max_units = 1_000_000)]
pub fn polite(ctx: &Context, write: &Write<Comment>) -> Result<()> {
    let Some(comment) = &write.new else {
        return Ok(());
    };
    ensure!(!shouts(&comment.text), SHOUTING);
    let score = ctx.documents::<Score>().load(comment.score)?;
    ensure!(score.points > 0, NO_POINTS);
    Ok(())
}

fn shouts(text: &str) -> bool {
    text.chars().any(char::is_uppercase) && !text.chars().any(char::is_lowercase)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_tell_shouting_from_speaking() {
        assert!(shouts("WHAT A SCORE!"));
        assert!(!shouts("What a score!"));
        assert!(!shouts("100 : 99"));
    }
}
