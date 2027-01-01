//! Aiming for a yaku chosen from the starting hand (#401).
//!
//! Without this, the CPU builds whatever its tiles suggest and waits for a
//! yaku to turn up. With [`HeuristicGroup::YakuAim`] (strong and up), it
//! picks one yaku from the starting hand and its first draw, keeps it for
//! the rest of the hand, and discards and calls toward it. With
//! [`HeuristicGroup::FormAim`], seven pairs and Thirteen Orphans, once
//! chosen, are kept the same way. Both groups are off by default: neither
//! improved the average placement (see
//! [`HeuristicGroup::OFF_BY_DEFAULT`]).
//!
//! The core crate measures shanten per form only, so the distance to a
//! yaku is measured here: the usual decomposition into melds, partial
//! melds and a pair, counting only the blocks the yaku allows.

use mahjong_core::hand_info::meld::{Meld, MeldType};
use mahjong_core::tile::Tile;
use mahjong_core::winning_hand::name::Form;

use super::client::CpuConfig;
use super::defense::ORPHAN_TYPES;
use super::evaluator::DiscardCandidate;
use super::heuristics::{
    CallContext, DiscardContext, HeuristicGroup, preferred_form, too_few_orphans,
};
use super::state::CpuGameState;

/// A yaku the CPU can aim for from the start (#401). Suits are 0
/// (characters), 1 (circles) and 2 (bamboo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetYaku {
    /// Half Flush (混一色) in a suit
    HalfFlush(u8),
    /// Full Flush (清一色) in a suit
    FullFlush(u8),
    /// All Triplets (対々和)
    AllTriplets,
    /// Mixed Triple Sequence (三色同順) from a rank, 0 for 123
    MixedTriple(u8),
    /// Pure Straight (一気通貫) in a suit
    PureStraight(u8),
    /// Half Outside Hand (混全帯么九)
    OutsideHand,
    /// Fully Outside Hand (純全帯么九)
    PureOutsideHand,
}

impl TargetYaku {
    /// Every target, in the order ties are broken: the more valuable first.
    const ALL: [TargetYaku; 19] = [
        TargetYaku::FullFlush(0),
        TargetYaku::FullFlush(1),
        TargetYaku::FullFlush(2),
        TargetYaku::HalfFlush(0),
        TargetYaku::HalfFlush(1),
        TargetYaku::HalfFlush(2),
        TargetYaku::PureOutsideHand,
        TargetYaku::AllTriplets,
        TargetYaku::MixedTriple(0),
        TargetYaku::MixedTriple(1),
        TargetYaku::MixedTriple(2),
        TargetYaku::MixedTriple(3),
        TargetYaku::MixedTriple(4),
        TargetYaku::MixedTriple(5),
        TargetYaku::MixedTriple(6),
        TargetYaku::PureStraight(0),
        TargetYaku::PureStraight(1),
        TargetYaku::PureStraight(2),
        TargetYaku::OutsideHand,
    ];
}

/// What a hand is aiming for, decided once per hand (#401).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aim {
    /// No yaku in particular: build whatever the tiles suggest.
    Free,
    /// A yaku chosen from the starting hand.
    Yaku(TargetYaku),
    /// Seven pairs, kept once chosen.
    SevenPairs,
    /// Thirteen Orphans, kept once chosen.
    ThirteenOrphans,
}

/// The furthest a target may be from tenpai, in shanten, when the aim is
/// chosen. A target is also chosen only when it is as near as the plain
/// shanten, so the aim never slows the hand down at the start. The first
/// version took targets one step behind the plain shanten at any distance
/// and was far weaker: 0.63 worse in average placement (#401).
const AIM_MAX_SHANTEN: u32 = 2;

/// Penalty per step a discard leaves the hand behind on its target.
/// Equal to the weight of a shanten step, so the target's distance replaces
/// the plain shanten in the discard choice.
const AIM_WEIGHT: f64 = 100.0;

/// Steps charged for a discard after which the target cannot be made.
const AIM_LOST_STEPS: i32 = 4;

