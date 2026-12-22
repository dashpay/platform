//! A score board.
//!
//! The contract alone writes the scores. Everybody reads them as ordinary documents, with their
//! count and their sum proved by Platform's own index. Players comment on scores without
//! calling the contract, and a predicate keeps their comments polite.

#![no_std]

mod comments;
mod settings;

use dash_sdk_contract::prelude::*;
use points_interface::Points;
use settings::Settings;

/// The points one player has in one class.
#[persistent(collection = "score", write = "contract", deletable = false)]
#[index(name = "byClass", fields(class), count, sum = "points")]
#[index(name = "byPlayer", fields(player, class), unique)]
pub struct Score {
    #[document_id]
    pub id: DocumentId,
    #[field(position = 0, min_chars = 1, max_chars = 63)]
    pub class: String,
    #[field(position = 1, min = 0, max = 1_000_000)]
    pub points: i64,
    #[field(position = 2, immutable)]
    pub player: IdentityId,
}

impl Score {
    /// Adds points to a score. It is stored again because the method returned `Ok`.
    #[entry(name = "score.add")]
    pub fn add(&mut self, ctx: &mut Context, delta: i64) -> Result<()> {
        ensure!(ctx.calling_identity()? == self.player, Error::UNAUTHORIZED);
        self.points = counted(ctx, self.points, delta)?;
        Ok(())
    }

    /// Not an entry: only the code of this module can call it.
    pub fn is_high(&self) -> bool {
        self.points >= 100
    }
}

/// Starts a score for the caller.
#[entry(name = "score.create")]
pub fn create(ctx: &mut Context, class: String, points: i64) -> Result<DocumentId> {
    let player = ctx.calling_identity()?;
    let points = counted(ctx, 0, points)?;
    ctx.documents_mut::<Score>().insert(Score {
        id: DocumentId::UNSAVED,
        class,
        points,
        player,
    })
}

/// Adds a point to two scores, or to none of them.
#[entry(name = "score.addPair")]
pub fn add_pair(ctx: &mut Context, first: DocumentId, second: DocumentId) -> Result<()> {
    ctx.require_owner()?;
    for id in [first, second] {
        let points = ctx.documents::<Score>().load(id)?.points;
        let points = counted(ctx, points, 1)?;
        ctx.documents_mut::<Score>().edit(id, |score| {
            score.points = points;
            Ok(())
        })?;
    }
    Ok(())
}

/// How many scores a class has, and their sum, from one read of the index.
#[entry(name = "score.total")]
pub fn total(ctx: &Context, class: String) -> Result<CountAndSum> {
    ctx.documents::<Score>()
        .by_class()
        .eq(class)
        .count_and_sum()
}

/// The high scores of a player.
#[entry(name = "score.high")]
pub fn high(ctx: &Context, player: IdentityId) -> Result<Vec<DocumentId>> {
    let scores = ctx.documents::<Score>().by_player().eq(player).fetch()?;
    Ok(scores
        .iter()
        .filter(|score| score.is_high())
        .map(|score| score.id)
        .collect())
}

/// The methods another score board offers.
#[interface]
pub trait ScoreBoard {
    /// See [`total`].
    #[method(name = "score.total")]
    fn total(class: String) -> CountAndSum;
}

/// The total of a class here and on another score board, which can be of any version that has
/// the method.
#[entry(name = "score.combined")]
pub fn combined(ctx: &mut Context, other: ContractId, class: String) -> Result<CountAndSum> {
    let here = total(ctx, class.clone())?;
    let there = ScoreBoard::contract(other).total(ctx, class)?;
    Ok(CountAndSum {
        count: here
            .count
            .checked_add(there.count)
            .ok_or(Error::ARITHMETIC)?,
        sum: here.sum.checked_add(there.sum).ok_or(Error::ARITHMETIC)?,
    })
}

/// Counts points by the rules of the module `points`.
fn counted(ctx: &mut Context, current: i64, delta: i64) -> Result<i64> {
    let limit = ctx.singleton::<Settings>().load()?.max_points;
    Points::module("points").add_points(ctx, current, delta, limit)
}
