//! How far an open hand is from a tenpai it can win with (#414).
//!
//! Plain shanten counts every shape, so an open hand can look tenpai while
//! no wait carries a yaku. An open hand cannot fall back on riichi, which
//! makes such a tenpai worth no more than the exhaustive-draw payment.

use mahjong_core::hand::Hand;
use mahjong_core::hand_info::hand_analyzer::{calc_shanten_number, calc_shanten_number_by_form};
use mahjong_core::hand_info::meld::{Meld, MeldFrom, MeldType};
use mahjong_core::tile::{Tile, TileType};
use mahjong_core::winning_hand::name::Form;

use super::evaluator::get_yakuhai_types;
use super::heuristics::{estimate_ron_han, waiting_tiles};
use super::state::CpuGameState;

/// Steps charged on top of the plain shanten when no yaku route is left,
/// or when the nearest one is further away than that.
const NO_ROUTE_STEPS: i32 = 4;

/// Plain shanten, raised to the distance to a tenpai that carries a yaku
/// and capped at [`NO_ROUTE_STEPS`] above the plain shanten.
pub(crate) fn yaku_aware_shanten(hand: &[Tile], melds: &[Meld], state: &CpuGameState) -> i32 {
    let shape =
        calc_shanten_number(&Hand::new_with_melds(hand.to_vec(), melds.to_vec(), None)).as_i32();
    let capped = shape + NO_ROUTE_STEPS;
    yaku_shanten(hand, melds, state).map_or(capped, |yaku| yaku.min(capped))
}

/// Shanten of an open hand counting only shapes that carry a yaku; `None`
/// when no route is left.
///
/// `hand` is the concealed part after a discard. The routes are the ones a
/// call is judged by (#162): a value-honour triplet, All Simples, a flush
/// and All Triplets. Rarer yaku only count once the hand is tenpai, where
/// the waits can simply be scored. A tenpai counts only through a wait
/// that still has a copy left and scores a yaku.
pub(crate) fn yaku_shanten(hand: &[Tile], melds: &[Meld], state: &CpuGameState) -> Option<i32> {
    let shape = normal_shanten(hand.to_vec(), melds.to_vec());
    if shape <= 0 {
        let visible = state.visible_tile_counts();
        if waiting_tiles(hand, melds).iter().any(|&wait| {
            visible[wait as usize] < 4 && estimate_ron_han(state, hand, melds, wait).is_some()
        }) {
            return Some(shape);
        }
    }

    // A tenpai without such a wait has to change its wait, so no route can
    // put it at zero.
    let least = if shape <= 0 { 1 } else { 0 };
    [
        value_honour_shanten(hand, melds, state),
        all_simples_shanten(hand, melds, state),
        flush_shanten(hand, melds),
        all_triplets_shanten(hand, melds, state),
    ]
    .into_iter()
    .flatten()
    .min()
    .map(|route| route.max(least))
}

/// Shanten with one value honour as a triplet: one already held, or a pair
/// that still has a copy left to call or draw.
fn value_honour_shanten(hand: &[Tile], melds: &[Meld], state: &CpuGameState) -> Option<i32> {
    let visible = state.visible_tile_counts();
    get_yakuhai_types(state.my_seat_wind, state.round_wind)
        .into_iter()
        .filter_map(|honour| {
            if melds.iter().any(|m| m.tiles[0].get() == honour) {
                return Some(normal_shanten(hand.to_vec(), melds.to_vec()));
            }
            let held = hand.iter().filter(|t| t.get() == honour).count();
            let missing = match held {
                3.. => 0,
                2 if visible[honour as usize] < 4 => 1,
                _ => return None,
            };
            // Set the triplet aside so its tiles cannot double as the head.
            let mut to_remove = 3 - missing;
            let mut rest = hand.to_vec();
            rest.retain(|t| {
                let part = t.get() == honour && to_remove > 0;
                to_remove -= usize::from(part);
                !part
            });
            let mut with_triplet = melds.to_vec();
            with_triplet.push(triplet(honour));
            Some(normal_shanten(rest, with_triplet) + missing as i32)
        })
        .min()
}

fn all_simples_shanten(hand: &[Tile], melds: &[Meld], state: &CpuGameState) -> Option<i32> {
    let simple = |t: &Tile| !t.is_1_9_honour();
    (state.opened_all_inside && melds.iter().all(|m| m.tiles.iter().all(simple)))
        .then(|| restricted_shanten(hand, melds, simple))
}

fn flush_shanten(hand: &[Tile], melds: &[Meld]) -> Option<i32> {
    (0..3)
        .filter_map(|suit| {
            let in_flush = |t: &Tile| t.get() >= Tile::Z1 || t.get() / 9 == suit;
            melds
                .iter()
                .all(|m| m.tiles.iter().all(in_flush))
                .then(|| restricted_shanten(hand, melds, in_flush))
        })
        .min()
}