/// The aim for this decision: chosen on the first decision of the hand,
/// then kept until it cannot be made (#401).
///
/// A target is dropped only once a tile it needs is gone (all four
/// visible, our own hand included, as in #161) or a call has ruled it
/// out; a dropped aim leaves the hand building freely. With
/// [`HeuristicGroup::FormAim`], a free hand still locks seven pairs or
/// Thirteen Orphans when the route choice picks one.
pub(crate) fn next_aim(state: &CpuGameState, config: &CpuConfig) -> Aim {
    let (hand, melds) = own_tiles(state);
    let visible = state.visible_tile_counts();
    match state.aim {
        None => choose_aim(state, config, &hand, &melds, &visible),
        Some(Aim::Yaku(target)) => {
            if target_cost(target, &hand, &melds, &visible).is_some() {
                Aim::Yaku(target)
            } else {
                Aim::Free
            }
        }
        Some(Aim::SevenPairs) if melds.is_empty() && seven_pairs_alive(&hand, &visible) => {
            Aim::SevenPairs
        }
        Some(Aim::ThirteenOrphans) if melds.is_empty() && orphans_alive(&hand, &visible) => {
            Aim::ThirteenOrphans
        }
        Some(Aim::Free) => locked_form(state, config).unwrap_or(Aim::Free),
        Some(Aim::SevenPairs | Aim::ThirteenOrphans) => Aim::Free,
    }
}

/// The aim chosen from the starting hand: seven pairs or Thirteen Orphans
/// when the route choice picks them ([`HeuristicGroup::FormAim`]), else
/// the nearest target, the more valuable first, that is as near as the
/// plain shanten and at most [`AIM_MAX_SHANTEN`] from tenpai
/// ([`HeuristicGroup::YakuAim`]), else none.
fn choose_aim(
    state: &CpuGameState,
    config: &CpuConfig,
    hand: &[Tile],
    melds: &[Meld],
    visible: &[u8; 34],
) -> Aim {
    if let Some(form) = locked_form(state, config) {
        return form;
    }
    if !config.uses(HeuristicGroup::YakuAim) {
        return Aim::Free;
    }
    let plain = tiles_to_win(
        &counts_of(hand),
        4 - melds.len() as u32,
        Shape::Any,
        visible,
    );
    TargetYaku::ALL
        .iter()
        .filter_map(|&target| {
            let cost = target_cost(target, hand, melds, visible)?;
            (cost <= plain && cost <= AIM_MAX_SHANTEN + 1).then_some((cost, target))
        })
        .min_by_key(|&(cost, _)| cost)
        .map_or(Aim::Free, |(_, target)| Aim::Yaku(target))
}

/// Seven pairs or Thirteen Orphans when the route choice picks one, with
/// [`HeuristicGroup::FormAim`].
fn locked_form(state: &CpuGameState, config: &CpuConfig) -> Option<Aim> {
    if !config.uses(HeuristicGroup::FormAim) {
        return None;
    }
    let mut form = preferred_form(state, config.uses(HeuristicGroup::Kokushi));
    if form == Form::ThirteenOrphans && too_few_orphans(state, config) {
        form = preferred_form(state, false);
    }
    match form {
        Form::SevenPairs => Some(Aim::SevenPairs),
        Form::ThirteenOrphans => Some(Aim::ThirteenOrphans),
        _ => None,
    }
}

/// The aim the heuristics act on: `None` below strong, with its group
/// switched off, or without an aim.
pub(crate) fn active_aim(state: &CpuGameState, config: &CpuConfig) -> Option<Aim> {
    let aim = state.aim?;
    let group = match aim {
        Aim::Free => return None,
        Aim::Yaku(_) => HeuristicGroup::YakuAim,
        Aim::SevenPairs | Aim::ThirteenOrphans => HeuristicGroup::FormAim,
    };
    config.applies(group).then_some(aim)
}

/// Whether the CPU chooses an aim at all: strong and up, with either
/// group switched on.
pub(crate) fn aims(config: &CpuConfig) -> bool {
    config.uses(HeuristicGroup::YakuAim) || config.uses(HeuristicGroup::FormAim)
}

/// Whether a call keeps the aim: `None` without one, `Some(false)` for a
/// call that rules it out (any call on seven pairs or Thirteen Orphans).
pub(crate) fn call_keeps_aim(
    ctx: &CallContext,
    hand_after: &[Tile],
    melds_after: &[Meld],
) -> Option<bool> {
    match active_aim(ctx.state, ctx.config)? {
        Aim::Yaku(target) => Some(
            target_cost(
                target,
                hand_after,
                melds_after,
                &ctx.state.visible_tile_counts(),
            )
            .is_some(),
        ),
        Aim::SevenPairs | Aim::ThirteenOrphans => Some(false),
        Aim::Free => None,
    }
}

