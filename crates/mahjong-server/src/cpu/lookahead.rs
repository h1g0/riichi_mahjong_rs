//! What a hand near tenpai can still win.
//!
//! [`evaluator`](super::evaluator) rates a hand as it is. This plays its
//! useful draws out to tenpai and adds up what the tenpais win, so that a
//! discard is judged by the hands it leads to.

use std::collections::BTreeMap;

use mahjong_core::hand_info::hand_analyzer::calc_shanten_number_of_counts;
use mahjong_core::hand_info::meld::{Meld, MeldFrom};
use mahjong_core::tile::{Tile, TileSummarize, TileType};

use super::heuristics::{RiichiTiming, estimate_ron_points};
use super::state::CpuGameState;

/// Adds up the points that hands our tiles lead to can win.
///
/// One of these serves every discard of a turn: discards made in another
/// order lead to the same hands, whose sums are kept.
pub(crate) struct Lookahead<'a> {
    state: &'a CpuGameState,
    melds: Vec<Meld>,
    /// Our tiles now, melds aside.
    held: TileSummarize,
    /// The tiles visible to us now, our own included.
    visible: [u8; 34],
    /// The kinds we have discarded this hand.
    discarded: [bool; 34],
    riichi: RiichiTiming,
    known: BTreeMap<Vec<Tile>, f64>,
}

impl<'a> Lookahead<'a> {
    /// For the discards of this turn that leave the hand `steps` draws from
    /// tenpai.
    pub(crate) fn new(state: &'a CpuGameState, steps: usize) -> Self {
        let melds = state.my_melds_for_analysis();
        // The riichi needs a draw after it, and 1,000 points.
        let riichi = if melds.iter().all(|meld| meld.from == MeldFrom::Myself)
            && state.my_score() >= 1000
            && state.remaining_tiles >= (steps + 1) * state.player_count()
        {
            RiichiTiming::Later
        } else {
            RiichiTiming::Never
        };
        let mut discarded = [false; 34];
        for tile in state.my_discards() {
            discarded[tile.get() as usize] = true;
        }
        Lookahead {
            state,
            melds,
            held: count(state.my_hand.iter().chain(&state.my_drawn)),
            visible: state.visible_tile_counts(),
            discarded,
            riichi,
            known: BTreeMap::new(),
        }
    }

    /// Sums the points that `hand`, the 13 tiles (melds aside) left after a
    /// discard, can win over every run of draws that each advance it and
    /// then win.
    ///
    /// Each run counts once for every way to draw it, that is, for the
    /// product of the copies left of its tiles. After each draw the best
    /// discard is made. The wins are by ron, with a riichi where the hand
    /// can declare one, so an open tenpai without a yaku wins nothing, and
    /// neither does a furiten one.
    pub(crate) fn points(&mut self, mut hand: Vec<Tile>) -> f64 {
        hand.sort();
        if let Some(&points) = self.known.get(&hand) {
            return points;
        }
        let mut counts = count(&hand);
        let shanten = self.shanten(&counts);
        // The kinds that advance the hand, of a tenpai its waits.
        let mut useful = Vec::new();
        for kind in 0..34 {
            counts[kind] += 1;
            if self.shanten(&counts) < shanten {
                useful.push(kind);
            }
            counts[kind] -= 1;
        }
        let mut total = 0.0;
        if shanten > 0 || !self.is_furiten(&useful, &counts) {
            for kind in useful {
                // What the hand holds more of than now, it has drawn.
                let drawn = counts[kind].saturating_sub(self.held[kind]);
                let left = 4_u32.saturating_sub(u32::from(self.visible[kind]) + drawn);
                if left == 0 {
                    continue;
                }
                let tile = kind as TileType;
                let points = if shanten == 0 {
                    self.points_of_win(&hand, tile)
                } else {
                    counts[kind] += 1;
                    let points = self.points_after_draw(&hand, tile, &mut counts, shanten - 1);
                    counts[kind] -= 1;
                    points
                };
                total += f64::from(left) * points;
            }
        }
        self.known.insert(hand, total);
        total
    }

    /// Whether we have discarded one of the `waits` of the tenpai `counts`,
    /// which rules out a ron on all of them, or do so on the way to it. The
    /// shortest way never discards a draw nor draws a discard again, so
    /// those are the kinds that the tenpai holds less of than we do now.
    fn is_furiten(&self, waits: &[usize], counts: &TileSummarize) -> bool {
        waits
            .iter()
            .any(|&kind| self.discarded[kind] || counts[kind] < self.held[kind])
    }

    fn points_of_win(&self, tenpai: &[Tile], win: TileType) -> f64 {
        let points = estimate_ron_points(self.state, tenpai, &self.melds, win, self.riichi);
        f64::from(points.unwrap_or(0))
    }

    /// The most points among the discards that keep the shanten after `hand`
    /// drew `drawn`; `counts` counts both.
    fn points_after_draw(
        &mut self,
        hand: &[Tile],
        drawn: TileType,
        counts: &mut TileSummarize,
        shanten: i32,
    ) -> f64 {
        let mut best = 0.0_f64;
        // The hand is sorted, a red five after the plain ones: the first of
        // a kind is the one to discard. The drawn tile itself goes nowhere,
        // or the draw would not have advanced the hand.
        for (index, tile) in hand.iter().enumerate() {
            let kind = tile.get() as usize;
            if index > 0 && hand[index - 1].get() == tile.get() {
                continue;
            }
            counts[kind] -= 1;
            if self.shanten(counts) == shanten {
                let mut left = hand.to_vec();
                left[index] = Tile::new(drawn);
                best = best.max(self.points(left));
            }
            counts[kind] += 1;
        }
        best
    }