fn all_triplets_shanten(hand: &[Tile], melds: &[Meld], state: &CpuGameState) -> Option<i32> {
    if melds.iter().any(|m| m.category == MeldType::Chi) {
        return None;
    }
    let visible = state.visible_tile_counts();
    let mut counts = [0u8; 34];
    for t in hand {
        counts[t.get() as usize] += 1;
    }
    let triplets = melds.len() + counts.iter().filter(|&&c| c >= 3).count();
    let pairs = |live: bool| {
        (0..34)
            .filter(|&t| counts[t] == 2 && (visible[t] < 4) == live)
            .count()
    };
    // A pair with no copy left can only be the head.
    let pairs = pairs(true) + pairs(false).min(1);
    Some(8 - 2 * triplets as i32 - pairs.min(5 - triplets.min(5)) as i32)
}

/// Shanten when only tiles passing `usable` may stay in the hand.
///
/// Every other tile has to be exchanged, which bounds the result from below
/// even when the usable tiles alone already form four groups.
fn restricted_shanten(hand: &[Tile], melds: &[Meld], usable: impl Fn(&Tile) -> bool) -> i32 {
    let kept: Vec<Tile> = hand.iter().copied().filter(|t| usable(t)).collect();
    let unusable = (hand.len() - kept.len()) as i32;
    normal_shanten(kept, melds.to_vec()).max(unusable)
}

fn normal_shanten(hand: Vec<Tile>, melds: Vec<Meld>) -> i32 {
    calc_shanten_number_by_form(&Hand::new_with_melds(hand, melds, None), Form::Normal).as_i32()
}

fn triplet(tile_type: TileType) -> Meld {
    Meld {
        tiles: vec![Tile::new(tile_type); 3],
        category: MeldType::Pon,
        from: MeldFrom::Unknown,
        called_tile: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mahjong_core::tile::Wind;

    fn tiles(types: &[TileType]) -> Vec<Tile> {
        types.iter().map(|&t| Tile::new(t)).collect()
    }

    fn chi(start: TileType) -> Meld {
        Meld {
            tiles: tiles(&[start, start + 1, start + 2]),
            category: MeldType::Chi,
            from: MeldFrom::Previous,
            called_tile: Some(Tile::new(start)),
        }
    }

    fn state() -> CpuGameState {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::South;
        state.round_wind = Wind::East;
        state
    }

    #[test]
    fn test_tenpai_with_a_yaku_counts_as_tenpai() {
        // All Simples tenpai on S2/S5.
        let hand = tiles(&[
            Tile::M2,
            Tile::M3,
            Tile::M4,
            Tile::P4,
            Tile::P5,
            Tile::P6,
            Tile::P8,
            Tile::P8,
            Tile::S3,
            Tile::S4,
        ]);
        assert_eq!(yaku_shanten(&hand, &[chi(Tile::S5)], &state()), Some(0));
    }

    #[test]
    fn test_yakuless_tenpai_counts_as_one_shanten() {
        // #414: the M1 in M123 kills All Simples; one exchange restores it.
        let hand = tiles(&[
            Tile::M1,
            Tile::M2,
            Tile::M3,
            Tile::P4,
            Tile::P5,
            Tile::P6,
            Tile::P8,
            Tile::P8,
            Tile::S3,
            Tile::S4,
        ]);
        assert_eq!(yaku_shanten(&hand, &[chi(Tile::S5)], &state()), Some(1));
    }

    #[test]
    fn test_tenpai_on_a_dead_wait_is_not_tenpai() {
        // Review of #433: an open White pon waiting only on S6. The pon is a
        // yaku, but with all four S6 in the river the hand cannot win.
        let hand = tiles(&[
            Tile::M1,
            Tile::M2,
            Tile::M3,
            Tile::P4,
            Tile::P5,
            Tile::P6,
            Tile::S1,
            Tile::S1,
            Tile::S5,
            Tile::S7,
        ]);
        let melds = [triplet(Tile::Z5)];
        let mut state = state();
        assert_eq!(yaku_shanten(&hand, &melds, &state), Some(0));

        state.all_discards[1] = tiles(&[Tile::S6; 4]);
        assert_eq!(yaku_shanten(&hand, &melds, &state), Some(1));
        assert_eq!(yaku_aware_shanten(&hand, &melds, &state), 1);
    }

    #[test]
    fn test_all_simples_route_needs_open_kuitan() {
        let hand = tiles(&[
            Tile::M2,
            Tile::M3,
            Tile::M4,
            Tile::P4,
            Tile::P5,
            Tile::P6,
            Tile::P8,
            Tile::P8,
            Tile::S3,
            Tile::S4,
        ]);
        let melds = [chi(Tile::S5)];
        let mut state = state();
        assert_eq!(all_simples_shanten(&hand, &melds, &state), Some(0));
        state.opened_all_inside = false;
        assert_eq!(all_simples_shanten(&hand, &melds, &state), None);
    }

    #[test]
    fn test_value_honour_pair_is_one_step_from_its_triplet() {
        // A White pair beside three complete groups and a chii.
        let hand = tiles(&[
            Tile::M1,
            Tile::M2,
            Tile::M3,
            Tile::P7,
            Tile::P8,
            Tile::P9,
            Tile::S1,
            Tile::S9,
            Tile::Z5,
            Tile::Z5,
        ]);
        // Triplet missing one White, head missing: 1 + the S1/S9 tanki.
        assert_eq!(
            value_honour_shanten(&hand, &[chi(Tile::M7)], &state()),
            Some(1)
        );
    }
}