/// The route [`HeuristicGroup::RouteLock`] follows under an aim: the
/// locked form, or the standard form for a yaku.
pub(crate) fn aimed_form(state: &CpuGameState, config: &CpuConfig) -> Option<Form> {
    match active_aim(state, config)? {
        Aim::SevenPairs => Some(Form::SevenPairs),
        Aim::ThirteenOrphans => Some(Form::ThirteenOrphans),
        Aim::Yaku(_) => Some(Form::Normal),
        Aim::Free => None,
    }
}

/// Discard adjustment toward the target: each step the discard leaves the
/// target behind the plain shanten costs [`AIM_WEIGHT`] (#401).
pub(crate) fn yaku_aim_penalty(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    let Some(Aim::Yaku(target)) = active_aim(ctx.state, ctx.config) else {
        return 0.0;
    };
    if !ctx.attacking {
        return 0.0;
    }
    let (mut hand, melds) = own_tiles(ctx.state);
    let Some(pos) = hand.iter().position(|t| *t == c.tile) else {
        return 0.0;
    };
    hand.remove(pos);
    let shanten = c.shanten.as_i32();
    let target = target_cost(target, &hand, &melds, &ctx.state.visible_tile_counts())
        .map_or(shanten + AIM_LOST_STEPS, |cost| cost as i32 - 1);
    -AIM_WEIGHT * f64::from((target - shanten).max(0))
}

/// The concealed tiles, the drawn tile included, and the melds.
fn own_tiles(state: &CpuGameState) -> (Vec<Tile>, Vec<Meld>) {
    let mut hand = state.my_hand.clone();
    hand.extend(state.my_drawn);
    (hand, state.my_melds_for_analysis())
}

fn counts_of(hand: &[Tile]) -> [u8; 34] {
    let mut counts = [0u8; 34];
    for t in hand {
        counts[t.get() as usize] += 1;
    }
    counts
}

/// Seven pairs stays possible while the pairs and the singles with a copy
/// left still make seven.
fn seven_pairs_alive(hand: &[Tile], visible: &[u8; 34]) -> bool {
    let counts = counts_of(hand);
    let pairs = counts.iter().filter(|&&c| c >= 2).count();
    let live_singles = (0..34)
        .filter(|&t| counts[t] == 1 && visible[t] < 4)
        .count();
    pairs + live_singles >= 7
}

/// Thirteen Orphans stays possible while no missing orphan is gone.
fn orphans_alive(hand: &[Tile], visible: &[u8; 34]) -> bool {
    let counts = counts_of(hand);
    !ORPHAN_TYPES
        .iter()
        .any(|&t| counts[t as usize] == 0 && visible[t as usize] >= 4)
}

/// Tiles still needed to complete `target`, or `None` when it cannot be
/// made: a meld rules it out, or a tile it needs is gone.
///
/// `hand` is the concealed part, 13 or 14 tiles counting each meld as
/// three; the result less one is the target's shanten.
pub(crate) fn target_cost(
    target: TargetYaku,
    hand: &[Tile],
    melds: &[Meld],
    visible: &[u8; 34],
) -> Option<u32> {
    let counts = counts_of(hand);
    let shape = match target {
        TargetYaku::HalfFlush(suit) => Shape::Flush {
            suit: suit as usize,
            honours: true,
        },
        TargetYaku::FullFlush(suit) => Shape::Flush {
            suit: suit as usize,
            honours: false,
        },
        TargetYaku::AllTriplets => Shape::Triplets,
        TargetYaku::OutsideHand | TargetYaku::PureOutsideHand => Shape::Outside {
            honours: target == TargetYaku::OutsideHand,
            needs_sequence: !melds.iter().any(|m| m.category == MeldType::Chi),
        },
        TargetYaku::MixedTriple(rank) => {
            let r = rank as usize;
            return pattern_cost(
                [
                    [r, r + 1, r + 2],
                    [r + 9, r + 10, r + 11],
                    [r + 18, r + 19, r + 20],
                ],
                &counts,
                melds,
                visible,
            );
        }
        TargetYaku::PureStraight(suit) => {
            let s = suit as usize * 9;
            return pattern_cost(
                [
                    [s, s + 1, s + 2],
                    [s + 3, s + 4, s + 5],
                    [s + 6, s + 7, s + 8],
                ],
                &counts,
                melds,
                visible,
            );
        }
    };
    melds
        .iter()
        .all(|m| shape.allows(meld_block(m), visible))
        .then(|| tiles_to_win(&counts, 4 - melds.len() as u32, shape, visible))
        .filter(|&cost| cost != u32::MAX)
}

