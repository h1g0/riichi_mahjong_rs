use super::*;
use mahjong_core::hand::Hand;
use mahjong_core::hand_info::hand_analyzer::{calc_shanten_number, calc_shanten_number_by_form};
use mahjong_core::tile::{TileType, Wind};

use crate::cpu::client::{CpuLevel, CpuPersonality, group_bit, take_applied_groups};
use crate::cpu::heuristics::{CallJudgement, judge_chi, judge_pon};

fn tiles(types: &[TileType]) -> Vec<Tile> {
    types.iter().map(|&t| Tile::new(t)).collect()
}

fn chi(start: TileType) -> Meld {
    Meld {
        tiles: tiles(&[start, start + 1, start + 2]),
        category: MeldType::Chi,
        from: mahjong_core::hand_info::meld::MeldFrom::Previous,
        called_tile: Some(Tile::new(start)),
    }
}

fn pon(tile: TileType) -> Meld {
    Meld {
        tiles: tiles(&[tile; 3]),
        category: MeldType::Pon,
        from: mahjong_core::hand_info::meld::MeldFrom::Previous,
        called_tile: Some(Tile::new(tile)),
    }
}

fn cost(target: TargetYaku, hand: &[TileType], melds: &[Meld]) -> Option<u32> {
    target_cost(target, &tiles(hand), melds, &[0; 34])
}

/// Random hands of `size` tiles drawn from a full set, by a fixed LCG.
fn random_hands(size: usize, count: usize, seed: u64) -> Vec<Vec<Tile>> {
    let mut state = seed;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize
    };
    (0..count)
        .map(|_| {
            let mut wall: Vec<TileType> = (0..136).map(|i| (i / 4) as TileType).collect();
            (0..size)
                .map(|_| Tile::new(wall.swap_remove(next() % wall.len())))
                .collect()
        })
        .collect()
}

fn plain_shanten(hand: &[Tile]) -> i32 {
    tiles_to_win(&counts_of(hand), 4, Shape::Any, &[0; 34]) as i32 - 1
}

#[test]
fn test_plain_cost_matches_core_shanten() {
    // #401: with every block allowed, the search is the standard form.
    for size in [13, 14] {
        for hand in random_hands(size, 3000, size as u64) {
            let core = calc_shanten_number_by_form(&Hand::new(hand.clone(), None), Form::Normal);
            assert_eq!(plain_shanten(&hand), core.as_i32(), "{hand:?}");
        }
    }
    // With a called meld, three melds and the pair are left to make.
    let meld = chi(Tile::P7);
    for size in [10, 11] {
        for hand in random_hands(size, 1000, 100 + size as u64) {
            let core = calc_shanten_number_by_form(
                &Hand::new_with_melds(hand.clone(), vec![meld.clone()], None),
                Form::Normal,
            );
            let cost = tiles_to_win(&counts_of(&hand), 3, Shape::Any, &[0; 34]);
            assert_eq!(cost as i32 - 1, core.as_i32(), "{hand:?}");
        }
    }
}

#[test]
fn test_live_cost_matches_core_shanten_with_nothing_visible() {
    // Review of #449: with every copy left, counting only what can still
    // be made changes nothing.
    for size in [13, 14] {
        for hand in random_hands(size, 2000, 200 + size as u64) {
            let core = calc_shanten_number_by_form(&Hand::new(hand.clone(), None), Form::Normal);
            let cost = tiles_to_win(&counts_of(&hand), 4, Shape::Live, &[0; 34]);
            assert_eq!(cost as i32 - 1, core.as_i32(), "{hand:?}");
        }
    }
}

/// 123m 45m 7m 99m White White 4p 8s 1s: three steps from tenpai, as
/// close as a Half Flush in characters.
const LEANING_FLUSH: [TileType; 13] = [
    Tile::M1,
    Tile::M2,
    Tile::M3,
    Tile::M4,
    Tile::M5,
    Tile::M7,
    Tile::M9,
    Tile::M9,
    Tile::Z5,
    Tile::Z5,
    Tile::P4,
    Tile::S8,
    Tile::S1,
];

