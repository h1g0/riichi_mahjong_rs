//! What a hand near tenpai can still win.
//!
//! [`evaluator`](super::evaluator) rates a hand as it is. This plays its
//! useful draws out to tenpai and adds up what the tenpais win, so that a
//! discard or a call is judged by the hands it leads to.

use std::collections::BTreeMap;

use mahjong_core::hand_info::hand_analyzer::calc_shanten_number_of_counts;
use mahjong_core::hand_info::meld::{Meld, MeldFrom, MeldType};
use mahjong_core::tile::{Tile, TileSummarize, TileType};

use super::heuristics::{RiichiTiming, estimate_ron_points, estimate_tsumo_points};
use super::state::CpuGameState;

/// How often an opponent discards a kind that a call takes, against how
/// often we draw it: they need some themselves.
const CALLABLE_DISCARDS: f64 = 2.0 / 3.0;

/// The same for a kind that wins, which they also hold back.
const WINNING_DISCARDS: f64 = 1.0 / 3.0;

/// How likely a turn brings a win, and its points.
type Win = (f64, f64);

/// How likely a turn brings another hand, and what that expects by the turns
/// left after it.
type Step = (f64, Vec<f64>);

/// The tiles of a hand, the tiles of the melds called on the way to it, and
/// the kind redrawn on the way (see [`Lookahead::redrawn`]).
type Key = (Vec<Tile>, Vec<Tile>, Option<usize>);