/// Cost of a yaku made of three fixed sequences: the sequences' missing
/// tiles plus what the rest needs for the last meld and the pair. Every
/// called sequence must belong to the pattern, with at most one other
/// meld; a missing tile with all four copies visible rules it out. The
/// missing tiles are set aside before the rest is scored, which counts
/// only blocks that can still be completed.
fn pattern_cost(
    pattern: [[usize; 3]; 3],
    counts: &[u8; 34],
    melds: &[Meld],
    visible: &[u8; 34],
) -> Option<u32> {
    let mut called = [false; 3];
    let mut others = 0;
    for meld in melds {
        let slot = match meld_block(meld) {
            Block::Sequence(start) => (0..3).find(|&i| !called[i] && pattern[i][0] == start),
            _ => None,
        };
        match slot {
            Some(i) => called[i] = true,
            None => others += 1,
        }
    }
    if others > 1 {
        return None;
    }
    let mut rest = *counts;
    let mut taken = *visible;
    let mut missing = 0;
    for (i, sequence) in pattern.iter().enumerate() {
        if called[i] {
            continue;
        }
        for &t in sequence {
            if rest[t] > 0 {
                rest[t] -= 1;
            } else if visible[t] >= 4 {
                return None;
            } else {
                missing += 1;
                taken[t] += 1;
            }
        }
    }
    let cost = tiles_to_win(&rest, 1 - others, Shape::Live, &taken);
    if cost == u32::MAX {
        return None;
    }
    Some(missing + cost)
}

/// A block of a hand decomposition. Tiles are tile types as indices.
#[derive(Debug, Clone, Copy)]
enum Block {
    Triplet(usize),
    Sequence(usize),
    /// The pair as the head
    Head(usize),
    /// A pair waiting for its third tile
    PairPart(usize),
    /// Two tiles of a sequence, the lower one first
    Partial(usize, usize),
}

fn meld_block(meld: &Meld) -> Block {
    let low = meld.tiles.iter().map(Tile::get).min().unwrap_or(0) as usize;
    if meld.category == MeldType::Chi {
        Block::Sequence(low)
    } else {
        Block::Triplet(low)
    }
}

/// Which blocks and loose tiles a target lets the hand keep.
#[derive(Debug, Clone, Copy)]
enum Shape {
    /// Every block: the plain standard form.
    Any,
    /// Every block that can still be completed: the rest of a fixed
    /// pattern.
    Live,
    /// One suit, with or without honours.
    Flush { suit: usize, honours: bool },
    /// Triplets and the pair.
    Triplets,
    /// A terminal, or an honour where allowed, in every block, and a
    /// sequence among them; `needs_sequence` while no called meld is one.
    Outside { honours: bool, needs_sequence: bool },
}

impl Shape {
    /// Whether the shape allows the block. Every shape but [`Shape::Any`]
    /// also needs a pair part or a partial meld to have a tile that
    /// completes it with a copy left.
    fn allows(self, block: Block, visible: &[u8; 34]) -> bool {
        let fits = match self {
            Shape::Any | Shape::Live => true,
            Shape::Flush { suit, honours } => {
                let keeps = |t: usize| {
                    if t >= Tile::Z1 as usize {
                        honours
                    } else {
                        t / 9 == suit
                    }
                };
                match block {
                    Block::Triplet(t) | Block::Head(t) | Block::PairPart(t) => keeps(t),
                    Block::Sequence(t) => keeps(t) && keeps(t + 2),
                    Block::Partial(a, b) => keeps(a) && keeps(b),
                }
            }
            Shape::Triplets => matches!(
                block,
                Block::Triplet(_) | Block::Head(_) | Block::PairPart(_)
            ),
            Shape::Outside { honours, .. } => match block {
                Block::Triplet(t) | Block::Head(t) | Block::PairPart(t) => {
                    if t >= Tile::Z1 as usize {
                        honours
                    } else {
                        t % 9 == 0 || t % 9 == 8
                    }
                }
                Block::Sequence(t) => t % 9 == 0 || t % 9 == 6,
                // 12, 13, 23 complete to 123 and 78, 79, 89 to 789, each
                // with the one tile it lacks, which needs a copy left.
                Block::Partial(a, b) => {
                    let (low, high) = (a % 9, b % 9);
                    let lacking = if high <= 2 {
                        3 - low - high
                    } else if low >= 6 {
                        21 - low - high
                    } else {
                        return false;
                    };
                    visible[a - low + lacking] < 4
                }
            },
        };
        fits && (matches!(self, Shape::Any) || completes(block, visible))
    }
}