#[test]
fn test_flush_costs() {
    // #401: the White pair counts toward the Half Flush only.
    assert_eq!(cost(TargetYaku::HalfFlush(0), &LEANING_FLUSH, &[]), Some(4));
    assert_eq!(cost(TargetYaku::FullFlush(0), &LEANING_FLUSH, &[]), Some(6));
    assert_eq!(plain_shanten(&tiles(&LEANING_FLUSH)), 3);
    // A meld of another suit rules the flush out.
    let hand = &LEANING_FLUSH[..10];
    assert_eq!(cost(TargetYaku::HalfFlush(0), hand, &[chi(Tile::P2)]), None);
    assert!(cost(TargetYaku::HalfFlush(0), hand, &[pon(Tile::Z6)]).is_some());
    assert_eq!(cost(TargetYaku::FullFlush(0), hand, &[pon(Tile::Z6)]), None);
}

#[test]
fn test_all_triplets_cost() {
    // #401: 111m 222p 55s 99s 3m 7p East: two triplets, two pairs.
    let hand = [
        Tile::M1,
        Tile::M1,
        Tile::M1,
        Tile::P2,
        Tile::P2,
        Tile::P2,
        Tile::S5,
        Tile::S5,
        Tile::S9,
        Tile::S9,
        Tile::M3,
        Tile::P7,
        Tile::Z1,
    ];
    // Two triplets, a pair toward the third, the head, and a loose tile
    // toward the fourth: 1 + 2.
    assert_eq!(cost(TargetYaku::AllTriplets, &hand, &[]), Some(3));
    // A pair with no copy left can only be the head.
    let mut visible = [0u8; 34];
    visible[Tile::S5 as usize] = 4;
    visible[Tile::S9 as usize] = 4;
    assert_eq!(
        target_cost(TargetYaku::AllTriplets, &tiles(&hand), &[], &visible),
        Some(4)
    );
    // A called sequence rules it out.
    assert_eq!(
        cost(TargetYaku::AllTriplets, &hand[3..], &[chi(Tile::M1)]),
        None
    );
}

#[test]
fn test_sequence_pattern_costs() {
    // #401: 345m 345p 34s with 5s missing, then 99p and 1z 7z 2m 8s.
    let hand = [
        Tile::M3,
        Tile::M4,
        Tile::M5,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::S3,
        Tile::S4,
        Tile::P9,
        Tile::P9,
        Tile::Z1,
        Tile::Z7,
        Tile::M2,
    ];
    // One tile for the pattern; the rest needs a meld from loose tiles.
    assert_eq!(cost(TargetYaku::MixedTriple(2), &hand, &[]), Some(3));
    // With every 5s visible, the pattern is gone.
    let mut visible = [0u8; 34];
    visible[Tile::S5 as usize] = 4;
    assert_eq!(
        target_cost(TargetYaku::MixedTriple(2), &tiles(&hand), &[], &visible),
        None
    );

    // A called 123m counts toward the Pure Straight; a second meld
    // outside it leaves no room.
    let rest = [
        Tile::M4,
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::M8,
        Tile::P2,
        Tile::P2,
        Tile::P7,
        Tile::S5,
        Tile::S6,
        Tile::Z3,
    ];
    assert_eq!(
        cost(TargetYaku::PureStraight(0), &rest, &[chi(Tile::M1)]),
        Some(2)
    );
    assert_eq!(
        cost(
            TargetYaku::PureStraight(0),
            &rest[..8],
            &[pon(Tile::Z6), pon(Tile::S9)]
        ),
        None
    );
}

#[test]
fn test_outside_hand_costs() {
    // #401: 123m 789p 12s 99s White White 5m 4p 7s.
    let hand = [
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::P7,
        Tile::P8,
        Tile::P9,
        Tile::S1,
        Tile::S2,
        Tile::S9,
        Tile::S9,
        Tile::Z5,
        Tile::Z5,
        Tile::M5,
    ];
    // Two melds, 12s, the White pair toward a triplet, 99s as the head.
    assert_eq!(cost(TargetYaku::OutsideHand, &hand, &[]), Some(2));
    // Without honours the White pair is no use.
    assert_eq!(cost(TargetYaku::PureOutsideHand, &hand, &[]), Some(4));
    // A 456 meld rules both out.
    assert_eq!(
        cost(TargetYaku::OutsideHand, &hand[3..], &[chi(Tile::M4)]),
        None
    );
}

