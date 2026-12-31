//! What a hand near tenpai can still win.
//!
//! [`evaluator`](super::evaluator) rates a hand as it is. This plays its
//! useful draws out to tenpai and adds up what the tenpais win, so that a
//! discard or a call is judged by the hands it leads to.

use std::collections::BTreeMap;

use mahjong_core::hand_info::hand_analyzer::calc_shanten_number_of_counts;
use mahjong_core::hand_info::meld::{Meld, MeldFrom};
use mahjong_core::tile::{Tile, TileSummarize, TileType};

use super::heuristics::{RiichiTiming, estimate_ron_points};
use super::state::CpuGameState;

/// How often an opponent discards a kind that a call takes, against how
/// often we draw it: they need some themselves.
const CALLABLE_DISCARDS: f64 = 2.0 / 3.0;

/// The same for a kind that wins, which they also hold back.
const WINNING_DISCARDS: f64 = 1.0 / 3.0;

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
    expected: BTreeMap<Vec<Tile>, Vec<f64>>,
}

impl<'a> Lookahead<'a> {
    /// For the discards of this turn that leave the hand `steps` draws from
    /// tenpai.
    pub(crate) fn new(state: &'a CpuGameState, steps: usize) -> Self {
        let held = count(state.my_hand.iter().chain(&state.my_drawn));
        Self::holding(state, held, state.my_melds_for_analysis(), steps)
    }

    /// For a hand of the tiles `held` and `melds`, `steps` draws from tenpai.
    fn holding(
        state: &'a CpuGameState,
        held: TileSummarize,
        melds: Vec<Meld>,
        steps: usize,
    ) -> Self {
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
            held,
            visible: state.visible_tile_counts(),
            discarded,
            riichi,
            known: BTreeMap::new(),
            expected: BTreeMap::new(),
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
        let useful = self.useful(&mut counts, shanten);
        let mut total = 0.0;
        if shanten > 0 || !self.is_furiten(&useful, &counts) {
            for kind in useful {
                let left = self.left(kind, &counts);
                if left == 0 {
                    continue;
                }
                let points = if shanten == 0 {
                    self.points_of_win(&hand, kind)
                } else {
                    self.after_draw(&hand, kind, &mut counts, shanten - 1)
                        .into_iter()
                        .map(|next| self.points(next))
                        .fold(0.0, f64::max)
                };
                total += f64::from(left) * points;
            }
        }
        self.known.insert(hand, total);
        total
    }

    /// The points that `hand`, 13 tiles (melds aside), can expect to win,
    /// for every number of draws of our own left from none to all.
    ///
    /// Unlike [`Lookahead::points`], this weighs how soon the hand wins, so
    /// it compares hands at different distances from tenpai. A turn is a
    /// draw of our own, any unseen tile alike, and the opponents' discards,
    /// which can win and, once we have called, advance the hand as well.
    /// After every draw the best discard for the draws then left is made.
    fn expected(&mut self, mut hand: Vec<Tile>) -> Vec<f64> {
        hand.sort();
        if let Some(expected) = self.expected.get(&hand) {
            return expected.clone();
        }
        let players = self.state.player_count();
        let opponents = (players - 1) as f64;
        let turns = self.state.remaining_tiles / players;
        let unseen: u32 = self.visible.iter().map(|&n| 4 - u32::from(n.min(4))).sum();
        let mut counts = count(&hand);
        let shanten = self.shanten(&counts);
        let useful = self.useful(&mut counts, shanten);
        let by_ron = if shanten == 0 && !self.is_furiten(&useful, &counts) {
            opponents * WINNING_DISCARDS
        } else {
            0.0
        };

        // The chance that a turn advances the hand or wins, and the points
        // that it brings by the turns left after it.
        let mut chance = 0.0;
        let mut gain = vec![0.0; turns + 1];
        for kind in useful {
            let left = self.left(kind, &counts);
            if left == 0 {
                continue;
            }
            let draw = f64::from(left) / f64::from(unseen);
            if shanten == 0 {
                let points = self.points_of_win(&hand, kind);
                if points > 0.0 {
                    chance += draw * (1.0 + by_ron);
                    for gain in &mut gain {
                        *gain += draw * (1.0 + by_ron) * points;
                    }
                }
                continue;
            }
            let draw = draw * (1.0 + self.callable(kind, &counts));
            chance += draw;
            let mut best = vec![0.0_f64; turns + 1];
            for next in self.after_draw(&hand, kind, &mut counts, shanten - 1) {
                for (best, points) in best.iter_mut().zip(self.expected(next)) {
                    *best = best.max(points);
                }
            }
            for (gain, best) in gain.iter_mut().zip(best) {
                *gain += draw * best;
            }
        }
        let mut expected = vec![0.0; turns + 1];
        for turn in 1..=turns {
            expected[turn] = gain[turn - 1] + (1.0 - chance).max(0.0) * expected[turn - 1];
        }
        self.expected.insert(hand, expected.clone());
        expected
    }