/// Whether a block can still be completed: a pair part with a copy of its
/// kind left, a partial meld with a copy left of a tile that completes it.
fn completes(block: Block, visible: &[u8; 34]) -> bool {
    let live = |t: usize| visible[t] < 4;
    match block {
        Block::PairPart(t) => live(t),
        Block::Partial(a, b) if b == a + 2 => live(a + 1),
        Block::Partial(a, _) => (a % 9 >= 1 && live(a - 1)) || (a % 9 <= 6 && live(a + 2)),
        Block::Triplet(_) | Block::Sequence(_) | Block::Head(_) => true,
    }
}

/// Tiles still needed to complete `need` melds and a pair from `counts`,
/// using only blocks `shape` allows; `u32::MAX` when it cannot be done.
///
/// Each meld still to make costs one tile from a partial meld, two from a
/// loose tile, and three from nothing; the pair costs one from a loose tile
/// and two from nothing. With every block allowed, this less one is the
/// plain standard-form shanten. The other shapes count only what can still
/// be made: see [`Search::rest_cost`]. An outside hand that still lacks a
/// sequence makes one of its melds 123 or 789 first.
fn tiles_to_win(counts: &[u8; 34], need: u32, shape: Shape, visible: &[u8; 34]) -> u32 {
    let mut search = Search {
        shape,
        visible,
        need,
        best: u32::MAX,
    };
    let mut counts = *counts;
    let start = Progress {
        melds: 0,
        partials: 0,
        head: false,
        loose: [0; 34],
        sequence: false,
    };
    search.run(&mut counts, 0, start);
    search.best
}

/// The lowest tiles of the outside sequences: 123 and 789 in each suit.
const OUTSIDE_SEQUENCE_STARTS: [usize; 6] = [0, 6, 9, 15, 18, 24];

#[derive(Debug, Clone, Copy)]
struct Progress {
    melds: u32,
    partials: u32,
    head: bool,
    /// Tiles left loose, by kind
    loose: [u8; 34],
    /// Whether a sequence, or two tiles of one, is among the blocks
    sequence: bool,
}

struct Search<'a> {
    shape: Shape,
    visible: &'a [u8; 34],
    need: u32,
    best: u32,
}