#[test]
fn test_outside_hand_needs_a_sequence() {
    // Review of #449: Chanta and Junchan need a sequence. With four
    // terminal pons called, none can be added.
    let melds = [pon(Tile::M1), pon(Tile::M9), pon(Tile::P1), pon(Tile::P9)];
    assert_eq!(cost(TargetYaku::PureOutsideHand, &[Tile::S1], &melds), None);
    assert_eq!(cost(TargetYaku::OutsideHand, &[Tile::S1], &melds), None);

    // With a chi among them, the lone terminal waits for its pair.
    let melds = [pon(Tile::M1), pon(Tile::M9), pon(Tile::P1), chi(Tile::P7)];
    assert_eq!(
        cost(TargetYaku::PureOutsideHand, &[Tile::S1], &melds),
        Some(1)
    );

    // Three terminal triplets in hand: one pair has to give way to a
    // sequence.
    let hand = [
        Tile::M1,
        Tile::M1,
        Tile::M1,
        Tile::M9,
        Tile::M9,
        Tile::M9,
        Tile::P1,
        Tile::P1,
        Tile::P1,
        Tile::S9,
        Tile::S9,
        Tile::Z1,
        Tile::Z1,
    ];
    // One tile from a hand of triplets, but an outside hand keeps a
    // single 9s for 789s: two tiles.
    assert_eq!(cost(TargetYaku::OutsideHand, &hand, &[]), Some(2));

    // Four triplets in hand: 111m splits into the head and 123m.
    let hand = [
        Tile::M1,
        Tile::M1,
        Tile::M1,
        Tile::M9,
        Tile::M9,
        Tile::M9,
        Tile::P1,
        Tile::P1,
        Tile::P1,
        Tile::P9,
        Tile::P9,
        Tile::P9,
        Tile::S1,
    ];
    assert_eq!(cost(TargetYaku::PureOutsideHand, &hand, &[]), Some(2));
}

#[test]
fn test_outside_hand_needs_a_sequence_it_can_still_make() {
    // Review of #449: with 1m, 9m and 1p called and 11s 99s in hand, the
    // last meld has to be 123 or 789 in some suit. Once every 2 and 8 is
    // gone, none can be made.
    let melds = [pon(Tile::M1), pon(Tile::M9), pon(Tile::P1)];
    let hand = tiles(&[Tile::S1, Tile::S1, Tile::S9, Tile::S9]);
    let mut visible = [0u8; 34];
    for target in [TargetYaku::OutsideHand, TargetYaku::PureOutsideHand] {
        assert_eq!(target_cost(target, &hand, &melds, &visible), Some(2));
    }
    // With only 123p left, no tile in hand goes into it: 1p, 2p and 3p all
    // have to come in.
    for t in [Tile::M2, Tile::M8, Tile::P8, Tile::S2, Tile::S8] {
        visible[t as usize] = 4;
    }
    for target in [TargetYaku::OutsideHand, TargetYaku::PureOutsideHand] {
        assert_eq!(target_cost(target, &hand, &melds, &visible), Some(3));
    }
    visible[Tile::P2 as usize] = 4;
    for target in [TargetYaku::OutsideHand, TargetYaku::PureOutsideHand] {
        assert_eq!(target_cost(target, &hand, &melds, &visible), None);
    }
}