/// Adds up the points that hands our tiles lead to can win.
///
/// One of these serves every discard of a turn: discards made in another
/// order lead to the same hands, whose sums are kept.
pub(crate) struct Lookahead<'a> {
    state: &'a CpuGameState,
    /// Our melds now, then the ones that [`Lookahead::expected`] calls on the
    /// way.
    melds: Vec<Meld>,
    /// How many of `melds` we have now.
    melds_now: usize,
    /// The tiles of the melds called on the way.
    called: TileSummarize,
    /// Our tiles now, melds aside.
    held: TileSummarize,
    /// The tiles visible to us now, our own included.
    visible: [u8; 34],
    /// The kinds we have discarded this hand.
    discarded: [bool; 34],
    /// The kind of this turn's discard, once the way has brought a copy back:
    /// the hand no longer shows that we discarded it.
    redrawn: Option<usize>,
    riichi: RiichiTiming,
    known: BTreeMap<Vec<Tile>, f64>,
    expected: BTreeMap<Key, Vec<f64>>,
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
        // A tenpai now has passed on its riichi, or the turn would have gone
        // to declaring it, and the same choice awaits it on the next. Later,
        // the riichi needs a draw after it, and 1,000 points.
        let riichi = if steps > 0
            && melds.iter().all(|meld| meld.from == MeldFrom::Myself)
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
            melds_now: melds.len(),
            melds,
            called: [0; 34],
            held,
            visible: state.visible_tile_counts(),
            discarded,
            redrawn: None,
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
                    self.points_of_ron(&hand, kind)
                } else {
                    self.after_draw(&hand, kind, shanten - 1)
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
    /// After each the best is made of the turns then left, which may be to
    /// leave the hand as it is.
    fn expected(&mut self, mut hand: Vec<Tile>) -> Vec<f64> {
        hand.sort();
        // A kind that no longer advances the hand never will, so it does not
        // matter that it was redrawn.
        let redrawn = self.redrawn;
        self.redrawn = redrawn.filter(|&kind| self.is_useful(kind, &hand));
        let key = (hand, self.calls_on_the_way(), self.redrawn);
        let expected = self.expected.get(&key).cloned().unwrap_or_else(|| {
            let (wins, steps) = self.events(&key.0);
            let expected = by_turns_left(&wins, &steps, self.turns());
            self.expected.insert(key, expected.clone());
            expected
        });
        self.redrawn = redrawn;
        expected
    }

    /// The same for the sorted `hand`, where the first draw to change it may
    /// also better its shape: a tile that keeps the shanten but leaves a hand
    /// that expects more, such as a floating tile turned into a two-sided
    /// wait. The draws after that advance the hand.
    fn expected_upgrading(&mut self, hand: &[Tile]) -> Vec<f64> {
        let (wins, mut steps) = self.events(hand);
        let mut counts = count(hand);
        let shanten = self.shanten(&counts);
        // A drawn tile that betters a tenpai changes its wait, which is for
        // the riichi to judge.
        if shanten > 0 {
            let useful = self.useful(&mut counts, shanten);
            for kind in (0..34).filter(|kind| !useful.contains(kind)) {
                let left = self.left(kind, &counts);
                if left > 0 {
                    let mut next = self.after_draw(hand, kind, shanten);
                    next.retain(|next| next != hand);
                    let draw = f64::from(left) / f64::from(self.unseen());
                    let redrawn = self.redraw(kind, &counts);
                    steps.push((draw, self.best_expected(next, self.turns())));
                    self.redrawn = redrawn;
                }
            }
        }
        by_turns_left(&wins, &steps, self.turns())
    }

    /// The draws of our own that are left.
    fn turns(&self) -> usize {
        self.state.remaining_tiles / self.state.player_count()
    }

    /// The tiles not visible to us.
    fn unseen(&self) -> u32 {
        self.visible.iter().map(|&n| 4 - u32::from(n.min(4))).sum()
    }

    /// What a turn can bring to the sorted `hand`: the wins of a tenpai, and
    /// the steps to hands nearer to tenpai.
    fn events(&mut self, hand: &[Tile]) -> (Vec<Win>, Vec<Step>) {
        let opponents = (self.state.player_count() - 1) as f64;
        let turns = self.turns();
        let unseen = self.unseen();
        let mut counts = count(hand);
        let shanten = self.shanten(&counts);
        let useful = self.useful(&mut counts, shanten);
        let furiten = shanten == 0 && self.is_furiten(&useful, &counts);

        let mut wins = Vec::new();
        let mut steps = Vec::new();
        for kind in useful {
            let left = self.left(kind, &counts);
            if left == 0 {
                continue;
            }
            let draw = f64::from(left) / f64::from(unseen);
            if shanten == 0 {
                wins.push((draw, self.points_of_tsumo(hand, kind)));
                if !furiten {
                    let discard = draw * opponents * WINNING_DISCARDS;
                    wins.push((discard, self.points_of_ron(hand, kind)));
                }
                continue;
            }
            let redrawn = self.redraw(kind, &counts);
            let next = self.after_draw(hand, kind, shanten - 1);
            steps.push((draw, self.best_expected(next, turns)));
            if self.has_called() {
                let discard = draw * CALLABLE_DISCARDS;
                let pon = self.after_pon(hand, kind, shanten - 1, turns);
                // Only the left player's discard can complete a sequence.
                let chi = self.after_chi(hand, kind, shanten - 1, turns);
                steps.push((discard, higher(chi, &pon)));
                steps.push((discard * (opponents - 1.0), pon));
            }
            self.redrawn = redrawn;
        }
        // A win without a yaku is none.
        wins.retain(|&(_, points)| points > 0.0);
        (wins, steps)
    }

    /// The most that one of `hands` can expect, by the turns left; nothing if
    /// there is none.
    fn best_expected(&mut self, hands: Vec<Vec<Tile>>, turns: usize) -> Vec<f64> {
        hands.into_iter().fold(vec![0.0; turns + 1], |best, hand| {
            higher(best, &self.expected(hand))
        })
    }

    /// The tiles of the melds called on the way, in one order whichever was
    /// called first. Apart from the hand, since a called triplet is worth less
    /// than a concealed one.
    fn calls_on_the_way(&self) -> Vec<Tile> {
        let mut calls: Vec<&[Tile]> = self.melds[self.melds_now..]
            .iter()
            .map(|meld| meld.tiles.as_slice())
            .collect();
        calls.sort();
        calls.concat()
    }

    fn has_called(&self) -> bool {
        self.melds.iter().any(|meld| meld.from != MeldFrom::Myself)
    }

    /// What `hand` can expect after a pon of `kind` that leaves `shanten`.
    fn after_pon(&mut self, hand: &[Tile], kind: usize, shanten: i32, turns: usize) -> Vec<f64> {
        self.after_call(
            hand,
            [kind as TileType; 2],
            kind,
            MeldType::Pon,
            shanten,
            turns,
        )
    }

    /// What `hand` can expect after the best chi of `kind` that leaves
    /// `shanten`.
    fn after_chi(&mut self, hand: &[Tile], kind: usize, shanten: i32, turns: usize) -> Vec<f64> {
        let mut best = vec![0.0; turns + 1];
        if kind >= 27 || self.state.player_count() < 4 {
            return best;
        }
        for offsets in [[-2, -1], [-1, 1], [1, 2]] {
            let own = offsets.map(|offset| kind as i32 + offset);
            if own.iter().any(|&own| own < 0 || own / 9 != kind as i32 / 9) {
                continue;
            }
            let own = own.map(|own| own as TileType);
            let chi = self.after_call(hand, own, kind, MeldType::Chi, shanten, turns);
            best = higher(best, &chi);
        }
        best
    }

    /// What `hand` can expect after calling `kind` with two tiles of the kinds
    /// `own`, by the turns left, and a discard that the swap rule allows and
    /// that leaves `shanten`. Nothing without those tiles or such a discard.
    fn after_call(
        &mut self,
        hand: &[Tile],
        own: [TileType; 2],
        kind: usize,
        category: MeldType,
        shanten: i32,
        turns: usize,
    ) -> Vec<f64> {
        let called = Tile::new(kind as TileType);
        let mut left = hand.to_vec();
        let mut tiles = vec![called];
        for kind in own {
            // The hand is sorted: a red five goes into the meld first, as the
            // CPU calls.
            match left.iter().rposition(|tile| tile.get() == kind) {
                Some(index) => tiles.push(left.remove(index)),
                None => return vec![0.0; turns + 1],
            }
        }
        tiles.sort();
        let meld = Meld {
            tiles,
            category,
            from: MeldFrom::Previous,
            called_tile: Some(called),
        };
        let forbidden = meld.forbidden_swap_tiles();
        for tile in &meld.tiles {
            self.called[tile.get() as usize] += 1;
        }
        self.melds.push(meld);
        let next = self.discards(&left, &forbidden, shanten);
        let expected = self.best_expected(next, turns);
        for tile in self.melds.pop().into_iter().flat_map(|meld| meld.tiles) {
            self.called[tile.get() as usize] -= 1;
        }
        expected
    }

    /// Whether `kind` is one of the [`Lookahead::useful`] kinds of `hand`.
    fn is_useful(&self, kind: usize, hand: &[Tile]) -> bool {
        let mut counts = count(hand);
        let shanten = self.shanten(&counts);
        counts[kind] += 1;
        self.shanten(&counts) < shanten
    }

    /// The kinds that advance a hand of the tiles `counts`, of a tenpai its
    /// waits, whether or not a copy is left.
    fn useful(&self, counts: &mut TileSummarize, shanten: i32) -> Vec<usize> {
        // A tile apart from all others makes no block, so it advances only
        // Seven Pairs short of kinds, or Thirteen Orphans.
        let held = || (0..34).filter(|&kind| counts[kind] > 0);
        let orphans = held().filter(|&kind| Tile::new(kind as TileType).is_1_9_honour());
        let apart =
            self.melds.is_empty() && (held().count() < 7 || orphans.count() as i32 + shanten >= 12);
        let near = near_held(counts);
        let mut useful = Vec::new();
        for kind in (0..34).filter(|&kind| apart || near[kind]) {
            counts[kind] += 1;
            if self.shanten(counts) < shanten {
                useful.push(kind);
            }
            counts[kind] -= 1;
        }
        useful
    }

    /// The copies of `kind` still to be drawn once we hold `counts`: what
    /// those and the melds called on the way have more of than our tiles now
    /// has been drawn or called, and so has a copy of the redrawn kind.
    fn left(&self, kind: usize, counts: &TileSummarize) -> u32 {
        let taken = (counts[kind] + self.called[kind]).saturating_sub(self.held[kind])
            + u32::from(self.redrawn == Some(kind));
        4_u32.saturating_sub(u32::from(self.visible[kind]) + taken)
    }

    /// Whether a hand of `counts` lacks a copy of `kind` that we hold now and
    /// so has discarded it.
    fn lacks(&self, kind: usize, counts: &TileSummarize) -> bool {
        counts[kind] + self.called[kind] < self.held[kind]
    }

    /// Notes that `kind` comes to a hand of `counts`, and returns what
    /// [`Lookahead::redrawn`] was before, to be put back.
    fn redraw(&mut self, kind: usize, counts: &TileSummarize) -> Option<usize> {
        let before = self.redrawn;
        if self.lacks(kind, counts) {
            self.redrawn = Some(kind);
        }
        before
    }

    /// Whether we have discarded one of the `waits` of the tenpai `counts`,
    /// which rules out a ron on all of them, or do so on the way to it. No
    /// tenpai waits for a draw discarded on the way, so those are the kinds
    /// that it holds less of than we do now, and the redrawn one.
    fn is_furiten(&self, waits: &[usize], counts: &TileSummarize) -> bool {
        waits.iter().any(|&kind| {
            self.discarded[kind] || self.redrawn == Some(kind) || self.lacks(kind, counts)
        })
    }

    fn points_of_ron(&self, tenpai: &[Tile], win: usize) -> f64 {
        let win = win as TileType;
        let points = estimate_ron_points(self.state, tenpai, &self.melds, win, self.riichi);
        f64::from(points.unwrap_or(0))
    }

    fn points_of_tsumo(&self, tenpai: &[Tile], win: usize) -> f64 {
        let win = win as TileType;
        let points = estimate_tsumo_points(self.state, tenpai, &self.melds, win, self.riichi);
        f64::from(points.unwrap_or(0))
    }

    /// The hands left by every discard that keeps `shanten` after `hand` drew
    /// `drawn`.
    fn after_draw(&self, hand: &[Tile], drawn: usize, shanten: i32) -> Vec<Vec<Tile>> {
        let mut tiles = hand.to_vec();
        tiles.push(Tile::new(drawn as TileType));
        tiles.sort();
        self.discards(&tiles, &[], shanten)
    }

    /// The hands of `shanten` left by the discards from the sorted `tiles`,
    /// other than of the `forbidden` kinds.
    fn discards(&self, tiles: &[Tile], forbidden: &[TileType], shanten: i32) -> Vec<Vec<Tile>> {
        let mut counts = count(tiles);
        let mut hands = Vec::new();
        for (index, tile) in tiles.iter().enumerate() {
            let kind = tile.get();
            // A red five comes after the plain ones: the first of a kind is
            // the one to discard.
            if forbidden.contains(&kind) || (index > 0 && tiles[index - 1].get() == kind) {
                continue;
            }
            counts[kind as usize] -= 1;
            if self.shanten(&counts) == shanten {
                let mut hand = tiles.to_vec();
                hand.remove(index);
                hands.push(hand);
            }
            counts[kind as usize] += 1;
        }
        hands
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

/// The same after a discard of this turn that leaves `hand`, `steps` draws from
/// tenpai.
pub(crate) fn expected_points_after_discard(
    state: &CpuGameState,
    hand: Vec<Tile>,
    steps: usize,
) -> f64 {
    let expected = expected_points_after_discards(state, [hand], steps);
    expected.first().copied().unwrap_or(0.0)
}

/// The same after each discard of this turn that leaves one of `hands`. The
/// discards lead to the same hands, so rating them together saves most of the
/// work.
pub(crate) fn expected_points_after_discards(
    state: &CpuGameState,
    hands: impl IntoIterator<Item = Vec<Tile>>,
    steps: usize,
) -> Vec<f64> {
    let mut lookahead = Lookahead::new(state, steps);
    hands
        .into_iter()
        .map(|hand| lookahead.expected(hand).last().copied().unwrap_or(0.0))
        .collect()
}

/// The same when a draw may also better the shape (see
/// [`Lookahead::expected_upgrading`]).
pub(crate) fn expected_points_upgrading(
    state: &CpuGameState,
    hands: impl IntoIterator<Item = Vec<Tile>>,
    steps: usize,
) -> Vec<f64> {
    let mut lookahead = Lookahead::new(state, steps);
    hands
        .into_iter()
        .map(|mut hand| {
            hand.sort();
            let expected = lookahead.expected_upgrading(&hand);
            expected.last().copied().unwrap_or(0.0)
        })
        .collect()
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
    let mut tiles = hand.to_vec();
    tiles.sort();
    // The best discard keeps the shanten, unless the swap rule forbids it.
    let shanten = lookahead.shanten(&count(&tiles));
    (shanten..=shanten + 1)
        .map(|shanten| lookahead.discards(&tiles, &forbidden, shanten))
        .find(|hands| !hands.is_empty())
        .into_iter()
        .flatten()
        .filter_map(|hand| lookahead.expected(hand).last().copied())
        .fold(0.0, f64::max)
}

/// The points to expect by the turns left, from none to `turns`, when each
/// turn can bring one of `wins` or `steps`.
fn by_turns_left(wins: &[Win], steps: &[Step], turns: usize) -> Vec<f64> {
    let mut expected = vec![0.0; turns + 1];
    for turn in 1..=turns {
        let as_it_is = expected[turn - 1];
        // A step that gains nothing, such as a call that cannot be made, is
        // not taken and leaves the turn to the others.
        let taken = steps
            .iter()
            .map(|(chance, points)| (*chance, points[turn - 1]))
            .filter(|&(_, points)| points > as_it_is);
        let (chance, gain) = wins
            .iter()
            .copied()
            .chain(taken)
            .fold((0.0_f64, 0.0), |(sum, gain), (chance, points)| {
                (sum + chance, gain + chance * (points - as_it_is))
            });
        expected[turn] = as_it_is + gain / chance.max(1.0);
    }
    expected
}

/// The kinds that `counts` holds, or that lie within two ranks of one.
fn near_held(counts: &TileSummarize) -> [bool; 34] {
    let mut near = [false; 34];
    for kind in (0..34).filter(|&kind| counts[kind] > 0) {
        let (first, last) = if kind < 27 {
            let suit = kind - kind % 9;
            (suit.max(kind.saturating_sub(2)), (suit + 8).min(kind + 2))
        } else {
            (kind, kind)
        };
        near[first..=last].fill(true);
    }
    near
}

/// The higher of the two at every index.
fn higher(mut points: Vec<f64>, others: &[f64]) -> Vec<f64> {
    for (points, others) in points.iter_mut().zip(others) {
        *points = points.max(*others);
    }
    points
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

    /// The points to expect with 0, 1, … turns left, when a turn brings, with
    /// each chance, what the function says for the turns then left, unless the
    /// hand as it is expects more.
    type Event<'a> = (f64, &'a dyn Fn(usize) -> f64);
    fn over_turns(events: &[Event], turns: usize) -> Vec<f64> {
        let mut expected = vec![0.0];
        for turn in 1..=turns {
            let as_it_is = expected[turn - 1];
            let chance: f64 = events.iter().map(|(chance, _)| chance).sum();
            assert!(chance <= 1.0, "{chance}");
            let brought = |(chance, points): &Event| chance * points(turn - 1).max(as_it_is);
            let brought: f64 = events.iter().map(brought).sum();
            expected.push(brought + (1.0 - chance) * as_it_is);
        }
        expected
    }

    /// The tiles we do not see at the start of a hand.
    const UNSEEN: f64 = 123.0;

    /// A tenpai with `waits` tiles left, that wins `tsumo` or `ron` points.
    /// The three opponents discard a third as often as we draw.
    fn tenpai(waits: f64, tsumo: f64, ron: f64) -> Vec<f64> {
        let draw = waits / UNSEEN;
        over_turns(&[(draw, &|_| tsumo), (draw, &|_| ron)], 10)
    }

    fn white() -> Meld {
        Meld {
            tiles: vec![Tile::new(Tile::Z5); 3],
            category: MeldType::Pon,
            from: MeldFrom::Opposite,
            called_tile: Some(Tile::new(Tile::Z5)),
        }
    }

    #[test]
    fn a_tenpai_expects_its_wins_over_the_draws_left() {
        // Pinfu on 1p and 4p: 1,000, and 400 and 700 with the Fully Concealed
        // Hand of a draw. The hand has passed on its riichi (PR #480 review).
        let (mut state, _) = holding("123456m23p678s99s");
        let points = tenpai(8.0, 1500.0, 1000.0);
        assert_near(expected_points(&state, 0), points[10]);
        state.remaining_tiles = 23;
        assert_near(expected_points(&state, 0), points[5]);

        // Furiten, only our own draws win.
        state.all_discards[1] = vec![Tile::new(Tile::P1)];
        let furiten = over_turns(&[(7.0 / (UNSEEN - 1.0), &|_| 1500.0)], 5);
        assert_near(expected_points(&state, 0), furiten[5]);
    }

    #[test]
    fn a_step_from_tenpai_takes_a_turn() {
        // Either run first, the other is the wait.
        let (state, _) = holding(TWO_RUNS);
        let tenpai = tenpai(8.0, 2700.0, 2000.0);
        let expected = over_turns(&[(16.0 / UNSEEN, &|turns| tenpai[turns])], 10);
        assert_near(expected_points(&state, 1), expected[10]);
    }

    #[test]
    fn a_draw_can_better_the_shape_first() {
        // 1p and 4p or 5s and 8s make tenpai, as in the hand with East in
        // place of 7m. Of the other draws, those that leave a hand expecting
        // more take a turn.
        let (state, hand) = holding("1234567m23p67s99s");
        let mut lookahead = Lookahead::new(&state, 1);
        let plain = lookahead.expected(hand.clone());
        let visible = state.visible_tile_counts();
        let useful = [Tile::P1, Tile::P4, Tile::S5, Tile::S8].map(|kind| kind as usize);
        let mut events = Vec::new();
        for (kind, &seen) in visible.iter().enumerate() {
            let shanten = i32::from(!useful.contains(&kind));
            let next = lookahead.after_draw(&hand, kind, shanten);
            let chance = f64::from(4 - seen) / UNSEEN;
            events.push((chance, lookahead.best_expected(next, 10)));
        }
        let turns: Vec<Box<dyn Fn(usize) -> f64>> = events
            .iter()
            .map(|(_, points)| Box::new(|left| points[left]) as Box<dyn Fn(usize) -> f64>)
            .collect();
        let chances = events.iter().map(|&(chance, _)| chance);
        let events: Vec<Event> = chances.zip(turns.iter().map(Box::as_ref)).collect();
        let expected = over_turns(&events, 10);
        assert!(expected[10] > plain[10]);
        let upgrading = lookahead.expected_upgrading(&hand);
        for (upgrading, expected) in upgrading.into_iter().zip(expected) {
            assert_near(upgrading, expected);
        }

        // 7m makes a third side to the characters, East nothing.
        let east = Hand::from("123456m23p67s99s1z").tiles().to_vec();
        let points = expected_points_upgrading(&state, [hand, east], 1);
        assert!(points[0] > points[1], "{points:?}");
    }

    /// Rates together, as the CPU does, every discard of South that leaves the
    /// hand a step from tenpai, and returns how many there are. Each must be
    /// worth the same once it lies in the river.
    fn assert_discards_are_gone(state: &CpuGameState) -> usize {
        let mut tiles = state.my_hand.clone();
        tiles.extend(state.my_drawn);
        tiles.sort();
        let mut lookahead = Lookahead::new(state, 1);
        let hands = lookahead.discards(&tiles, &[], 1);
        for hand in &hands {
            let mut left = tiles.clone();
            for tile in hand {
                left.remove(left.iter().position(|t| t == tile).expect("a held tile"));
            }
            let mut after = state.clone();
            after.my_hand = hand.clone();
            after.my_drawn = None;
            after.all_discards[1].extend(left);
            let after = Lookahead::new(&after, 1).expected_upgrading(hand);
            for (before, after) in lookahead.expected_upgrading(hand).iter().zip(after) {
                assert_near(*before, after);
            }
        }
        hands.len()
    }

    #[test]
    fn a_discard_drawn_again_is_gone_and_furiten() {
        use rand::seq::SliceRandom;
        use rand::{SeedableRng, rngs::StdRng};
        // PR #479 review. With two 5p in West's river, 5p discarded, and the
        // last one drawn for East, none is left to make tenpai.
        let (mut state, _) = holding("123456m789p55s12z");
        state.my_drawn = Some(Tile::new(Tile::P5));
        state.all_discards[2] = vec![Tile::new(Tile::P5); 2];
        assert!(assert_discards_are_gone(&state) > 2);

        // Of 14 tiles close together, any may come back for a better shape or
        // to advance one.
        let mut rng = StdRng::seed_from_u64(479);
        let mut wall: Vec<Tile> = (Tile::M1..=Tile::M9)
            .chain(Tile::P1..=Tile::P6)
            .chain([Tile::Z1])
            .flat_map(|kind| [Tile::new(kind); 4])
            .collect();
        for melds in [vec![], vec![white()]] {
            let mut discards = 0;
            while discards < 40 {
                wall.shuffle(&mut rng);
                let (mut state, _) = holding("1z");
                state.my_hand = wall[..13 - 3 * melds.len()].to_vec();
                state.my_drawn = Some(wall[13]);
                state.player_melds[1] = melds.clone();
                state.all_discards[2] = wall[14..34].to_vec();
                state.remaining_tiles = 24;
                discards += assert_discards_are_gone(&state);
            }
        }
    }

    #[test]
    fn tiles_apart_from_the_hand_are_left_out_only_where_useless() {
        use rand::seq::{IndexedRandom, SliceRandom};
        use rand::{SeedableRng, rngs::StdRng};
        let mut rng = StdRng::seed_from_u64(479);
        let kinds = |wanted: fn(usize) -> bool| (0..34).filter(|&kind| wanted(kind)).collect();
        let any: Vec<usize> = kinds(|_| true);
        let orphans = kinds(|kind| Tile::new(kind as TileType).is_1_9_honour() || kind % 9 == 4);
        let no_neighbours = kinds(|kind| kind >= 27 || kind % 9 % 4 == 0);
        // The last for pairs of few kinds.
        for (mut kinds, few) in [(any, false), (orphans, false), (no_neighbours, true)] {
            for _ in 0..300 {
                kinds.shuffle(&mut rng);
                let kinds = if few { &kinds[..6] } else { &kinds[..] };
                let mut wall: Vec<usize> = kinds.iter().flat_map(|&kind| [kind; 4]).collect();
                wall.shuffle(&mut rng);
                for melds in [vec![], vec![white()]] {
                    let mut counts = [0; 34];
                    for &kind in &wall[..13 - melds.len() * 3] {
                        counts[kind] += 1;
                    }
                    // Also once close to complete.
                    loop {
                        let state = CpuGameState::new();
                        let lookahead = Lookahead::holding(&state, counts, melds.clone(), 1);
                        let shanten = lookahead.shanten(&counts);
                        let useful: Vec<usize> = (0..34)
                            .filter(|&kind| {
                                let mut counts = counts;
                                counts[kind] += 1;
                                lookahead.shanten(&counts) < shanten
                            })
                            .collect();
                        assert_eq!(lookahead.useful(&mut counts, shanten), useful, "{counts:?}");
                        if shanten == 0 {
                            break;
                        }
                        let drawn = *useful.choose(&mut rng).expect("a useful kind");
                        counts[drawn] += 1;
                        let discard = (0..34).find(|&kind| {
                            counts[kind] > 0 && {
                                let mut counts = counts;
                                counts[kind] -= 1;
                                lookahead.shanten(&counts) < shanten
                            }
                        });
                        counts[discard.expect("a useless tile")] -= 1;
                    }
                }
            }
        }
    }

    #[test]
    fn a_tenpai_has_no_shape_to_better() {
        let (state, hand) = holding("123456m23p678s99s");
        let points = expected_points_upgrading(&state, [hand], 0);
        assert_near(points[0], expected_points(&state, 0));
    }

    #[test]
    fn a_closed_hand_can_win_by_drawing_alone() {
        // PR #469 review: without the points for a riichi, only the Fully
        // Concealed Hand of a draw wins, for 300 and 500.
        let (mut state, _) = holding("111456m23p67s99s1z");
        state.scores = [500; 4];
        let tenpai = over_turns(&[(8.0 / UNSEEN, &|_| 1100.0)], 10);
        let expected = over_turns(&[(16.0 / UNSEEN, &|turns| tenpai[turns])], 10);
        assert_near(expected_points(&state, 1), expected[10]);
    }

    #[test]
    fn a_called_hand_advances_on_discards_too() {
        // White alone wins 1,000, or 300 and 500. The left player's discards
        // complete a run, two thirds as often as we draw it.
        let tenpai = tenpai(8.0, 1100.0, 1000.0);
        let run = 16.0 * (5.0 / 3.0) / UNSEEN;
        let run = over_turns(&[(run, &|turns| tenpai[turns])], 10);
        let (mut state, _) = holding("456m23p67s99s1z");
        state.player_melds[1] = vec![white()];
        assert_near(expected_points(&state, 1), run[10]);

        // The same on calling White, with 2z to discard.
        let (state, _) = holding("456m23p67s99s1255z");
        let left = Hand::from("456m23p67s99s12z").tiles().to_vec();
        let after = expected_points_after_call(&state, &left, &[white()]);
        assert_near(after, run[10]);
    }

    #[test]
    fn a_chi_can_take_a_tile_we_hold_a_copy_of() {
        // PR #469 review: 5p onto 3-4p leaves 5-6-7p. With 2p, 5p and 8p on
        // one side and 5s and 8s on the other, either comes first.
        let (mut state, _) = holding("34567p67s99s1z");
        state.player_melds[1] = vec![white()];
        let (dots, bamboos) = (11.0, 8.0);
        let on_dots = tenpai(dots, 1100.0, 1000.0);
        let on_bamboos = tenpai(bamboos, 1100.0, 1000.0);
        let step = (5.0 / 3.0) / UNSEEN;
        let expected = over_turns(
            &[
                (dots * step, &|turns| on_bamboos[turns]),
                (bamboos * step, &|turns| on_dots[turns]),
            ],
            10,
        );
        assert_near(expected_points(&state, 1), expected[10]);

        // No one can call it in a three-player game.
        state.three_player = true;
        let mut lookahead = Lookahead::new(&state, 1);
        let hand = state.my_hand.clone();
        let five = Tile::P5 as usize;
        assert_eq!(lookahead.after_chi(&hand, five, 0, 5), vec![0.0; 6]);
    }

    #[test]
    fn calls_that_cannot_be_made_take_no_share_of_a_turn() {
        // PR #469 review: 46 of the 78 unseen tiles advance the hand, but
        // there is no pair for a pon, and a chi takes only the 2, 5 and 8 of
        // either suit. Counting every tile as callable brings more than one
        // event a turn.
        let (mut state, _) = holding("34567p34567s");
        state.player_melds[1] = vec![white()];
        state.remaining_tiles = 24;
        let characters = (Tile::M1..=Tile::M9).chain([Tile::Z1, Tile::Z2]);
        state.all_discards[2] = characters.flat_map(|kind| [Tile::new(kind); 4]).collect();
        state.all_discards[3] = vec![Tile::new(Tile::Z3)];
        let unseen = 78.0;
        // A pair of 3, 4, 6 or 7 leaves a wait on three kinds, a second run
        // one on either end of four tiles.
        let tenpai = |waits: f64| {
            let draw = waits / unseen;
            over_turns(&[(draw, &|_| 1100.0), (draw, &|_| 1000.0)], 6)
        };
        let (three_kinds, two_ends) = (tenpai(11.0), tenpai(6.0));
        let expected = over_turns(
            &[
                (24.0 / unseen, &|turns| three_kinds[turns]),
                (22.0 * (5.0 / 3.0) / unseen, &|turns| two_ends[turns]),
            ],
            6,
        );
        assert_near(expected_points(&state, 1), expected[6]);
    }

    #[test]
    fn a_called_triplet_is_not_a_concealed_one() {
        // PR #469 review: West drawn makes Three Concealed Triplets of the
        // 4s wait, West called nothing at all.
        let (mut state, hand) = holding("111m2229p4s33z");
        state.player_melds[1] = vec![Meld {
            tiles: [Tile::S7, Tile::S8, Tile::S9].map(Tile::new).to_vec(),
            category: MeldType::Chi,
            from: MeldFrom::Previous,
            called_tile: Some(Tile::new(Tile::S7)),
        }];
        let mut lookahead = Lookahead::new(&state, 1);
        let west = Tile::Z3 as usize;
        assert_eq!(lookahead.after_pon(&hand, west, 0, 5), vec![0.0; 6]);
        let drawn = lookahead.after_draw(&hand, west, 0);
        assert!(lookahead.best_expected(drawn, 5)[5] > 0.0);
        // Nothing of the call is left behind.
        assert_eq!(lookahead.melds.len(), 1);
        assert_eq!(lookahead.called, [0; 34]);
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