impl Search<'_> {
    fn cost(&self, p: Progress) -> u32 {
        let empty = self.need - p.melds - p.partials;
        if let Shape::Any = self.shape {
            let head_missing = u32::from(!p.head);
            let loose: u32 = p.loose.iter().map(|&c| u32::from(c)).sum();
            return p.partials + 3 * empty + 2 * head_missing - loose.min(empty + head_missing);
        }
        let needs_sequence = matches!(
            self.shape,
            Shape::Outside {
                needs_sequence: true,
                ..
            }
        ) && !p.sequence;
        if !needs_sequence {
            return self
                .rest_cost(&p.loose, self.visible, empty, p.head)
                .map_or(u32::MAX, |rest| p.partials + rest);
        }
        // Without a sequence among the blocks, a meld still to make has to
        // be one: 123 or 789 of a suit. It takes the loose tiles that go
        // into it and draws the others, which need copies left, before the
        // rest is scored. With no meld left to make, other decompositions
        // free tiles for it.
        if empty == 0 {
            return u32::MAX;
        }
        OUTSIDE_SEQUENCE_STARTS
            .iter()
            .filter_map(|&low| {
                let mut loose = p.loose;
                let mut taken = *self.visible;
                let mut draws = 0;
                for t in low..low + 3 {
                    if loose[t] > 0 {
                        loose[t] -= 1;
                    } else if taken[t] < 4 {
                        taken[t] += 1;
                        draws += 1;
                    } else {
                        return None;
                    }
                }
                self.rest_cost(&loose, &taken, empty - 1, p.head)
                    .map(|rest| p.partials + draws + rest)
            })
            .min()
            .unwrap_or(u32::MAX)
    }

    /// Tiles for `melds` melds still to make and the head, unless `head`
    /// is in place, from the `loose` tiles, drawing only copies not
    /// `taken`. A loose tile takes one tile off a meld when it can still
    /// become one the shape allows, or off the head when a copy of it is
    /// left; without one, the head takes two copies of a kind the shape
    /// allows. `None` when no head can be made. Draws for different melds
    /// are not set aside against each other.
    fn rest_cost(&self, loose: &[u8; 34], taken: &[u8; 34], melds: u32, head: bool) -> Option<u32> {
        let credit = |loose: &[u8; 34], taken: &[u8; 34]| {
            (0..34)
                .filter(|&t| loose[t] > 0 && self.can_meld(t, taken))
                .map(|t| u32::from(loose[t]))
                .sum::<u32>()
                .min(melds)
        };
        if head {
            return Some(3 * melds - credit(loose, taken));
        }
        let head_allowed = |t: usize| self.shape.allows(Block::Head(t), taken);
        let mut best = (0..34)
            .any(|t| head_allowed(t) && taken[t] <= 2)
            .then(|| 3 * melds + 2 - credit(loose, taken));
        for t in (0..34).filter(|&t| loose[t] > 0 && head_allowed(t) && taken[t] < 4) {
            let mut rest = *loose;
            rest[t] -= 1;
            let mut after = *taken;
            after[t] += 1;
            let cost = 3 * melds + 1 - credit(&rest, &after);
            best = Some(best.map_or(cost, |b| b.min(cost)));
        }
        best
    }

    /// Whether a loose `t` can still become a meld the shape allows,
    /// drawing only copies not `taken`.
    fn can_meld(&self, t: usize, taken: &[u8; 34]) -> bool {
        if self.shape.allows(Block::Triplet(t), taken) && taken[t] <= 2 {
            return true;
        }
        if t >= Tile::Z1 as usize {
            return false;
        }
        let rank = t % 9;
        (rank.saturating_sub(2)..=rank.min(6)).any(|low_rank| {
            let low = t - rank + low_rank;
            self.shape.allows(Block::Sequence(low), taken)
                && (low..low + 3).all(|u| u == t || taken[u] < 4)
        })
    }

    fn run(&mut self, counts: &mut [u8; 34], from: usize, p: Progress) {
        let Some(t) = (from..34).find(|&t| counts[t] > 0) else {
            self.best = self.best.min(self.cost(p));
            return;
        };
        let room = p.melds + p.partials < self.need;
        let suited = t < Tile::Z1 as usize;
        let rank = t % 9;
        let allows = |block| self.shape.allows(block, self.visible);
        let mut tries: [Option<(Block, Progress)>; 6] = [None; 6];
        let meld = Progress {
            melds: p.melds + 1,
            ..p
        };
        let sequence = Progress {
            sequence: true,
            ..meld
        };
        let partial = Progress {
            partials: p.partials + 1,
            ..p
        };
        let partial_sequence = Progress {
            sequence: true,
            ..partial
        };
        if room && counts[t] >= 3 && allows(Block::Triplet(t)) {
            tries[0] = Some((Block::Triplet(t), meld));
        }
        if room
            && suited
            && rank <= 6
            && counts[t + 1] > 0
            && counts[t + 2] > 0
            && allows(Block::Sequence(t))
        {
            tries[1] = Some((Block::Sequence(t), sequence));
        }
        if !p.head && counts[t] >= 2 && allows(Block::Head(t)) {
            tries[2] = Some((Block::Head(t), Progress { head: true, ..p }));
        }
        if room && counts[t] >= 2 && allows(Block::PairPart(t)) {
            tries[3] = Some((Block::PairPart(t), partial));
        }
        if room && suited && rank <= 7 && counts[t + 1] > 0 && allows(Block::Partial(t, t + 1)) {
            tries[4] = Some((Block::Partial(t, t + 1), partial_sequence));
        }
        if room && suited && rank <= 6 && counts[t + 2] > 0 && allows(Block::Partial(t, t + 2)) {
            tries[5] = Some((Block::Partial(t, t + 2), partial_sequence));
        }
        for (block, next) in tries.into_iter().flatten() {
            let tiles = block_tiles(block);
            for &u in tiles.iter().flatten() {
                counts[u] -= 1;
            }
            self.run(counts, t, next);
            for &u in tiles.iter().flatten() {
                counts[u] += 1;
            }
        }
        // Or leave one copy loose.
        counts[t] -= 1;
        let mut loose = p;
        loose.loose[t] += 1;
        self.run(counts, t, loose);
        counts[t] += 1;
    }
}

fn block_tiles(block: Block) -> [Option<usize>; 3] {
    match block {
        Block::Triplet(t) => [Some(t); 3],
        Block::Sequence(t) => [Some(t), Some(t + 1), Some(t + 2)],
        Block::Head(t) | Block::PairPart(t) => [Some(t), Some(t), None],
        Block::Partial(a, b) => [Some(a), Some(b), None],
    }
}

#[cfg(test)]
#[path = "aim_tests.rs"]
mod tests;