#[test]
fn test_outside_hand_needs_a_head_it_can_still_make() {
    // Review of #449: with 1m, 9m and 1p called and 19p 19s in hand, the
    // last meld can only be 123p, and every terminal is gone, so no
    // terminal pair can be made.
    let melds = [pon(Tile::M1), pon(Tile::M9), pon(Tile::P1)];
    let hand = tiles(&[Tile::P1, Tile::P9, Tile::S1, Tile::S9]);
    let mut visible = [0u8; 34];
    for t in [
        Tile::M1,
        Tile::M9,
        Tile::P1,
        Tile::P9,
        Tile::S1,
        Tile::S9,
        Tile::M2,
        Tile::M8,
        Tile::P8,
        Tile::S2,
        Tile::S8,
    ] {
        visible[t as usize] = 4;
    }
    assert_eq!(
        target_cost(TargetYaku::PureOutsideHand, &hand, &melds, &visible),
        None
    );
    // An honour pair can still be drawn: 2p and 3p for 123p, and two
    // copies of an honour.
    assert_eq!(
        target_cost(TargetYaku::OutsideHand, &hand, &melds, &visible),
        Some(4)
    );
}

#[test]
fn test_outside_loose_tile_needs_a_meld_it_can_still_make() {
    // Review of #449: with 123p, 1m and 9m called and 99s as the head, 3s
    // and 7s each start an outside sequence. Once every 2s and 8s is gone,
    // neither can, and the last meld takes three new tiles.
    let melds = [chi(Tile::P1), pon(Tile::M1), pon(Tile::M9)];
    let hand = [Tile::S3, Tile::S7, Tile::S9, Tile::S9];
    assert_eq!(cost(TargetYaku::PureOutsideHand, &hand, &melds), Some(2));
    let mut visible = [0u8; 34];
    visible[Tile::S2 as usize] = 4;
    visible[Tile::S8 as usize] = 4;
    assert_eq!(
        target_cost(TargetYaku::PureOutsideHand, &tiles(&hand), &melds, &visible),
        Some(3)
    );
}

#[test]
fn test_straight_target_reserves_its_missing_tiles() {
    // Review of #449, as in #443: the Pure Straight lacks 9m, and the
    // second 78m needs it too, with every 6m gone. Only one 9m is left,
    // so the last meld has to come from 22p.
    let melds = [chi(Tile::M1)];
    let hand = tiles(&[
        Tile::M4,
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::M7,
        Tile::M8,
        Tile::M8,
        Tile::P2,
        Tile::P2,
        Tile::P7,
    ]);
    let mut visible = [0u8; 34];
    visible[Tile::M6 as usize] = 4;
    visible[Tile::M9 as usize] = 2;
    let target = TargetYaku::PureStraight(0);
    assert_eq!(target_cost(target, &hand, &melds, &visible), Some(2));
    visible[Tile::M9 as usize] = 3;
    assert_eq!(target_cost(target, &hand, &melds, &visible), Some(3));
}

#[test]
fn test_straight_target_without_a_head_is_none() {
    // Review of #449: 123m and 456m are called and the last 9m goes to
    // 789m. 1p and 2p are dead and every other kind has one copy left, so
    // no head can be made. The cost is `None`, not an overflow from adding
    // the missing 9m to an impossible rest.
    let melds = [chi(Tile::M1), chi(Tile::M4), pon(Tile::Z5)];
    let hand = tiles(&[Tile::M7, Tile::M8, Tile::P1, Tile::P2]);
    let mut visible = [3u8; 34];
    for t in [Tile::M7, Tile::M8, Tile::P1, Tile::P2] {
        visible[t as usize] = 4;
    }
    let target = TargetYaku::PureStraight(0);
    assert_eq!(target_cost(target, &hand, &melds, &visible), None);
    // With a 1p left, it pairs the 1p: the 9m and the 1p.
    visible[Tile::P1 as usize] = 3;
    assert_eq!(target_cost(target, &hand, &melds, &visible), Some(2));
}

#[test]
fn test_outside_partial_needs_its_completing_tile() {
    // Review of #449: 23p only completes to 123p, so once every 1p is
    // gone the hand is no longer one tile from winning. Neither tile fits
    // another outside sequence, which takes three new tiles.
    let melds = [pon(Tile::M1), pon(Tile::M9), pon(Tile::S1)];
    let hand = [Tile::P2, Tile::P3, Tile::S9, Tile::S9];
    assert_eq!(cost(TargetYaku::PureOutsideHand, &hand, &melds), Some(1));
    let mut visible = [0u8; 34];
    visible[Tile::P1 as usize] = 4;
    assert_eq!(
        target_cost(TargetYaku::PureOutsideHand, &tiles(&hand), &melds, &visible),
        Some(3)
    );
}