    /// How many opponents' discards of `kind` count as a draw of ours for a
    /// hand that has called: three of a kind take anyone's, a sequence the
    /// left player's, a pair none.
    fn callable(&self, kind: usize, counts: &TileSummarize) -> f64 {
        if self.melds.iter().all(|meld| meld.from == MeldFrom::Myself) {
            return 0.0;
        }
        let players = self.state.player_count();
        let callers = match counts[kind] {
            0 if kind < 27 && players == 4 => 1,
            0 | 1 => 0,
            _ => players - 1,
        };
        callers as f64 * CALLABLE_DISCARDS
    }

    /// The kinds that advance a hand of the tiles `counts`, of a tenpai its
    /// waits, whether or not a copy is left.
    fn useful(&self, counts: &mut TileSummarize, shanten: i32) -> Vec<usize> {
        let mut useful = Vec::new();
        for kind in 0..34 {
            counts[kind] += 1;
            if self.shanten(counts) < shanten {
                useful.push(kind);
            }
            counts[kind] -= 1;
        }
        useful
    }

    /// The copies of `kind` still to be drawn once we hold `counts`: what
    /// those have more of than our tiles now, we have drawn.
    fn left(&self, kind: usize, counts: &TileSummarize) -> u32 {
        let drawn = counts[kind].saturating_sub(self.held[kind]);
        4_u32.saturating_sub(u32::from(self.visible[kind]) + drawn)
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

    fn points_of_win(&self, tenpai: &[Tile], win: usize) -> f64 {
        let win = win as TileType;
        let points = estimate_ron_points(self.state, tenpai, &self.melds, win, self.riichi);
        f64::from(points.unwrap_or(0))
    }

    /// The hands left by every discard that keeps `shanten` after `hand`,
    /// whose tiles `counts` counts, drew `drawn`.
    fn after_draw(
        &self,
        hand: &[Tile],
        drawn: usize,
        counts: &mut TileSummarize,
        shanten: i32,
    ) -> Vec<Vec<Tile>> {
        let mut left = Vec::new();
        counts[drawn] += 1;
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
                let mut next = hand.to_vec();
                next[index] = Tile::new(drawn as TileType);
                left.push(next);
            }
            counts[kind] += 1;
        }
        counts[drawn] -= 1;
        left
    }

    fn shanten(&self, counts: &TileSummarize) -> i32 {
        calc_shanten_number_of_counts(counts, self.melds.len()).as_i32()
    }
}

/// The points that our hand, `steps` draws from tenpai, can expect to win if
/// we let the discard pass (see [`Lookahead::expected`]).
pub(crate) fn expected_points(state: &CpuGameState, steps: usize) -> f64 {
    let expected = Lookahead::new(state, steps).expected(state.my_hand.clone());
    expected.last().copied().unwrap_or(0.0)
}