    fn shanten(&self, counts: &TileSummarize) -> i32 {
        calc_shanten_number_of_counts(counts, self.melds.len()).as_i32()
    }
}

fn count<'a>(tiles: impl IntoIterator<Item = &'a Tile>) -> TileSummarize {
    let mut counts = [0; 34];
    for tile in tiles {
        counts[tile.get() as usize] += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use mahjong_core::hand::Hand;
    use mahjong_core::hand_info::hand_analyzer::calc_shanten_number;
    use mahjong_core::hand_info::meld::MeldType;
    use mahjong_core::tile::Wind;

    fn points_ahead(state: &CpuGameState, hand: Vec<Tile>) -> f64 {
        let steps = calc_shanten_number(&Hand::new_with_melds(
            hand.clone(),
            state.my_melds_for_analysis(),
            None,
        ));
        Lookahead::new(state, steps.as_i32() as usize).points(hand)
    }

    /// The South player holding `hand` in mid-hand, with 25,000 points.
    fn holding(hand: &str) -> (CpuGameState, Vec<Tile>) {
        let hand = Hand::from(hand).tiles().to_vec();
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::South;
        state.my_hand = hand.clone();
        state.scores = [25000; 4];
        state.remaining_tiles = 40;
        (state, hand)
    }

    /// 1p or 4p and then 5s or 8s, or the other way round: 8 tiles for 8.
    const TWO_RUNS: &str = "123456m23p67s99s1z";
    const RUNS: f64 = (8 * 8 + 8 * 8) as f64;

    #[test]
    fn one_step_from_tenpai_counts_every_draw_and_win() {
        // Riichi and Pinfu win 2,000. No one has discarded yet, but the
        // riichi comes a turn later, so it is no double riichi.
        let (state, hand) = holding(TWO_RUNS);
        assert!(state.riichi_would_be_double());
        assert_eq!(points_ahead(&state, hand), RUNS * 2000.0);

        // A visible 1p can be neither drawn nor won on.
        let (mut state, hand) = holding(TWO_RUNS);
        state.all_discards[2] = vec![Tile::new(Tile::P1)];
        assert_eq!(points_ahead(&state, hand), f64::from(2 * 7 * 8) * 2000.0);
    }

    #[test]
    fn a_furiten_tenpai_wins_nothing() {
        // PR #468 review. With 1p discarded, the draws of 5s and 8s leave a
        // wait that cannot win, not even on 4p.
        let left = f64::from((3 + 4) * 8) * 2000.0;
        let (mut state, hand) = holding(TWO_RUNS);
        state.all_discards[1] = vec![Tile::new(Tile::P1)];
        assert_eq!(points_ahead(&state, hand.clone()), left);

        // Nor does the other wait, once 5s is discarded too.
        state.all_discards[1].push(Tile::new(Tile::S5));
        assert_eq!(points_ahead(&state, hand), 0.0);

        // The same with 1p discarded this turn.
        let (mut state, hand) = holding(TWO_RUNS);
        state.my_drawn = Some(Tile::new(Tile::P1));
        assert_eq!(points_ahead(&state, hand), left);
    }

    #[test]
    fn a_riichi_counts_only_where_the_hand_can_declare_it() {
        // Pinfu alone wins 1,000: with no draw after the riichi, or without
        // the points for it.
        let (mut state, hand) = holding(TWO_RUNS);
        state.remaining_tiles = 8;
        assert_eq!(points_ahead(&state, hand.clone()), RUNS * 2000.0);
        state.remaining_tiles = 7;
        assert_eq!(points_ahead(&state, hand), RUNS * 1000.0);

        let (mut state, hand) = holding(TWO_RUNS);
        state.scores = [900; 4];
        assert_eq!(points_ahead(&state, hand), RUNS * 1000.0);

        // With 123m called, the hand has no yaku.
        let (mut state, hand) = holding("456m23p67s99s1z");
        state.player_melds[1] = vec![Meld {
            tiles: [Tile::M1, Tile::M2, Tile::M3].map(Tile::new).to_vec(),
            category: MeldType::Chi,
            from: MeldFrom::Previous,
            called_tile: Some(Tile::new(Tile::M1)),
        }];
        assert_eq!(points_ahead(&state, hand), 0.0);
    }

    #[test]
    fn two_steps_add_up_the_best_hands_one_step_away() {
        let (state, hand) = holding("123456m23p67s9s12z");
        let shanten =
            |tiles: &[Tile]| calc_shanten_number(&Hand::new(tiles.to_vec(), None)).as_i32();
        assert_eq!(shanten(&hand), 2);
        let visible = state.visible_tile_counts();
        let mut expected = 0.0;
        for kind in 0..34 {
            let mut drawn = hand.clone();
            drawn.push(Tile::new(kind));
            if shanten(&drawn) != 1 {
                continue;
            }
            let mut next = state.clone();
            next.my_hand = drawn.clone();
            next.remaining_tiles -= 4;
            let best = (0..drawn.len())
                .map(|index| {
                    let mut left = drawn.clone();
                    left.remove(index);
                    left
                })
                .filter(|left| shanten(left) == 1)
                .map(|left| points_ahead(&next, left))
                .fold(0.0, f64::max);
            expected += f64::from(4 - visible[kind as usize]) * best;
        }
        assert!(expected > 0.0);
        assert_eq!(points_ahead(&state, hand), expected);
    }
}