fn aim_state(hand: &[TileType], drawn: TileType) -> CpuGameState {
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.my_hand = tiles(hand);
    state.my_drawn = Some(Tile::new(drawn));
    state
}

fn strong() -> CpuConfig {
    CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
}

/// A strong CPU with [`HeuristicGroup::YakuAim`], which is off by default.
fn aiming() -> CpuConfig {
    strong().with_group(HeuristicGroup::YakuAim)
}

/// A strong CPU with [`HeuristicGroup::FormAim`], which is off by default.
fn keeping_forms() -> CpuConfig {
    strong().with_group(HeuristicGroup::FormAim)
}

#[test]
fn test_formal_tenpai_call_keeps_the_aim() {
    // Review of #449: near the exhaustive draw, the formal-tenpai pon
    // (#409) returned before the aim was asked. With seven pairs locked,
    // the White pon is refused all the same.
    let hand = tiles(&[
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::P2,
        Tile::P2,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S7,
        Tile::S8,
        Tile::Z1,
        Tile::Z5,
        Tile::Z5,
    ]);
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.remaining_tiles = 8;
    state.my_hand = hand;
    state.aim = Some(Aim::SevenPairs);
    let (hand_after, melds_after) =
        crate::cpu::heuristics::hand_after_pon(&state, Tile::new(Tile::Z5)).unwrap();
    let keishiki = |config: &CpuConfig| {
        crate::cpu::heuristics::is_keishiki_call(
            &CallContext {
                state: &state,
                config,
            },
            &hand_after,
            &melds_after,
        )
    };
    assert!(keishiki(&strong()));
    assert!(!keishiki(&keeping_forms()));
}

#[test]
fn test_aim_groups_are_off_by_default() {
    // #401: neither improved the average placement.
    let config = strong();
    assert!(!aims(&config));
    for group in [HeuristicGroup::YakuAim, HeuristicGroup::FormAim] {
        assert!(HeuristicGroup::OFF_BY_DEFAULT.contains(&group));
        assert!(!config.uses(group));
    }
    assert!(aims(&aiming()));
    assert!(aims(&keeping_forms()));
    let normal = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::YakuAim)
        .with_group(HeuristicGroup::FormAim);
    assert!(!aims(&normal));
}

/// 123m 45m 78m 99m White White 4p 8s: two steps from tenpai, as close as
/// a Half Flush in characters or a Pure Straight.
const NEAR_FLUSH: [TileType; 13] = [
    Tile::M1,
    Tile::M2,
    Tile::M3,
    Tile::M4,
    Tile::M5,
    Tile::M7,
    Tile::M8,
    Tile::M9,
    Tile::M9,
    Tile::Z5,
    Tile::Z5,
    Tile::P4,
    Tile::S8,
];

#[test]
fn test_aim_chosen_from_the_starting_hand() {
    // #401: the near hand aims for the Half Flush in characters, the more
    // valuable of the two targets as near as its plain shanten.
    let state = aim_state(&NEAR_FLUSH, Tile::S5);
    let (hand, melds) = own_tiles(&state);
    assert_eq!(plain_shanten(&hand), 2);
    assert_eq!(cost(TargetYaku::HalfFlush(0), &NEAR_FLUSH, &melds), Some(3));
    assert_eq!(
        cost(TargetYaku::PureStraight(0), &NEAR_FLUSH, &melds),
        Some(3)
    );
    assert_eq!(
        next_aim(&state, &aiming()),
        Aim::Yaku(TargetYaku::HalfFlush(0))
    );
    // Without the group, or with forms only, no yaku is aimed for.
    assert_eq!(next_aim(&state, &keeping_forms()), Aim::Free);

    // The leaning hand is three steps away: too far to choose an aim.
    let state = aim_state(&LEANING_FLUSH, Tile::S5);
    assert_eq!(next_aim(&state, &aiming()), Aim::Free);

    // 234m 567p 345s 66p 78s 9m East, tenpai: no target is near.
    let balanced = [
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P5,
        Tile::P6,
        Tile::P7,
        Tile::S3,
        Tile::S4,
        Tile::S5,
        Tile::P6,
        Tile::P6,
        Tile::S7,
        Tile::S8,
    ];
    let state = aim_state(&balanced, Tile::Z1);
    assert_eq!(next_aim(&state, &aiming()), Aim::Free);
}