/// The same after a call that leaves `hand` and `melds`, the called one last,
/// with the best of the discards allowed that stay nearest to tenpai.
pub(crate) fn expected_points_after_call(
    state: &CpuGameState,
    hand: &[Tile],
    melds: &[Meld],
) -> f64 {
    let forbidden = melds.last().map(Meld::forbidden_swap_tiles);
    let forbidden = forbidden.unwrap_or_default();
    // An open hand declares no riichi, whatever the steps.
    let mut lookahead = Lookahead::holding(state, count(hand), melds.to_vec(), 0);
    let discards: Vec<(i32, Vec<Tile>)> = (0..hand.len())
        .filter(|&index| !forbidden.contains(&hand[index].get()))
        .map(|index| {
            let mut left = hand.to_vec();
            left.remove(index);
            (lookahead.shanten(&count(&left)), left)
        })
        .collect();
    let nearest = discards.iter().map(|(shanten, _)| *shanten).min();
    discards
        .into_iter()
        .filter(|(shanten, _)| Some(*shanten) == nearest)
        .filter_map(|(_, left)| lookahead.expected(left).last().copied())
        .fold(0.0, f64::max)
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

    fn assert_near(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-6, "{actual} {expected}");
    }

    /// The points to expect with 0, 1, … turns left, when a turn brings
    /// `chance` of what `after` holds for the turns then left.
    fn over_turns(chance: f64, turns: usize, after: impl Fn(usize) -> f64) -> Vec<f64> {
        let mut expected = vec![0.0];
        for turn in 1..=turns {
            let stay = (1.0 - chance) * expected[turn - 1];
            expected.push(chance * after(turn - 1) + stay);
        }
        expected
    }

    /// The tiles we do not see at the start of a hand.
    const UNSEEN: f64 = 123.0;

    #[test]
    fn a_tenpai_expects_its_wins_over_the_draws_left() {
        // Riichi and Pinfu on 1p and 4p. The three opponents discard them a
        // third as often as we draw them, so that a turn wins twice.
        let (mut state, _) = holding("123456m23p678s99s");
        let points = |chance: f64, turns| over_turns(chance, turns, |_| 2000.0)[turns];
        assert_near(expected_points(&state, 0), points(2.0 * 8.0 / UNSEEN, 10));
        state.remaining_tiles = 23;
        assert_near(expected_points(&state, 0), points(2.0 * 8.0 / UNSEEN, 5));

        // Furiten, only our own draws win.
        state.all_discards[1] = vec![Tile::new(Tile::P1)];
        assert_near(expected_points(&state, 0), points(7.0 / (UNSEEN - 1.0), 5));
    }

    #[test]
    fn a_step_from_tenpai_takes_a_turn() {
        // Either run first, the other is the wait.
        let (state, _) = holding(TWO_RUNS);
        let tenpai = over_turns(16.0 / UNSEEN, 10, |_| 2000.0);
        let expected = over_turns(16.0 / UNSEEN, 10, |turns| tenpai[turns]);
        assert_near(expected_points(&state, 1), expected[10]);
    }

    #[test]
    fn a_called_hand_advances_on_discards_too() {
        // White alone wins 1,000. The left player's discards complete a
        // run, two thirds as often as we draw it.
        let white = Meld {
            tiles: vec![Tile::new(Tile::Z5); 3],
            category: MeldType::Pon,
            from: MeldFrom::Opposite,
            called_tile: Some(Tile::new(Tile::Z5)),
        };
        let tenpai = over_turns(16.0 / UNSEEN, 10, |_| 1000.0);
        let run = over_turns(16.0 * (5.0 / 3.0) / UNSEEN, 10, |turns| tenpai[turns]);
        let (mut state, _) = holding("456m23p67s99s1z");
        state.player_melds[1] = vec![white.clone()];
        assert_near(expected_points(&state, 1), run[10]);

        // The same on calling White, with 2z to discard.
        let (state, _) = holding("456m23p67s99s1255z");
        let left = Hand::from("456m23p67s99s12z").tiles().to_vec();
        assert_near(expected_points_after_call(&state, &left, &[white]), run[10]);
    }

    #[test]
    fn a_call_cannot_count_on_a_swap_discard() {
        // 3m onto 4-5m would leave a tenpai by discarding the 6m that the
        // swap rule forbids; any other discard keeps the hand a step away.
        let chi = |called: TileType| Meld {
            tiles: [Tile::M3, Tile::M4, Tile::M5].map(Tile::new).to_vec(),
            category: MeldType::Chi,
            from: MeldFrom::Previous,
            called_tile: Some(Tile::new(called)),
        };
        let (state, _) = holding("456m234p345s6788s");
        let left = Hand::from("6m234p345s6788s").tiles().to_vec();
        let forbidden = expected_points_after_call(&state, &left, &[chi(Tile::M3)]);
        // As the middle of the run, the called tile would forbid itself only.
        let allowed = expected_points_after_call(&state, &left, &[chi(Tile::M4)]);
        assert!(
            0.0 < forbidden && forbidden < allowed,
            "{forbidden} {allowed}"
        );
    }
}