#[test]
fn test_aim_needs_a_target_as_near_as_the_plain_shanten() {
    // #401: 123m 456m 45p 78s White White 9m, one step from tenpai. The
    // Pure Straight in characters is one step further, so the hand builds
    // freely rather than slow down.
    let hand = [
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::M5,
        Tile::M6,
        Tile::P4,
        Tile::P5,
        Tile::S7,
        Tile::S8,
        Tile::Z5,
        Tile::Z5,
        Tile::M9,
    ];
    let state = aim_state(&hand, Tile::Z1);
    let (tiles, _) = own_tiles(&state);
    assert_eq!(plain_shanten(&tiles), 1);
    assert_eq!(cost(TargetYaku::PureStraight(0), &hand, &[]), Some(3));
    assert_eq!(next_aim(&state, &aiming()), Aim::Free);
}

#[test]
fn test_aim_kept_until_it_cannot_be_made() {
    // #401: once chosen, the aim stays while the target can be made.
    let mut state = aim_state(&LEANING_FLUSH, Tile::S5);
    state.aim = Some(Aim::Yaku(TargetYaku::PureStraight(1)));
    assert_eq!(
        next_aim(&state, &aiming()),
        Aim::Yaku(TargetYaku::PureStraight(1))
    );
    // With every 1p gone, it is dropped for good.
    state.all_discards[1] = tiles(&[Tile::P1; 4]);
    assert_eq!(next_aim(&state, &aiming()), Aim::Free);
    state.aim = Some(Aim::Free);
    assert_eq!(next_aim(&state, &aiming()), Aim::Free);
}

/// 11m 33p 55s 77s 99m East East North 2p 6s 8p 3s: five pairs.
const FIVE_PAIRS: [TileType; 13] = [
    Tile::M1,
    Tile::M1,
    Tile::P3,
    Tile::P3,
    Tile::S5,
    Tile::S5,
    Tile::S7,
    Tile::S7,
    Tile::M9,
    Tile::M9,
    Tile::Z1,
    Tile::P8,
    Tile::S3,
];

#[test]
fn test_seven_pairs_locked_once_chosen() {
    // #401: five pairs closer than the standard form choose seven pairs.
    let mut state = aim_state(&FIVE_PAIRS, Tile::Z4);
    assert_eq!(next_aim(&state, &keeping_forms()), Aim::SevenPairs);
    // Aiming for yaku only, the pairs are not locked.
    assert_eq!(next_aim(&state, &aiming()), Aim::Free);
    state.aim = Some(Aim::SevenPairs);
    // A hand the route choice would now build normally keeps the pairs.
    state.my_hand = tiles(&LEANING_FLUSH);
    assert_eq!(next_aim(&state, &keeping_forms()), Aim::SevenPairs);
    // Short of pairs and live singles, it is dropped.
    let mut dead = aim_state(&FIVE_PAIRS, Tile::Z4);
    dead.aim = Some(Aim::SevenPairs);
    dead.all_discards[2] = tiles(&[
        Tile::P8,
        Tile::P8,
        Tile::P8,
        Tile::S3,
        Tile::S3,
        Tile::S3,
        Tile::Z4,
        Tile::Z4,
        Tile::Z4,
    ]);
    // Five pairs, the East single only: six.
    assert_eq!(next_aim(&dead, &keeping_forms()), Aim::Free);
}

#[test]
fn test_ten_orphan_kinds_has_a_say_only_against_thirteen_orphans() {
    // PR #476 review: the rule was recorded for every hand short of orphans,
    // whether or not the route choice picked Thirteen Orphans.
    let chosen = |hand: &[TileType; 13], drawn: TileType| {
        let state = aim_state(hand, drawn);
        take_applied_groups();
        let aim = next_aim(&state, &keeping_forms());
        let applied = take_applied_groups() & group_bit(HeuristicGroup::TenOrphanKinds) != 0;
        (aim, applied)
    };
    // 234678m 88p 23467s, no orphan at all.
    let no_orphans = [
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::M6,
        Tile::M7,
        Tile::M8,
        Tile::P8,
        Tile::P8,
        Tile::S2,
        Tile::S3,
        Tile::S4,
        Tile::S6,
        Tile::S7,
    ];
    assert_eq!(chosen(&no_orphans, Tile::P5), (Aim::Free, false));
    // Nine kinds, with the tenth drawn or not.
    let nine_kinds = [
        Tile::M1,
        Tile::M9,
        Tile::P1,
        Tile::P9,
        Tile::S1,
        Tile::S9,
        Tile::Z1,
        Tile::Z2,
        Tile::Z3,
        Tile::M4,
        Tile::P5,
        Tile::P6,
        Tile::S5,
    ];
    assert_eq!(chosen(&nine_kinds, Tile::S7), (Aim::Free, true));
    assert_eq!(chosen(&nine_kinds, Tile::Z4), (Aim::ThirteenOrphans, false));
}

#[test]
fn test_aim_penalty_keeps_the_target() {
    // #401: under a Half Flush aim, dropping the 4m costs a step; the 4p
    // costs nothing.
    let mut state = aim_state(&LEANING_FLUSH, Tile::S5);
    state.aim = Some(Aim::Yaku(TargetYaku::HalfFlush(0)));
    let config = aiming();
    let ctx = DiscardContext {
        state: &state,
        config: &config,
        attacking: true,
    };
    let candidate = |tile: TileType| {
        let mut hand = state.my_hand.clone();
        hand.extend(state.my_drawn);
        let pos = hand.iter().position(|t| t.get() == tile).unwrap();
        hand.remove(pos);
        DiscardCandidate {
            tile: Tile::new(tile),
            shanten: calc_shanten_number(&Hand::new(hand, None)),
            acceptance_count: 0,
            estimated_value: 0.0,
            safety: 0.5,
        }
    };
    assert_eq!(yaku_aim_penalty(&ctx, &candidate(Tile::M4)), -AIM_WEIGHT);
    assert_eq!(yaku_aim_penalty(&ctx, &candidate(Tile::P4)), 0.0);
    // Not while defending, nor with the group off, as it is by default.
    let defending = DiscardContext {
        attacking: false,
        ..ctx
    };
    assert_eq!(yaku_aim_penalty(&defending, &candidate(Tile::M4)), 0.0);
    let off = strong();
    let ctx = DiscardContext {
        state: &state,
        config: &off,
        attacking: true,
    };
    assert_eq!(yaku_aim_penalty(&ctx, &candidate(Tile::M4)), 0.0);
}

#[test]
fn test_calls_that_rule_out_the_aim_are_forbidden() {
    // #401: a Half Flush in characters takes no chi in circles, but may
    // pon a White.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.my_hand = tiles(&LEANING_FLUSH);
    state.my_hand[11] = Tile::new(Tile::P5);
    state.aim = Some(Aim::Yaku(TargetYaku::HalfFlush(0)));
    let config = aiming();
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(
        judge_chi(
            &ctx,
            Tile::new(Tile::P3),
            [Tile::new(Tile::P4), Tile::new(Tile::P5)]
        ),
        CallJudgement::Forbid
    );
    assert_eq!(
        judge_pon(&ctx, Tile::new(Tile::Z5)),
        CallJudgement::Encourage
    );

    // Seven pairs takes no call at all.
    state.aim = Some(Aim::SevenPairs);
    let forms = keeping_forms();
    let ctx = CallContext {
        state: &state,
        config: &forms,
    };
    assert_eq!(judge_pon(&ctx, Tile::new(Tile::Z5)), CallJudgement::Forbid);
    // Unless its group is off, as it is by default.
    let off = strong();
    let ctx = CallContext {
        state: &state,
        config: &off,
    };
    assert_eq!(
        judge_pon(&ctx, Tile::new(Tile::Z5)),
        CallJudgement::Encourage
    );
}
