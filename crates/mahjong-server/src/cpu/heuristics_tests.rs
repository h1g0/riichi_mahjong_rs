//! Unit tests for the heuristics.

use super::*;
use mahjong_core::hand::Hand;
use mahjong_core::hand_info::hand_analyzer::calc_shanten_number;
use mahjong_core::tile::Tile;

use crate::cpu::client::{group_bit, take_applied_groups};
use crate::cpu::evaluator::{evaluate_discards, select_best_discard};

fn make_candidate(tile_type: u32) -> DiscardCandidate {
    let hand = Hand::new(vec![Tile::new(tile_type)], None);
    DiscardCandidate {
        tile: Tile::new(tile_type),
        shanten: calc_shanten_number(&hand),
        acceptance_count: 0,
        estimated_value: 0.0,
        safety: 0.5,
    }
}

fn fixed_bonus_heuristic(
    name: &'static str,
    group: HeuristicGroup,
    apply: fn(&DiscardContext, &DiscardCandidate) -> f64,
) -> DiscardHeuristic {
    DiscardHeuristic { name, group, apply }
}

#[test]
fn test_registry_returns_zero_when_disabled() {
    // With heuristics disabled the real registry always yields 0 (A/B baseline).
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[Tile::M1, Tile::Z3, Tile::M5, Tile::M6]);
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced).without_heuristics();
    let ctx = DiscardContext {
        state: &state,
        config: &config,
        attacking: true,
    };
    for t in [Tile::M1, Tile::Z3, Tile::M5] {
        assert_eq!(discard_adjustment(&ctx, &make_candidate(t)), 0.0);
    }
}

#[test]
fn test_level_gating() {
    let heuristics = [
        fixed_bonus_heuristic("weak-rule", HeuristicGroup::IsolatedFirst, |_, _| 1.0),
        fixed_bonus_heuristic("normal-rule", HeuristicGroup::FiveBlock, |_, _| 10.0),
        fixed_bonus_heuristic("strong-rule", HeuristicGroup::ExcessPairs, |_, _| 100.0),
    ];
    let state = CpuGameState::new();
    let candidate = make_candidate(Tile::M1);

    // Weak: only weak-and-up heuristics.
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = DiscardContext {
        state: &state,
        config: &config,
        attacking: true,
    };
    assert_eq!(discard_adjustment_with(&heuristics, &ctx, &candidate), 1.0);

    // Normal: weak-and-up plus normal-and-up.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = DiscardContext {
        state: &state,
        config: &config,
        attacking: true,
    };
    assert_eq!(discard_adjustment_with(&heuristics, &ctx, &candidate), 11.0);

    // Strong: everything.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let ctx = DiscardContext {
        state: &state,
        config: &config,
        attacking: true,
    };
    assert_eq!(
        discard_adjustment_with(&heuristics, &ctx, &candidate),
        111.0
    );
}

#[test]
fn test_heuristics_disabled_config_returns_zero() {
    // heuristics_enabled=false disables everything (A/B baseline).
    let heuristics = [fixed_bonus_heuristic(
        "weak-rule",
        HeuristicGroup::IsolatedFirst,
        |_, _| 1.0,
    )];
    let state = CpuGameState::new();
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced).without_heuristics();
    let ctx = DiscardContext {
        state: &state,
        config: &config,
        attacking: true,
    };
    let candidate = make_candidate(Tile::M1);
    assert_eq!(discard_adjustment_with(&heuristics, &ctx, &candidate), 0.0);
}

// --- Tiers ---

#[test]
fn test_each_level_plays_the_tiers_up_to_its_own() {
    use HeuristicTier::{Advanced, Basic, Common};
    for (level, tiers) in [
        (CpuLevel::Weak, &[Basic][..]),
        (CpuLevel::Normal, &[Basic, Common]),
        (CpuLevel::Strong, &[Basic, Common, Advanced]),
    ] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        for &group in HeuristicGroup::ALL {
            let on = !HeuristicGroup::OFF_BY_DEFAULT.contains(&group);
            let played = tiers.contains(&group.tier());
            assert_eq!(config.uses(group), on && played, "{level:?} {group:?}");
            // Switching a group on does not lift a level above itself.
            let switched_on = config.clone().with_group(group);
            assert_eq!(switched_on.uses(group), played, "{level:?} {group:?}");
        }
    }
}

#[test]
fn test_looking_ahead_and_deal_in_rates_are_for_strong_only() {
    // Weak and normal must not grow too strong for the people they play:
    // what takes calculation or statistics stays with strong.
    for group in [
        HeuristicGroup::SecondAcceptance,
        HeuristicGroup::PointsAhead,
        HeuristicGroup::ShapeUpgrades,
        HeuristicGroup::WorthwhileCall,
        HeuristicGroup::WorthwhilePon,
        HeuristicGroup::RiskyPush,
        HeuristicGroup::WorthwhilePush,
        HeuristicGroup::PointsAtRisk,
        HeuristicGroup::DealInRates,
    ] {
        assert_eq!(group.tier(), HeuristicTier::Advanced, "{group:?}");
    }
}

// --- Switching off one heuristic group ---

#[test]
fn test_without_group_switches_off_only_that_group() {
    let full = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    for &off in HeuristicGroup::ALL {
        let ablated = full.clone().without_group(off);
        for &group in HeuristicGroup::ALL {
            let on_by_default = !HeuristicGroup::OFF_BY_DEFAULT.contains(&group);
            assert_eq!(full.uses(group), on_by_default, "{group:?} in the full CPU");
            assert_eq!(
                ablated.uses(group),
                on_by_default && group != off,
                "switching off {off:?} changed {group:?}"
            );
        }
    }
}

#[test]
fn test_with_group_switches_on_only_that_group() {
    let full = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    for &on in HeuristicGroup::ALL {
        let switched = full.clone().with_group(on);
        for &group in HeuristicGroup::ALL {
            assert_eq!(
                switched.uses(group),
                full.uses(group) || group == on,
                "switching on {on:?} changed {group:?}"
            );
        }
        // Switching off again wins, whatever the default.
        assert!(!switched.without_group(on).uses(on), "{on:?}");
    }
}

#[test]
fn test_without_heuristics_switches_off_every_group() {
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced).without_heuristics();
    for &group in HeuristicGroup::ALL {
        assert!(!config.uses(group), "{group:?} still applies");
    }
}

#[test]
fn test_switched_off_group_is_skipped_in_discard_adjustment() {
    let heuristics = [
        fixed_bonus_heuristic("dora-rule", HeuristicGroup::ProtectDora, |_, _| 1.0),
        fixed_bonus_heuristic("pair-rule", HeuristicGroup::SolePair, |_, _| 10.0),
    ];
    let state = CpuGameState::new();
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::SolePair);
    let ctx = DiscardContext {
        state: &state,
        config: &config,
        attacking: true,
    };
    let candidate = make_candidate(Tile::M1);
    assert_eq!(discard_adjustment_with(&heuristics, &ctx, &candidate), 1.0);
}

thread_local! {
    /// Calls of [`counted_bonus`] on this thread.
    static COUNTED_CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn counted_bonus(_: &DiscardContext, _: &DiscardCandidate) -> f64 {
    COUNTED_CALLS.with(|n| n.set(n.get() + 1));
    1.0
}

#[test]
fn test_group_that_is_off_is_not_computed() {
    // Review of #456: a group that is off, by default or switched off, is
    // skipped before its calculation runs, so the default CPU does not
    // pay for #454's shanten searches. A group that is on and has a say
    // is still recorded (#410).
    let heuristics = [
        fixed_bonus_heuristic(
            "dora-acceptance",
            HeuristicGroup::DoraAcceptance,
            counted_bonus,
        ),
        fixed_bonus_heuristic("pair-rule", HeuristicGroup::SolePair, counted_bonus),
    ];
    let state = CpuGameState::new();
    let candidate = make_candidate(Tile::M1);
    let default = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let both = group_bit(HeuristicGroup::DoraAcceptance) | group_bit(HeuristicGroup::SolePair);
    for (config, calls, recorded) in [
        (default.clone(), 1, group_bit(HeuristicGroup::SolePair)),
        (
            default.clone().without_group(HeuristicGroup::SolePair),
            0,
            0,
        ),
        (
            default.clone().with_group(HeuristicGroup::DoraAcceptance),
            2,
            both,
        ),
    ] {
        let ctx = DiscardContext {
            state: &state,
            config: &config,
            attacking: true,
        };
        COUNTED_CALLS.with(|n| n.set(0));
        take_applied_groups();
        assert_eq!(
            discard_adjustment_with(&heuristics, &ctx, &candidate),
            f64::from(calls)
        );
        assert_eq!(COUNTED_CALLS.with(|n| n.get()), calls);
        assert_eq!(take_applied_groups() & both, recorded);
    }
}

// --- Discard heuristics ---

fn attack_ctx<'a>(state: &'a CpuGameState, config: &'a CpuConfig) -> DiscardContext<'a> {
    DiscardContext {
        state,
        config,
        attacking: true,
    }
}

#[test]
fn test_isolated_tile_bonus_ordering() {
    // Isolated-tile discard order: guest wind > 1/9 > value honour > 2/8 > inside.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::East;
    state.round_wind = Wind::East;
    // Z3 guest wind, Z5 value honour, M1/S8 isolated terminals, M5 isolated inside, P7P7 pair.
    state.my_hand = tiles(&[
        Tile::Z3,
        Tile::Z5,
        Tile::M1,
        Tile::S8,
        Tile::M5,
        Tile::P7,
        Tile::P7,
    ]);
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);

    let bonus = |t: u32| isolated_tile_bonus(&ctx, &make_candidate(t));

    assert!(bonus(Tile::Z3) > bonus(Tile::M1), "guest wind > terminal");
    assert!(bonus(Tile::M1) > bonus(Tile::Z5), "terminal > value honour");
    assert!(bonus(Tile::Z5) > bonus(Tile::S8), "value honour > 2 or 8");
    assert!(bonus(Tile::S8) > bonus(Tile::M5), "2 or 8 > middle tile");
    assert_eq!(
        bonus(Tile::M5),
        0.0,
        "an isolated middle tile should not be discarded indiscriminately"
    );
    assert_eq!(bonus(Tile::P7), 0.0, "a pair is not an isolated tile");
}

#[test]
fn test_isolated_tile_bonus_requires_isolation() {
    // A neighbour within two ranks means not isolated.
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[Tile::M1, Tile::M3, Tile::M9, Tile::S9]);
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);

    // M1 forms a closed-shape candidate with M3, so it is not isolated.
    assert_eq!(isolated_tile_bonus(&ctx, &make_candidate(Tile::M1)), 0.0);
    // M9 and S9 are isolated.
    assert!(isolated_tile_bonus(&ctx, &make_candidate(Tile::M9)) > 0.0);
    assert!(isolated_tile_bonus(&ctx, &make_candidate(Tile::S9)) > 0.0);
}

#[test]
fn test_shape_protection_bonus() {
    // Two-sided shapes score negative (kept); edge/closed positive (shed).
    let mut state = CpuGameState::new();
    // M2M3 two-sided, P1P2 edge, S3S5 closed, S8S8 pair.
    state.my_hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::P1,
        Tile::P2,
        Tile::S3,
        Tile::S5,
        Tile::S8,
        Tile::S8,
    ]);
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);

    let bonus = |t: u32| shape_protection_bonus(&ctx, &make_candidate(t));

    assert!(
        bonus(Tile::M2) < 0.0,
        "tiles in a two-sided shape should be protected"
    );
    assert!(
        bonus(Tile::M3) < 0.0,
        "tiles in a two-sided shape should be protected"
    );
    assert!(
        bonus(Tile::P1) > 0.0,
        "an edge-wait shape should be easier to discard"
    );
    assert!(
        bonus(Tile::S3) > 0.0,
        "a closed-wait shape should be easier to discard"
    );
    assert!(
        bonus(Tile::S5) > 0.0,
        "a closed-wait shape should be easier to discard"
    );
    assert_eq!(bonus(Tile::S8), 0.0, "pairs should be excluded");
}

#[test]
fn test_shape_protection_inactive_when_defending() {
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[Tile::M2, Tile::M3]);
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = DiscardContext {
        state: &state,
        config: &config,
        attacking: false,
    };
    assert_eq!(shape_protection_bonus(&ctx, &make_candidate(Tile::M2)), 0.0);
}

#[test]
fn test_dora_protection_bonus() {
    let mut state = CpuGameState::new();
    state.dora_indicators = vec![Tile::new(Tile::P8)]; // dora is P9
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);

    // Dora carries a penalty.
    assert!(dora_protection_bonus(&ctx, &make_candidate(Tile::P9)) < 0.0);
    // Non-dora is unaffected.
    assert_eq!(dora_protection_bonus(&ctx, &make_candidate(Tile::S9)), 0.0);

    // Red fives too.
    let red_five = DiscardCandidate {
        tile: Tile::new_red(Tile::M5),
        ..make_candidate(Tile::M5)
    };
    assert!(dora_protection_bonus(&ctx, &red_five) < 0.0);

    // No adjustment while defending; safety takes over.
    let defending = DiscardContext {
        state: &state,
        config: &config,
        attacking: false,
    };
    assert_eq!(
        dora_protection_bonus(&defending, &make_candidate(Tile::P9)),
        0.0
    );
}

#[test]
fn test_defense_safety_bonus() {
    let state = CpuGameState::new();
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);

    let mut candidate = make_candidate(Tile::M5);
    candidate.safety = 1.0;

    // No adjustment while attacking.
    let attacking = attack_ctx(&state, &config);
    assert_eq!(defense_safety_bonus(&attacking, &candidate), 0.0);

    // While defending, safety weighs 300 (three shanten steps).
    let defending = DiscardContext {
        state: &state,
        config: &config,
        attacking: false,
    };
    assert_eq!(defense_safety_bonus(&defending, &candidate), 300.0);

    // Genbutsu (1.0) vs off-suji inside (0.15) exceeds two shanten steps.
    candidate.safety = 0.15;
    let dangerous = defense_safety_bonus(&defending, &candidate);
    assert!(300.0 - dangerous > 200.0);
}

// --- Block theory (#149 #150 #151 #153) ---

/// Six-block hand: 2 groups + closed + two-sided x2 + pair.
fn six_block_state() -> CpuGameState {
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::M7,
        Tile::M8,
        Tile::M9,
        Tile::P1,
        Tile::P3,
        Tile::S6,
        Tile::S7,
        Tile::S2,
        Tile::S3,
        Tile::Z5,
    ]);
    state.my_drawn = Some(Tile::new(Tile::Z5));
    state
}

#[test]
fn test_count_blocks() {
    let state = six_block_state();
    // M234 + M789 + P1P3 + S67 + S23 + Z5Z5 = six blocks.
    assert_eq!(count_blocks(&state), 6);

    // Five-block hand.
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S4,
        Tile::S5,
        Tile::S6,
        Tile::M9,
        Tile::M9,
        Tile::P9,
        Tile::Z3,
    ]);
    state.my_drawn = Some(Tile::new(Tile::S9));
    assert_eq!(count_blocks(&state), 4); // 3 groups + pair; floaters do not count
}

#[test]
fn test_five_block_bonus_dismantles_weak_blocks() {
    let state = six_block_state();
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);

    let bonus = |t: u32| five_block_bonus(&ctx, &make_candidate(t));

    // Closed-shape tiles may be shed.
    assert!(bonus(Tile::P1) > 0.0);
    assert!(bonus(Tile::P3) > 0.0);
    // Two-sided shapes are exempt.
    assert_eq!(bonus(Tile::S6), 0.0);
    assert_eq!(bonus(Tile::S2), 0.0);
    // A single pair is not surplus.
    assert_eq!(bonus(Tile::Z5), 0.0);
}

#[test]
fn test_five_block_bonus_inactive_under_six_blocks() {
    // At five blocks or fewer even closed shapes get no bonus.
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::M7,
        Tile::M8,
        Tile::M9,
        Tile::P1,
        Tile::P3,
        Tile::S6,
        Tile::S7,
        Tile::Z5,
    ]);
    state.my_drawn = Some(Tile::new(Tile::Z5));
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);
    assert_eq!(five_block_bonus(&ctx, &make_candidate(Tile::P1)), 0.0);
}

#[test]
fn test_five_block_bonus_surplus_pair() {
    // At six blocks with two pairs, shedding a pair is allowed.
    let mut state = six_block_state();
    // Turn S23 into S3S3 for a second pair (M234 M789 P1P3 S67 S3S3 Z5Z5).
    state.my_hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::M7,
        Tile::M8,
        Tile::M9,
        Tile::P1,
        Tile::P3,
        Tile::S6,
        Tile::S7,
        Tile::S3,
        Tile::S3,
        Tile::Z5,
    ]);
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);
    assert!(five_block_bonus(&ctx, &make_candidate(Tile::S3)) > 0.0);
    assert!(five_block_bonus(&ctx, &make_candidate(Tile::Z5)) > 0.0);
}

#[test]
fn test_sole_pair_protection() {
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::M9,
        Tile::M9,
        Tile::P9,
        Tile::Z3,
    ]);
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);

    // The only pair is protected.
    assert!(sole_pair_protection(&ctx, &make_candidate(Tile::M9)) < 0.0);
    // Non-pairs are exempt.
    assert_eq!(sole_pair_protection(&ctx, &make_candidate(Tile::P9)), 0.0);

    // Two pairs lift the protection.
    state.my_hand.push(Tile::new(Tile::P9));
    let ctx = attack_ctx(&state, &config);
    assert_eq!(sole_pair_protection(&ctx, &make_candidate(Tile::M9)), 0.0);

    // A triplet supplies another head candidate, lifting the protection.
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[Tile::M9, Tile::M9, Tile::S5, Tile::S5, Tile::S5, Tile::P2]);
    let ctx = attack_ctx(&state, &config);
    assert_eq!(sole_pair_protection(&ctx, &make_candidate(Tile::M9)), 0.0);
}

#[test]
fn test_dead_shape_bonus_kanchan() {
    let mut state = CpuGameState::new();
    // S2S4 closed shape waiting on S3.
    state.my_hand = tiles(&[Tile::S2, Tile::S4, Tile::M5, Tile::M5]);
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);

    // No S3 visible: the shape is alive.
    let ctx = attack_ctx(&state, &config);
    assert_eq!(dead_shape_bonus(&ctx, &make_candidate(Tile::S2)), 0.0);

    // Three S3 visible: the shape is dead.
    state.all_discards[1] = tiles(&[Tile::S3, Tile::S3, Tile::S3]);
    let ctx = attack_ctx(&state, &config);
    assert!(dead_shape_bonus(&ctx, &make_candidate(Tile::S2)) > 0.0);
    assert!(dead_shape_bonus(&ctx, &make_candidate(Tile::S4)) > 0.0);
    // Pairs are exempt.
    assert_eq!(dead_shape_bonus(&ctx, &make_candidate(Tile::M5)), 0.0);
}

#[test]
fn test_dead_shape_bonus_ryanmen_both_waits_dead() {
    let mut state = CpuGameState::new();
    // S6S7 two-sided shape waiting on S5/S8.
    state.my_hand = tiles(&[Tile::S6, Tile::S7]);
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);

    let ctx = attack_ctx(&state, &config);
    assert_eq!(dead_shape_bonus(&ctx, &make_candidate(Tile::S6)), 0.0);

    // Four S5 and three S8 visible leave one wait: nearly dead.
    state.all_discards[1] = tiles(&[
        Tile::S5,
        Tile::S5,
        Tile::S5,
        Tile::S5,
        Tile::S8,
        Tile::S8,
        Tile::S8,
    ]);
    let ctx = attack_ctx(&state, &config);
    assert!(dead_shape_bonus(&ctx, &make_candidate(Tile::S6)) > 0.0);
}

#[test]
fn test_excess_pair_bonus() {
    let mut state = CpuGameState::new();
    // 3 pairs + 2 groups: standard 1-shanten vs seven pairs 2 - lean standard.
    state.my_hand = tiles(&[
        Tile::M5,
        Tile::M5,
        Tile::M9,
        Tile::M9,
        Tile::Z2,
        Tile::Z2,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S4,
        Tile::S5,
        Tile::S6,
        Tile::S1,
    ]);
    state.my_drawn = Some(Tile::new(Tile::S9));

    // Strong breaks pairs in order inside > terminal > honour (0).
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);
    let m5 = excess_pair_bonus(&ctx, &make_candidate(Tile::M5));
    let m9 = excess_pair_bonus(&ctx, &make_candidate(Tile::M9));
    let z2 = excess_pair_bonus(&ctx, &make_candidate(Tile::Z2));
    assert!(m5 > m9, "a simple-tile pair should be broken first");
    assert!(m9 > z2, "an honour pair should be retained");
    assert_eq!(z2, 0.0);

    // Non-pair tiles are exempt.
    assert_eq!(excess_pair_bonus(&ctx, &make_candidate(Tile::P4)), 0.0);
}

#[test]
fn test_excess_pair_bonus_inactive_when_seven_pairs_close() {
    let mut state = CpuGameState::new();
    // Five pairs: seven pairs is at least as close, so no break-up.
    state.my_hand = tiles(&[
        Tile::M5,
        Tile::M5,
        Tile::M9,
        Tile::M9,
        Tile::Z2,
        Tile::Z2,
        Tile::P2,
        Tile::P2,
        Tile::S8,
        Tile::S8,
        Tile::S1,
        Tile::M1,
        Tile::P9,
    ]);
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);
    assert_eq!(excess_pair_bonus(&ctx, &make_candidate(Tile::M5)), 0.0);
}

#[test]
fn test_excess_pair_bonus_requires_three_pairs() {
    let mut state = CpuGameState::new();
    // Two pairs are never broken up.
    state.my_hand = tiles(&[
        Tile::M5,
        Tile::M5,
        Tile::M9,
        Tile::M9,
        Tile::P4,
        Tile::P5,
        Tile::P6,
    ]);
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);
    assert_eq!(excess_pair_bonus(&ctx, &make_candidate(Tile::M5)), 0.0);
}

// --- Route selection: seven pairs / toitoi (#154 #155 #156 #157) ---

#[test]
fn test_preferred_form_normal_under_four_pairs() {
    // #154: three pairs never make seven pairs the main route.
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[
        Tile::Z1,
        Tile::Z1,
        Tile::Z2,
        Tile::Z2,
        Tile::P3,
        Tile::P3,
        Tile::M8,
        Tile::M9,
        Tile::S4,
        Tile::S5,
        Tile::M1,
        Tile::P9,
        Tile::S9,
    ]);
    assert_eq!(preferred_form(&state, true), Form::Normal);
}

#[test]
fn test_preferred_form_seven_pairs_with_stiff_pairs() {
    // #156: four stiff pairs (honours/terminals/isolated) lean seven pairs.
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[
        Tile::Z1,
        Tile::Z1,
        Tile::Z5,
        Tile::Z5,
        Tile::M9,
        Tile::M9,
        Tile::P1,
        Tile::P1,
        Tile::S4,
        Tile::S5,
        Tile::M2,
        Tile::P5,
        Tile::S9,
    ]);
    assert_eq!(preferred_form(&state, true), Form::SevenPairs);
}

#[test]
fn test_preferred_form_normal_with_flexible_pairs() {
    // #155: consecutive pairs (M334455) extend well as sequences - standard.
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[
        Tile::M3,
        Tile::M3,
        Tile::M4,
        Tile::M4,
        Tile::M5,
        Tile::M5,
        Tile::P6,
        Tile::P6,
        Tile::S2,
        Tile::S3,
        Tile::S7,
        Tile::S8,
        Tile::Z3,
    ]);
    assert_eq!(preferred_form(&state, true), Form::Normal);
}

#[test]
fn test_preferred_form_normal_with_melds() {
    // Any meld rules out seven pairs.
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[
        Tile::Z1,
        Tile::Z1,
        Tile::Z5,
        Tile::Z5,
        Tile::M9,
        Tile::M9,
        Tile::P1,
        Tile::P1,
        Tile::S4,
        Tile::S5,
    ]);
    state.player_melds[0] = vec![pon_meld(Tile::S9)];
    assert_eq!(preferred_form(&state, true), Form::Normal);
}

#[test]
fn test_is_stiff_pair() {
    let mut counts = [0u8; 34];
    counts[Tile::Z1 as usize] = 2; // honour pair
    counts[Tile::M9 as usize] = 2; // terminal pair
    counts[Tile::P5 as usize] = 2; // isolated inside pair
    counts[Tile::S5 as usize] = 2; // inside pair with neighbours
    counts[Tile::S6 as usize] = 1;

    assert!(is_stiff_pair(&counts, Tile::Z1));
    assert!(is_stiff_pair(&counts, Tile::M9));
    assert!(is_stiff_pair(&counts, Tile::P5));
    assert!(
        !is_stiff_pair(&counts, Tile::S5),
        "the adjacent S6 gives the pair room to develop"
    );
}

#[test]
fn test_route_lock_penalizes_off_route_discards() {
    // #154: even at three pairs (where seven pairs is closer) the route
    // is standard, and shape-breaking discards get penalized
    let mut state = CpuGameState::new();
    // Pairs Z1Z1 Z2Z2 P3P3 + shapes M8M9 S4S5 + floaters.
    state.my_hand = tiles(&[
        Tile::Z1,
        Tile::Z1,
        Tile::Z2,
        Tile::Z2,
        Tile::P3,
        Tile::P3,
        Tile::M8,
        Tile::M9,
        Tile::S4,
        Tile::S5,
        Tile::M1,
        Tile::P9,
        Tile::S9,
    ]);
    state.my_drawn = Some(Tile::new(Tile::M5));
    // #460: the rule of #154 is off by default.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::FewPairsStandard);
    let ctx = attack_ctx(&state, &config);

    // Breaking the M8M9 shape hurts the standard route: big penalty.
    let break_taatsu = route_lock_bonus(&ctx, &make_candidate(Tile::M8));
    // Discarding a floater loses nothing either way: no penalty.
    let cut_float = route_lock_bonus(&ctx, &make_candidate(Tile::M1));
    assert!(
        break_taatsu < cut_float,
        "breaking a taatsu ({break_taatsu}) should score below discarding a floating tile ({cut_float})"
    );
    assert_eq!(cut_float, 0.0);
}

#[test]
fn test_route_lock_follows_seven_pairs_route() {
    // On the seven-pairs route, pair-breaking discards (drifting towards
    // the standard form) are penalized. The base score already punishes
    // shanten loss, so this uses a hand with a standard-form backup where
    // the discard keeps the shanten and only the route lock differs.
    let mut state = CpuGameState::new();
    // Four stiff pairs + a group + a shape: both forms 2-shanten.
    state.my_hand = tiles(&[
        Tile::Z1,
        Tile::Z1,
        Tile::Z5,
        Tile::Z5,
        Tile::M9,
        Tile::M9,
        Tile::P1,
        Tile::P1,
        Tile::S4,
        Tile::S5,
        Tile::S6,
        Tile::S7,
        Tile::S8,
    ]);
    state.my_drawn = Some(Tile::new(Tile::M2));
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = attack_ctx(&state, &config);
    assert_eq!(preferred_form(&state, true), Form::SevenPairs);

    // Breaking a pair keeps the overall shanten (standard stays 2)
    // but drifts from seven pairs: penalty.
    let break_pair = route_lock_bonus(&ctx, &make_candidate(Tile::Z1));
    // A floater discard loses nothing either way.
    let cut_float = route_lock_bonus(&ctx, &make_candidate(Tile::M2));
    assert!(
        break_pair < cut_float,
        "breaking a pair ({break_pair}) should score below discarding a floating tile ({cut_float})"
    );
    assert_eq!(cut_float, 0.0);
}

// --- The rules that choose the route, one group each (#460) ---

/// A closed hand with a drawn tile.
fn drawn_hand(hand: &[u32], drawn: u32) -> CpuGameState {
    let mut state = CpuGameState::new();
    state.my_hand = tiles(hand);
    state.my_drawn = Some(Tile::new(drawn));
    state
}

/// Three pairs and two shapes: the standard form by #154.
fn few_pairs_hand() -> CpuGameState {
    drawn_hand(
        &[
            Tile::Z1,
            Tile::Z1,
            Tile::Z2,
            Tile::Z2,
            Tile::P3,
            Tile::P3,
            Tile::M8,
            Tile::M9,
            Tile::S4,
            Tile::S5,
            Tile::M1,
            Tile::P9,
            Tile::S9,
        ],
        Tile::M5,
    )
}

/// Four pairs that extend sideways: the standard form by #155.
fn composite_pairs_hand() -> CpuGameState {
    drawn_hand(
        &[
            Tile::M3,
            Tile::M3,
            Tile::M5,
            Tile::M5,
            Tile::P4,
            Tile::P4,
            Tile::P7,
            Tile::P7,
            Tile::S5,
            Tile::S6,
            Tile::S8,
            Tile::Z1,
            Tile::Z6,
        ],
        Tile::M9,
    )
}

/// Four stiff pairs: seven pairs by #156.
fn stiff_pairs_hand() -> CpuGameState {
    drawn_hand(
        &[
            Tile::Z1,
            Tile::Z1,
            Tile::Z5,
            Tile::Z5,
            Tile::M9,
            Tile::M9,
            Tile::P1,
            Tile::P1,
            Tile::S4,
            Tile::S5,
            Tile::S6,
            Tile::S7,
            Tile::S8,
        ],
        Tile::M2,
    )
}

/// Five pairs, seven pairs closer: seven pairs by #418.
fn many_pairs_hand() -> CpuGameState {
    let mut state = composite_pairs_hand();
    state.my_hand[9] = Tile::new(Tile::S5);
    state
}

/// `route_lock_bonus` for every tile in hand, the drawn tile included.
fn route_penalties(state: &CpuGameState, config: &CpuConfig) -> Vec<f64> {
    let ctx = attack_ctx(state, config);
    state
        .my_hand
        .iter()
        .chain(state.my_drawn.iter())
        .map(|t| route_lock_bonus(&ctx, &make_candidate(t.get())))
        .collect()
}

#[test]
fn test_route_rule_of_each_hand() {
    assert_eq!(
        preferred_route(&few_pairs_hand(), true),
        (Form::Normal, RouteRule::FewPairs)
    );
    assert_eq!(
        preferred_route(&composite_pairs_hand(), true),
        (Form::Normal, RouteRule::Composite)
    );
    assert_eq!(
        preferred_route(&stiff_pairs_hand(), true),
        (Form::SevenPairs, RouteRule::StiffPairs)
    );
    assert_eq!(
        preferred_route(&many_pairs_hand(), true),
        (Form::SevenPairs, RouteRule::ManyPairs)
    );
    let mut melded = stiff_pairs_hand();
    melded.my_hand.truncate(10);
    melded.player_melds[0] = vec![pon_meld(Tile::S9)];
    assert_eq!(
        preferred_route(&melded, true),
        (Form::Normal, RouteRule::Melded)
    );
}

#[test]
fn test_route_rule_group_switches_off_only_its_hands() {
    // #460: switching off the group of #154, #155 or #156 lifts the route
    // lock from the hands that rule decides, and from no others.
    let full = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::FewPairsStandard)
        .with_group(HeuristicGroup::CompositeStandard);
    let groups = [
        HeuristicGroup::FewPairsStandard,
        HeuristicGroup::CompositeStandard,
        HeuristicGroup::StiffSevenPairs,
    ];
    let hands = [few_pairs_hand(), composite_pairs_hand(), stiff_pairs_hand()];
    for (hand, &own) in hands.iter().zip(&groups) {
        let locked = route_penalties(hand, &full);
        assert!(locked.iter().any(|&p| p < 0.0), "{own:?} locks nothing");
        for &off in &groups {
            let penalties = route_penalties(hand, &full.clone().without_group(off));
            if off == own {
                assert!(penalties.iter().all(|&p| p == 0.0), "{own:?} still locks");
            } else {
                assert_eq!(penalties, locked, "switching off {off:?} changed {own:?}");
            }
        }
    }
}

#[test]
fn test_route_rule_group_is_recorded_only_when_it_costs() {
    // #410: a rule has a say in a discard only when its route penalizes
    // it. Breaking the M8M9 shape costs the standard form; M1 costs
    // nothing.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::FewPairsStandard);
    let state = few_pairs_hand();
    let ctx = attack_ctx(&state, &config);
    let bit = group_bit(HeuristicGroup::FewPairsStandard);
    for (tile, recorded) in [(Tile::M8, bit), (Tile::M1, 0)] {
        take_applied_groups();
        route_lock_bonus(&ctx, &make_candidate(tile));
        assert_eq!(take_applied_groups() & bit, recorded, "{tile}");
    }
}

#[test]
fn test_few_pairs_standard_is_off_by_default() {
    // #460: the CPU played better without #154's rule, so with three
    // pairs or fewer the default CPU discards by the overall shanten.
    let default = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    assert!(HeuristicGroup::OFF_BY_DEFAULT.contains(&HeuristicGroup::FewPairsStandard));
    assert!(!default.uses(HeuristicGroup::FewPairsStandard));
    assert!(default.uses(HeuristicGroup::RouteLock));
    let hand = few_pairs_hand();
    let penalties = route_penalties(&hand, &default);
    assert!(penalties.iter().all(|&p| p == 0.0), "{penalties:?}");
    let on = default.with_group(HeuristicGroup::FewPairsStandard);
    assert!(route_penalties(&hand, &on).iter().any(|&p| p < 0.0));
}

#[test]
fn test_composite_standard_is_off_by_default() {
    // #155: with four pairs that extend sideways, the rule kept to the
    // standard form and stepped back from seven pairs one step closer. The
    // CPU played better without it.
    let default = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    assert!(HeuristicGroup::OFF_BY_DEFAULT.contains(&HeuristicGroup::CompositeStandard));
    assert!(!default.uses(HeuristicGroup::CompositeStandard));
    assert!(default.uses(HeuristicGroup::StiffSevenPairs));
    let hand = composite_pairs_hand();
    let penalties = route_penalties(&hand, &default);
    assert!(penalties.iter().all(|&p| p == 0.0), "{penalties:?}");
    let on = default
        .clone()
        .with_group(HeuristicGroup::CompositeStandard);
    assert!(route_penalties(&hand, &on).iter().any(|&p| p < 0.0));

    // 12244m 7789p 336s South, drawing Green: seven pairs is one step
    // closer than the standard form. Draws are left: with none, the last
    // discard's safety outweighs the shanten. The rules that look further
    // ahead, off here, favour the closer seven pairs with either setting.
    let mut hand = drawn_hand(
        &[
            Tile::M2,
            Tile::M2,
            Tile::M4,
            Tile::M4,
            Tile::P7,
            Tile::P7,
            Tile::S3,
            Tile::S3,
            Tile::M1,
            Tile::P8,
            Tile::P9,
            Tile::S6,
            Tile::Z2,
        ],
        Tile::Z6,
    );
    hand.remaining_tiles = 69;
    hand.dora_indicators = vec![Tile::new(Tile::Z1)];
    let best = |config: &CpuConfig| {
        let candidates = evaluate_discards(&hand, config);
        let tile = crate::cpu::evaluator::select_best_discard(&candidates, config, true, &hand)
            .expect("a discard");
        candidates
            .iter()
            .find(|c| c.tile.get() == tile.get())
            .map(|c| (c.tile.get(), c.shanten.as_i32()))
    };
    let alone = |config: CpuConfig| {
        best(
            &config
                .without_group(HeuristicGroup::SecondAcceptance)
                .without_group(HeuristicGroup::PointsAhead),
        )
    };
    assert_eq!(best(&default), Some((Tile::Z6, 2)));
    assert_eq!(alone(default), Some((Tile::Z6, 2)));
    assert_eq!(alone(on), Some((Tile::M2, 3)));
}

#[test]
fn test_closer_seven_pairs_route_costs_nothing() {
    // #460: a seven-pairs route chosen because it is strictly closer
    // (#418) penalizes no discard, so it needs no group of its own.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let penalties = route_penalties(&many_pairs_hand(), &config);
    assert!(penalties.iter().all(|&p| p == 0.0), "{penalties:?}");
}

#[test]
fn test_toitoi_prospect_by_blocks() {
    // #157 (normal+): toitoi needs melds + pairs/triplets >= 4 blocks.
    let seat = Wind::East;
    let prev = Wind::East;

    // Three blocks (2 melds + 1 pair) plus floaters: no prospect.
    let hand = tiles(&[Tile::P1, Tile::P1, Tile::M2, Tile::S3, Tile::M6, Tile::P7]);
    let melds = vec![pon_meld(Tile::M9), pon_meld(Tile::S9)];
    assert!(!has_yaku_prospect(&hand, &melds, seat, prev, true));

    // Four blocks (2 melds + 2 pairs): toitoi prospect.
    let hand = tiles(&[Tile::P1, Tile::P1, Tile::S3, Tile::S3, Tile::M2, Tile::M6]);
    assert!(has_yaku_prospect(&hand, &melds, seat, prev, true));

    // Weak (legacy rule): prospect with two or fewer floaters.
    assert!(has_yaku_prospect(&hand, &melds, seat, prev, false));
}

// --- Smarter calling (#164 #165) ---

#[test]
fn test_tanyao_prospect_strict_conditions() {
    // #164 (normal+): kuitan prospect needs <=2 orphans and multiple
    // blocks inside the tanyao range.
    let seat = Wind::East;
    let prev = Wind::East;
    let melds = vec![chi_meld(Tile::S2)]; // S234, inside tiles only

    // Three orphans: prospect under the loose rule, none under strict.
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::P4,
        Tile::P5,
        Tile::S6,
        Tile::M9,
        Tile::P9,
        Tile::S9,
    ]);
    assert!(has_yaku_prospect(&hand, &melds, seat, prev, false));
    assert!(!has_yaku_prospect(&hand, &melds, seat, prev, true));

    // Two orphans + two tanyao-range blocks (M2M3, P4P5): prospect even strict.
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::P4,
        Tile::P5,
        Tile::S6,
        Tile::M9,
        Tile::P9,
    ]);
    assert!(has_yaku_prospect(&hand, &melds, seat, prev, true));

    // No orphans but scattered tanyao range (<=1 block): no prospect.
    let hand = tiles(&[Tile::M2, Tile::M5, Tile::P5, Tile::S8]);
    assert!(!has_yaku_prospect(&hand, &melds, seat, prev, true));
}

#[test]
fn test_cheap_distant_call_detection() {
    // #165: 2+ shanten, no value element, non-dealer: cheap and distant.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    let melds = vec![chi_meld(Tile::S2)];
    // Scattered three-suit hand above 2-shanten, no dora or value honours.
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::P4,
        Tile::P5,
        Tile::S6,
        Tile::S7,
        Tile::M6,
        Tile::P8,
        Tile::S4,
        Tile::M7,
    ]);
    assert!(is_cheap_distant_call(
        &state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));

    // The dealer is exempt.
    let mut dealer_state = CpuGameState::new();
    dealer_state.my_seat_wind = Wind::East;
    assert!(!is_cheap_distant_call(
        &dealer_state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));

    // Dora counts as a value element.
    let mut dora_state = CpuGameState::new();
    dora_state.my_seat_wind = Wind::South;
    dora_state.dora_indicators = vec![Tile::new(Tile::M1)]; // dora M2 is in hand
    assert!(!is_cheap_distant_call(
        &dora_state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));

    // A value-honour pair counts as a value element.
    let hand_with_yakuhai = tiles(&[
        Tile::Z5,
        Tile::Z5,
        Tile::M2,
        Tile::M3,
        Tile::P4,
        Tile::P5,
        Tile::S6,
        Tile::S7,
        Tile::M6,
        Tile::P8,
    ]);
    assert!(!is_cheap_distant_call(
        &state,
        &hand_with_yakuhai,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));
}

#[test]
fn test_cheap_distant_call_requires_two_shanten() {
    // A call reaching 1-shanten or better is not distant.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    let melds = vec![chi_meld(Tile::S2)];
    // 2 groups + pair + shape: about 1-shanten after the chii.
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S6,
        Tile::S6,
        Tile::M6,
        Tile::M7,
    ]);
    assert!(!is_cheap_distant_call(
        &state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));
}

// --- Thirteen Orphans route (#158 #159 #160 #161) ---

#[test]
fn test_ten_orphan_kinds_gives_up_on_fewer() {
    // Whether `config` is on the Thirteen Orphans route with `kinds` of them
    // and `behind` points less than the leader.
    let chases = |config: &CpuConfig, kinds: usize, behind: i32| {
        let mut state = CpuGameState::new();
        state.my_hand = orphan_hand(kinds);
        state.my_drawn = Some(Tile::new(Tile::M4));
        state.scores = [25000 - behind, 25000, 25000, 25000];
        let route = locked_route(&attack_ctx(&state, config));
        route.and_then(|(route, _)| route) == Some(Form::ThirteenOrphans)
    };
    let config = |level, personality| CpuConfig::new(level, personality);
    let strong = config(CpuLevel::Strong, CpuPersonality::Balanced);
    let without = strong.clone().without_group(HeuristicGroup::TenOrphanKinds);
    let normal = config(CpuLevel::Normal, CpuPersonality::Balanced);
    let high_value = config(CpuLevel::Strong, CpuPersonality::HighValue);
    for behind in [0, 20000] {
        assert!(!chases(&strong, 8, behind));
        assert!(!chases(&strong, 9, behind));
        assert!(chases(&strong, 10, behind));
        // The looser rule of the other levels goes for it from eight.
        assert!(chases(&without, 8, behind));
        assert!(chases(&normal, 8, behind));
        // A high-value CPU takes the chance from nine.
        assert!(!chases(&high_value, 8, behind));
        assert!(chases(&high_value, 9, behind));
    }
}

/// Builds a 13-tile hand with n orphan kinds padded with inside tiles.
fn orphan_hand(kinds: usize) -> Vec<Tile> {
    let fillers = [Tile::M4, Tile::M5, Tile::P5, Tile::S5, Tile::S6, Tile::P3];
    let mut hand: Vec<Tile> = ORPHAN_TYPES
        .iter()
        .take(kinds)
        .map(|&t| Tile::new(t))
        .collect();
    hand.extend(fillers.iter().take(13 - kinds).map(|&t| Tile::new(t)));
    hand
}

#[test]
fn test_preferred_form_kokushi_with_ten_kinds() {
    // #160: 10+ orphan kinds make Thirteen Orphans the main route.
    let mut state = CpuGameState::new();
    state.my_hand = orphan_hand(10);
    assert_eq!(preferred_form(&state, true), Form::ThirteenOrphans);
}

#[test]
fn test_preferred_form_kokushi_nine_kinds_when_closer() {
    // #158: 9 kinds qualify when clearly closer than the other forms.
    let mut state = CpuGameState::new();
    state.my_hand = orphan_hand(9);
    assert_eq!(preferred_form(&state, true), Form::ThirteenOrphans);
}

#[test]
fn test_preferred_form_normal_with_seven_kinds_and_decent_hand() {
    // #158: 7 kinds do not qualify while the normal hand has prospects.
    let mut state = CpuGameState::new();
    let mut hand: Vec<Tile> = ORPHAN_TYPES.iter().take(7).map(|&t| Tile::new(t)).collect();
    hand.extend(tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
    ]));
    state.my_hand = hand;
    assert_eq!(preferred_form(&state, true), Form::Normal);
}

#[test]
fn test_kokushi_route_abandoned_when_missing_type_dead() {
    // #161: a missing requirement with 4 visible makes the form impossible.
    let mut state = CpuGameState::new();
    state.my_hand = orphan_hand(10); // holds no Z5/Z6/Z7
    state.all_discards[1] = vec![Tile::new(Tile::Z5); 4];
    assert_eq!(preferred_form(&state, true), Form::Normal);
}

#[test]
fn test_kokushi_route_abandoned_when_needed_tiles_thin_late() {
    // #161: from mid-game, two missing kinds with <=1 copy left abandon it.
    let mut state = CpuGameState::new();
    state.my_hand = orphan_hand(10);
    state.all_discards[1] = vec![
        Tile::new(Tile::Z5),
        Tile::new(Tile::Z5),
        Tile::new(Tile::Z5),
        Tile::new(Tile::Z6),
        Tile::new(Tile::Z6),
    ];
    state.all_discards[2] = vec![Tile::new(Tile::Z6)];

    // Turn 1 is too early to abandon.
    assert_eq!(preferred_form(&state, true), Form::ThirteenOrphans);

    // From turn 7 the chase is abandoned.
    state.all_discards[0] = vec![Tile::new(Tile::P5); 6];
    assert_eq!(preferred_form(&state, true), Form::Normal);
}

#[test]
fn test_is_far_behind() {
    // 16000+ points behind the leader.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::East;
    state.scores = [8000, 42000, 25000, 25000];
    assert!(is_far_behind(&state));

    // Flat scores.
    state.scores = [25000; 4];
    assert!(!is_far_behind(&state));

    // A close last place does not qualify.
    state.scores = [20000, 26000, 27000, 27000];
    assert!(!is_far_behind(&state));

    // Last place, 8000+ behind.
    state.scores = [17000, 27000, 28000, 28000];
    assert!(is_far_behind(&state));

    // The same standing with three players: the dummy seat's zero must not
    // take last place away (#421).
    state.three_player = true;
    state.scores = [33000, 45000, 37000, 0];
    assert!(is_far_behind(&state));

    // Second of three, 12000 behind.
    state.scores = [33000, 45000, 32000, 0];
    assert!(!is_far_behind(&state));
}

#[test]
fn test_preferred_form_kokushi_seven_kinds_when_far_behind() {
    // #159: when far behind, chase from 7 kinds even if slightly farther.
    // Compare identical hands with only the score situation changed.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::East;
    let mut hand: Vec<Tile> = ORPHAN_TYPES.iter().take(7).map(|&t| Tile::new(t)).collect();
    hand.extend(tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::S5,
    ]));
    state.my_hand = hand;

    // Flat scores: no chase (the orphans are farther than standard).
    state.scores = [25000; 4];
    assert_ne!(preferred_form(&state, true), Form::ThirteenOrphans);

    // A distant last place chases.
    state.scores = [5000, 45000, 25000, 25000];
    assert_eq!(preferred_form(&state, true), Form::ThirteenOrphans);
}

// --- Push/fold (#178) and mawashi (#179) ---

#[test]
fn test_judge_push_folds_cheap_bad_shape_tenpai() {
    // #178: a bad-shape cheap tenpai folds against a threat.
    let mut state = riichi_state(&CHEAP_KANCHAN_TENPAI, Tile::Z4);
    state.my_seat_wind = Wind::South; // avoid the dealer exemption
    state.player_riichi[2] = true;
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Fold);

    // The weak level is exempt.
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Neutral);
}

#[test]
fn test_cheap_tenpai_push_keeps_the_hand_against_one_riichi() {
    let mut state = riichi_state(&CHEAP_KANCHAN_TENPAI, Tile::Z4);
    state.my_seat_wind = Wind::South; // avoid the dealer exemption
    state.player_riichi[2] = true;
    state.riichi_sticks = 1;
    // One riichi, with an opponent with three melds as the second threat.
    let judge = |config: &CpuConfig, threats: usize| {
        let ctx = CallContext {
            state: &state,
            config,
        };
        judge_push(&ctx, threats)
    };
    for personality in [
        CpuPersonality::Balanced,
        CpuPersonality::Speedy,
        CpuPersonality::HighValue,
    ] {
        let strong = CpuConfig::new(CpuLevel::Strong, personality);
        assert_eq!(judge(&strong, 1), PushJudgement::Neutral, "{personality:?}");
        assert_eq!(judge(&strong, 2), PushJudgement::Fold, "{personality:?}");
        let without = strong.without_group(HeuristicGroup::CheapTenpaiPush);
        assert_eq!(judge(&without, 1), PushJudgement::Fold, "{personality:?}");
    }
    // A defensive CPU folds it all the same.
    let defensive = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Defensive);
    assert_eq!(judge(&defensive, 1), PushJudgement::Fold);

    // Nothing is left to keep once every 7m is gone.
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let folds = |state: &CpuGameState| {
        let ctx = CallContext {
            state,
            config: &strong,
        };
        judge_push(&ctx, 1) == PushJudgement::Fold
    };
    let mut dead = state.clone();
    dead.all_discards[3] = vec![Tile::new(Tile::M7); 4];
    assert!(folds(&dead));

    // Review of #475: without a riichi, the threat is an opponent's melds.
    let mut melded = state.clone();
    melded.player_riichi[2] = false;
    melded.riichi_sticks = 0;
    assert!(folds(&melded));
    assert!(!folds(&state));
}

#[test]
fn test_judge_push_pushes_good_shape_tenpai() {
    // #178: a good-shape tenpai pushes one riichi even when cheap.
    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    state.my_seat_wind = Wind::South;
    state.player_riichi[2] = true;
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Push);
}

#[test]
fn test_judge_push_pushes_high_value_against_multiple_threats() {
    // #178: a mangan-class good shape pushes even two riichi.
    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    state.my_seat_wind = Wind::South;
    state.dora_indicators = vec![Tile::new(Tile::S7), Tile::new(Tile::M3)]; // three dora
    state.player_riichi[2] = true;
    state.player_riichi[3] = true;
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 2), PushJudgement::Push);
}

#[test]
fn test_judge_push_dealer_pushes_good_shape() {
    // #178: the dealer pushes a good shape even against two riichi.
    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    state.my_seat_wind = Wind::East;
    state.player_riichi[2] = true;
    state.player_riichi[3] = true;
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 2), PushJudgement::Push);
}

#[test]
fn test_judge_push_two_shanten_with_value() {
    // #178: a mangan-class 2-shanten pushes a single threat.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.my_hand = tiles(&[
        Tile::M3,
        Tile::M4,
        Tile::M5,
        Tile::M5,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S6,
        Tile::S7,
        Tile::S2,
        Tile::S2,
        Tile::Z3,
        Tile::Z4,
    ]);
    state.dora_indicators = vec![Tile::new(Tile::M4), Tile::new(Tile::M4)]; // M5 double dora
    state.player_riichi[2] = true;
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Push);

    // A cheap dora-less 2-shanten defers to the legacy retreat judgement.
    state.dora_indicators = vec![];
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Neutral);
}

#[test]
fn test_judge_push_neutral_without_threats() {
    let state = riichi_state(&CHEAP_KANCHAN_TENPAI, Tile::Z4);
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 0), PushJudgement::Neutral);
}

#[test]
fn test_mawashi_reduces_safety_weight_when_close() {
    // #179: Strong lowers the safety weight when folding at tenpai.
    let mut candidate = make_candidate(Tile::M5);
    candidate.safety = 1.0;

    // A tenpai hand with plenty of wall left.
    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    state.remaining_tiles = 40;

    // Strong at tenpai: weight 150 (mawashi).
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let defending = DiscardContext {
        state: &state,
        config: &config,
        attacking: false,
    };
    assert_eq!(defense_safety_bonus(&defending, &candidate), 150.0);

    // Normal always folds fully (weight 300).
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let defending = DiscardContext {
        state: &state,
        config: &config,
        attacking: false,
    };
    assert_eq!(defense_safety_bonus(&defending, &candidate), 300.0);
}

#[test]
fn test_a_fold_short_of_tenpai_weighs_safety_more() {
    let mut candidate = make_candidate(Tile::M5);
    candidate.safety = 1.0;
    let weight = |state: &CpuGameState, config: &CpuConfig| {
        let defending = DiscardContext {
            state,
            config,
            attacking: false,
        };
        defense_safety_bonus(&defending, &candidate)
    };
    let one_step = one_shanten_state(&WIDE_ONE_SHANTEN, Wind::West);
    let mut far = one_step.clone();
    far.my_hand = tiles(&[
        Tile::M1,
        Tile::M4,
        Tile::M7,
        Tile::P2,
        Tile::P5,
        Tile::P8,
        Tile::S3,
        Tile::S6,
        Tile::S9,
        Tile::Z1,
        Tile::Z2,
        Tile::Z3,
        Tile::Z4,
    ]);

    for level in [CpuLevel::Normal, CpuLevel::Strong] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        let rough = config.clone().without_group(HeuristicGroup::DealInRates);
        assert_eq!(weight(&one_step, &rough), 400.0, "{level:?}");
        assert_eq!(weight(&far, &rough), 400.0, "{level:?}");
        // The strong level's deal-in rates need a larger weight.
        let own = if level == CpuLevel::Strong {
            2000.0
        } else {
            400.0
        };
        assert_eq!(weight(&one_step, &config), own, "{level:?}");
        assert_eq!(weight(&far, &config), own, "{level:?}");
    }
    let weak = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    assert_eq!(weight(&one_step, &weak), 300.0);

    // Without the group, Strong plays mawashi one step from tenpai too.
    let without = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::FirmFold);
    assert_eq!(weight(&one_step, &without), 150.0);
    assert_eq!(weight(&far, &without), 300.0);

    // Against melds alone nothing changes (PR #470 review).
    let mut quiet = one_step.clone();
    quiet.player_riichi = [false; 4];
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let normal = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    assert_eq!(weight(&quiet, &strong), 150.0);
    assert_eq!(weight(&quiet, &normal), 300.0);

    // Near the exhaustive draw, a formal tenpai is still worth chasing
    // (#184).
    let mut late = one_step.clone();
    late.remaining_tiles = 6;
    assert_eq!(weight(&late, &normal), 150.0);
}

#[test]
fn test_keishiki_tenpai_weights_at_endgame() {
    // #184/#185: near the draw, tenpai/1-shanten chases formal tenpai.
    let mut candidate = make_candidate(Tile::M5);
    candidate.safety = 1.0;

    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    state.my_seat_wind = Wind::South;
    state.scores = [26000, 25000, 25000, 24000]; // we (South) are second
    state.remaining_tiles = 6;
    state.round_number = 1;
    state.total_rounds = 4;

    // #184 (normal+): near the draw, weight 150.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let defending = DiscardContext {
        state: &state,
        config: &config,
        attacking: false,
    };
    assert_eq!(defense_safety_bonus(&defending, &candidate), 150.0);

    // #185 (strong): final hand, not leading: weight 120.
    state.round_number = 3;
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let defending = DiscardContext {
        state: &state,
        config: &config,
        attacking: false,
    };
    assert_eq!(defense_safety_bonus(&defending, &candidate), 120.0);

    // #185: the dealer also values keeping tenpai.
    let mut dealer_state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    dealer_state.my_seat_wind = Wind::East;
    dealer_state.remaining_tiles = 6;
    let defending = DiscardContext {
        state: &dealer_state,
        config: &config,
        attacking: false,
    };
    assert_eq!(defense_safety_bonus(&defending, &candidate), 120.0);
}

// --- Endgame and score situation (#183-#191) ---

fn candidate_from(hand: &[u32], tile: u32, safety: f64) -> DiscardCandidate {
    let hand = Hand::new(tiles(hand), None);
    DiscardCandidate {
        tile: Tile::new(tile),
        shanten: calc_shanten_number(&hand),
        acceptance_count: 0,
        estimated_value: 0.0,
        safety,
    }
}

/// 13 tiles left after the discard: tenpai on M3/M6.
const TENPAI_AFTER: [u32; 13] = [
    Tile::M1,
    Tile::M2,
    Tile::M3,
    Tile::P4,
    Tile::P5,
    Tile::P6,
    Tile::S7,
    Tile::S8,
    Tile::S9,
    Tile::Z1,
    Tile::Z1,
    Tile::M4,
    Tile::M5,
];

/// 13 tiles left after the discard: one step from tenpai.
const ONE_SHANTEN_AFTER: [u32; 13] = [
    Tile::M1,
    Tile::M2,
    Tile::M3,
    Tile::P4,
    Tile::P5,
    Tile::P6,
    Tile::S7,
    Tile::S8,
    Tile::S9,
    Tile::Z1,
    Tile::Z2,
    Tile::M4,
    Tile::M5,
];

/// Base shanten term of `select_best_discard` plus the last-discard bonus.
fn last_discard_score(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    -f64::from(c.shanten.as_i32()) * 100.0 + last_discard_safety_bonus(ctx, c)
}

#[test]
fn test_last_discard_needs_no_draw_left() {
    // #407: the bonus applies from the CPU's last discard, not only to
    // whoever draws the last tile; with or without a threat.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let candidate = candidate_from(&ONE_SHANTEN_AFTER, Tile::M9, 1.0);
    let mut state = CpuGameState::new();
    let bonus =
        |state: &CpuGameState| last_discard_safety_bonus(&attack_ctx(state, &config), &candidate);

    state.remaining_tiles = 4; // one more draw to come
    assert_eq!(bonus(&state), 0.0);
    for remaining in 0..=3 {
        state.remaining_tiles = remaining;
        assert!(bonus(&state) > 0.0, "{remaining} left");
    }

    state.three_player = true;
    state.remaining_tiles = 3;
    assert_eq!(bonus(&state), 0.0);
    state.remaining_tiles = 2;
    assert!(bonus(&state) > 0.0);

    // A riichi hand has no choice.
    state.is_riichi = true;
    assert_eq!(bonus(&state), 0.0);
}

#[test]
fn test_last_discard_weighs_tenpai_against_safety() {
    // #407: shape is worthless on the last discard; keeping tenpai still
    // pays, but not for an off-suji inside tile against a genbutsu.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut state = CpuGameState::new();
    state.remaining_tiles = 2;
    let ctx = attack_ctx(&state, &config);
    let score = |hand: &[u32], safety: f64| {
        last_discard_score(&ctx, &candidate_from(hand, Tile::M9, safety))
    };

    // Any non-tenpai shape scores the same at equal safety.
    let mut far = ONE_SHANTEN_AFTER;
    far[11] = Tile::S1;
    assert_eq!(score(&ONE_SHANTEN_AFTER, 0.5), score(&far, 0.5));

    // A safer tile beats a slightly safer shape...
    assert!(score(&ONE_SHANTEN_AFTER, 1.0) > score(&ONE_SHANTEN_AFTER, 0.75));
    // ...tenpai with a suji tile beats folding with a genbutsu...
    assert!(score(&TENPAI_AFTER, 0.75) > score(&ONE_SHANTEN_AFTER, 1.0));
    // ...but not tenpai with an off-suji inside tile.
    assert!(score(&TENPAI_AFTER, 0.15) < score(&ONE_SHANTEN_AFTER, 1.0));
}

#[test]
fn test_last_tenpai_is_worth_a_dangerous_discard() {
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let without = strong.clone().without_group(HeuristicGroup::LastTenpai);
    let mut state = CpuGameState::new();
    state.remaining_tiles = 2;
    // Whether the CPU keeps tenpai with a tile of that safety rather than
    // break it with a genbutsu.
    let keeps = |config: &CpuConfig, safety: f64| {
        let ctx = attack_ctx(&state, config);
        last_discard_score(&ctx, &candidate_from(&TENPAI_AFTER, Tile::M9, safety))
            > last_discard_score(&ctx, &candidate_from(&ONE_SHANTEN_AFTER, Tile::M9, 1.0))
    };
    assert!(keeps(&strong, 0.15));
    assert!(!keeps(&without, 0.15));
    // A defensive CPU breaks it all the same.
    let defensive = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Defensive);
    assert!(!keeps(&defensive, 0.15));
    // A chance to deal in of a quarter is still worth it, of 30% is not.
    let safety = |rate: f64| 1.0 - rate * defense::RISK_PER_RATE;
    assert!(keeps(&strong, safety(0.25)));
    assert!(!keeps(&strong, safety(0.30)));
}

#[test]
fn test_cheap_call_allowed_when_final_round_speed_matters() {
    // #187: in the final hand a cheap win that climbs a place lifts
    // the suppression.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.scores = [25000, 24000, 26000, 25000]; // we (South) are third by 2000
    state.round_number = 3;
    state.total_rounds = 4;
    let melds = vec![chi_meld(Tile::S2)];
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::P4,
        Tile::P5,
        Tile::S6,
        Tile::S7,
        Tile::M6,
        Tile::P8,
        Tile::S4,
        Tile::M7,
    ]);
    // Normally cheap-and-distant, but the final-hand margin allows it.
    assert!(!is_cheap_distant_call(
        &state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));

    // Outside the final hand it is suppressed.
    state.round_number = 1;
    assert!(is_cheap_distant_call(
        &state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));
}

#[test]
fn test_cheap_call_suppressed_when_mangan_needed() {
    // #187: needing a mangan-class win, even a close (1-shanten) cheap
    // call is suppressed.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.scores = [25000, 15000, 35000, 25000]; // we (South) trail the leader by 20000
    state.round_number = 3;
    state.total_rounds = 4;
    let melds = vec![chi_meld(Tile::S2)];
    // About 1-shanten after the chii (2 groups + pair + shape).
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S6,
        Tile::S6,
        Tile::M6,
        Tile::M7,
    ]);
    assert!(is_cheap_distant_call(
        &state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));

    // With flat scores a 1-shanten call is not suppressed.
    state.round_number = 1;
    assert!(!is_cheap_distant_call(
        &state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));
}

#[test]
fn test_cheap_call_allowed_with_large_stakes() {
    // #191 (strong): big stakes allow cheap calls.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.riichi_sticks = 2; // 2000 points on the table
    let melds = vec![chi_meld(Tile::S2)];
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::P4,
        Tile::P5,
        Tile::S6,
        Tile::S7,
        Tile::M6,
        Tile::P8,
        Tile::S4,
        Tile::M7,
    ]);
    // Strong considers the stakes: allowed.
    assert!(!is_cheap_distant_call(
        &state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
    ));
    // Normal ignores them: still suppressed.
    assert!(is_cheap_distant_call(
        &state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));
}

#[test]
fn test_judge_push_top_in_second_half_folds() {
    // #188: a second-half leader folds even a cheap good-shape tenpai.
    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    state.my_seat_wind = Wind::South;
    state.scores = [25000, 40000, 20000, 15000]; // we (South) lead by far
    state.round_number = 3;
    state.total_rounds = 4;
    state.player_riichi[2] = true;
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Fold);

    // Only a mangan-class good shape pushes.
    state.dora_indicators = vec![Tile::new(Tile::S7), Tile::new(Tile::M3)]; // three dora
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Push);

    // First half keeps the normal judgement (good shape + one threat: push).
    let mut early = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    early.my_seat_wind = Wind::South;
    early.scores = [25000, 40000, 20000, 15000];
    early.round_number = 0;
    early.total_rounds = 4;
    early.player_riichi[2] = true;
    let ctx = CallContext {
        state: &early,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Push);
}

#[test]
fn test_judge_push_far_behind_lowers_value_threshold() {
    // #189: far behind, the 2-shanten push bar drops.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.my_hand = tiles(&[
        Tile::M3,
        Tile::M4,
        Tile::M5,
        Tile::M5,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S6,
        Tile::S7,
        Tile::S2,
        Tile::S2,
        Tile::Z3,
        Tile::Z4,
    ]);
    state.dora_indicators = vec![Tile::new(Tile::M4)]; // two M5 dora, ~4.0 value
    state.player_riichi[2] = true;
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);

    // Flat scores: below the 6.0 bar, Neutral.
    state.scores = [25000; 4];
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Neutral);

    // Distant last place: the bar drops and it pushes.
    state.scores = [42000, 8000, 25000, 25000];
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Push);
}

#[test]
fn test_judge_push_dealer_keeps_pushing_cheap_tenpai() {
    // #190: the dealer's bad-shape cheap tenpai defers against one threat.
    let mut state = riichi_state(&CHEAP_KANCHAN_TENPAI, Tile::Z4);
    state.my_seat_wind = Wind::East;
    state.player_riichi[2] = true;
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    // Non-dealer folds; the dealer is Neutral (legacy pushes).
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Neutral);
}

#[test]
fn test_judge_push_stakes_keep_cheap_tenpai_alive() {
    // #191 (strong): big stakes remove the fold recommendation.
    let mut state = riichi_state(&CHEAP_KANCHAN_TENPAI, Tile::Z4);
    state.my_seat_wind = Wind::South;
    state.riichi_sticks = 2;
    state.player_riichi[2] = true;

    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Neutral);

    // Normal ignores the stakes: Fold.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_push(&ctx, 1), PushJudgement::Fold);
}

#[test]
fn test_judge_riichi_far_behind_declares_over_damaten() {
    // #189: far behind, even a locked mangan declares instead of damaten.
    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    state.my_seat_wind = Wind::South;
    state.dora_indicators = vec![Tile::new(Tile::S7), Tile::new(Tile::M3)]; // three dora
    state.scores = [42000, 8000, 25000, 25000]; // we (South) are a distant last
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_riichi(&ctx, None), RiichiJudgement::Declare);
}

// --- Riichi vs damaten (#168-#171) ---

/// Builds a judgement state: a tenpai 13 tiles plus a floater to tsumogiri.
fn riichi_state(hand: &[u32], drawn: u32) -> CpuGameState {
    let mut state = CpuGameState::new();
    state.my_hand = tiles(hand);
    state.my_drawn = Some(Tile::new(drawn));
    state.remaining_tiles = 40; // mid-hand: draws left after riichi (#419)
    state
}

/// Yakuless tenpai: closed wait on M8, no pinfu or tanyao.
const NO_YAKU_TENPAI: [u32; 13] = [
    Tile::M2,
    Tile::M3,
    Tile::M4,
    Tile::P4,
    Tile::P5,
    Tile::P6,
    Tile::S4,
    Tile::S5,
    Tile::S6,
    Tile::M7,
    Tile::M9,
    Tile::Z3,
    Tile::Z3,
];

/// Two-sided tenpai with tanyao + pinfu locked (waiting M3/M6).
const GOOD_SHAPE_TENPAI: [u32; 13] = [
    Tile::P2,
    Tile::P3,
    Tile::P4,
    Tile::P5,
    Tile::P6,
    Tile::P7,
    Tile::S3,
    Tile::S4,
    Tile::S5,
    Tile::S8,
    Tile::S8,
    Tile::M4,
    Tile::M5,
];

/// Tanyao-only closed-wait tenpai (waiting M7).
const CHEAP_KANCHAN_TENPAI: [u32; 13] = [
    Tile::M2,
    Tile::M3,
    Tile::M4,
    Tile::P4,
    Tile::P5,
    Tile::P6,
    Tile::S4,
    Tile::S5,
    Tile::S6,
    Tile::M6,
    Tile::M8,
    Tile::S2,
    Tile::S2,
];

#[test]
fn test_judge_riichi_declares_with_no_yaku() {
    // #168: a yakuless tenpai cannot win without riichi: declare.
    let state = riichi_state(&NO_YAKU_TENPAI, Tile::Z4);
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_riichi(&ctx, None), RiichiJudgement::Declare);
}

#[test]
fn test_riichi_worth_weighs_chance_and_points() {
    let state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    let with_safety = |state: &CpuGameState, hand: &[u32], safety| {
        let visible = state.visible_tile_counts();
        let discard = Tile::new(Tile::Z3);
        riichi_worth(state, &tiles(hand), &[], &visible, discard, safety)
    };
    let worth = |state: &CpuGameState, hand: &[u32]| with_safety(state, hand, 1.0);
    // A two-sided wait beats a closed one, and dora are worth having.
    let plain = worth(&state, &GOOD_SHAPE_TENPAI);
    assert!(plain > worth(&state, &CHEAP_KANCHAN_TENPAI));
    let mut dora = state.clone();
    dora.dora_indicators = tiles(&[Tile::S7]);
    assert!(worth(&dora, &GOOD_SHAPE_TENPAI) > plain);

    // Fewer draws, another riichi and a wait of our own river cost chances.
    let mut late = state.clone();
    late.remaining_tiles = 12;
    let mut chased = state.clone();
    chased.player_riichi[2] = true;
    let mut furiten = state.clone();
    let me = CpuGameState::wind_to_index(state.my_seat_wind);
    furiten.all_discards[me] = tiles(&[Tile::M6]);
    for worse in [&late, &chased, &furiten] {
        assert!(worth(worse, &GOOD_SHAPE_TENPAI) < plain);
    }

    // A dangerous discard counts, but does not outweigh a far better wait.
    let dangerous = with_safety(&state, &GOOD_SHAPE_TENPAI, 0.0);
    assert!(dangerous < plain && dangerous > worth(&state, &CHEAP_KANCHAN_TENPAI));
}

/// South holds 1114455m222p333s and draws 6m, with 9s in its river and one 5m
/// in `river`. Discarding 6m waits for 4m and 5m: four concealed triplets by
/// self-draw, a mangan by ron.
fn concealed_triplets_state(river: usize, remaining_tiles: usize) -> CpuGameState {
    let mut state = riichi_state(
        &[
            Tile::M1,
            Tile::M1,
            Tile::M1,
            Tile::M4,
            Tile::M4,
            Tile::M5,
            Tile::M5,
            Tile::P2,
            Tile::P2,
            Tile::P2,
            Tile::S3,
            Tile::S3,
            Tile::S3,
        ],
        Tile::M6,
    );
    state.my_seat_wind = Wind::South;
    state.remaining_tiles = remaining_tiles;
    state.all_discards[1] = tiles(&[Tile::S9]);
    state.all_discards[river].push(Tile::new(Tile::M5));
    state
}

#[test]
fn test_losing_the_ron_never_makes_a_riichi_worth_more() {
    // PR #474 review: a wait that could ron was priced as if every win were a
    // ron, so the same wait gained the points of four concealed triplets by
    // being furiten.
    let worth = |state: &CpuGameState, discard: u32| {
        let mut hand = state.my_hand.clone();
        hand.push(Tile::new(Tile::M6));
        let position = hand.iter().position(|tile| tile.get() == discard);
        hand.remove(position.expect("a tile of the hand"));
        let visible = state.visible_tile_counts();
        riichi_worth(state, &hand, &[], &visible, Tile::new(discard), 1.0)
    };
    for remaining_tiles in 4..=69 {
        let north = concealed_triplets_state(3, remaining_tiles);
        let own = concealed_triplets_state(1, remaining_tiles);
        assert_eq!(north.visible_tile_counts(), own.visible_tile_counts());
        for discard in [Tile::M5, Tile::M6] {
            let (ron, furiten) = (worth(&north, discard), worth(&own, discard));
            assert!(
                ron >= furiten,
                "{remaining_tiles} left, {discard}: {ron} with a ron, {furiten} without"
            );
        }
        // The self-draw is worth waiting for either way.
        assert!(worth(&north, Tile::M6) > worth(&north, Tile::M5));
    }
}

#[test]
fn test_judge_riichi_damaten_with_mangan() {
    // #170: damaten mangan on every wait (tanyao+pinfu+3 dora): damaten.
    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    // Dora: two S8 (indicator S7) + one M4 (indicator M3) = 3.
    state.dora_indicators = vec![Tile::new(Tile::S7), Tile::new(Tile::M3)];

    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_riichi(&ctx, None), RiichiJudgement::Damaten);

    // Weak skips #170 and declares as an uncontested good shape (#169).
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_riichi(&ctx, None), RiichiJudgement::Declare);
}

// --- Damaten by score tier (#399) ---

/// A non-yakuman damaten ron of `han` and `fu`.
fn ron_estimate(han: u32, fu: u32) -> WinEstimate {
    WinEstimate {
        han,
        fu,
        yakuman: None,
    }
}

#[test]
fn test_riichi_adds_no_tier_follows_the_issue_table() {
    // #399: each row of the issue's table, under the default rules
    // (mangan rounding up and counted yakuman on).
    let state = CpuGameState::new();
    let rows = [
        (4, 30, true),   // mangan by rounding up -> 5 han mangan: damaten
        (4, 40, true),   // mangan -> mangan
        (3, 60, true),   // mangan by rounding up -> 4 han mangan
        (5, 30, false),  // mangan -> haneman
        (6, 30, true),   // haneman -> haneman
        (7, 30, false),  // haneman -> baiman
        (8, 30, true),   // baiman -> baiman
        (9, 30, true),   // baiman -> baiman
        (10, 30, false), // baiman -> sanbaiman
        (11, 30, true),  // sanbaiman -> sanbaiman
        (12, 30, false), // sanbaiman -> counted yakuman
        (3, 50, false),  // below mangan: the rule does not apply
        (2, 30, false),
    ];
    for (han, fu, expected) in rows {
        assert_eq!(
            riichi_adds_no_tier(&state, &ron_estimate(han, fu)),
            expected,
            "{han} han {fu} fu"
        );
    }

    let yakuman = WinEstimate {
        han: 13,
        fu: 40,
        yakuman: Some(YakumanPayments {
            ron: 32000,
            tsumo_double: 16000,
            tsumo_single: 8000,
        }),
    };
    assert!(riichi_adds_no_tier(&state, &yakuman));
}

#[test]
fn test_riichi_adds_no_tier_follows_the_rules() {
    // #399: without mangan rounding up, 4 han 30 fu is 7,700 and riichi makes
    // it a mangan, while 4 han 40 fu is a capped mangan either way.
    let mut state = CpuGameState::new();
    state.kiriage_mangan = false;
    assert!(!riichi_adds_no_tier(&state, &ron_estimate(4, 30)));
    assert!(riichi_adds_no_tier(&state, &ron_estimate(4, 40)));
    assert!(!riichi_adds_no_tier(&state, &ron_estimate(3, 60)));
    assert!(riichi_adds_no_tier(&state, &ron_estimate(3, 70)));

    // Without counted yakuman, 13 han stays a sanbaiman.
    let mut state = CpuGameState::new();
    state.counted_yakuman = false;
    assert!(riichi_adds_no_tier(&state, &ron_estimate(12, 30)));
}

/// The judgements of a Normal CPU without and with
/// [`HeuristicGroup::DamaTier`].
fn dama_tier_judgements(state: &CpuGameState) -> (RiichiJudgement, RiichiJudgement) {
    let default = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let dama_tier = default.clone().with_group(HeuristicGroup::DamaTier);
    let judge = |config: &CpuConfig| judge_riichi(&CallContext { state, config }, None);
    (judge(&default), judge(&dama_tier))
}

#[test]
fn test_dama_tier_stays_closed_on_a_four_han_mangan() {
    // #399: tanyao, pinfu and two dora is 4 han 30 fu, a mangan by
    // rounding up, and riichi only makes it a 5 han mangan. #170 counts
    // four han and lets the good shape declare (#169); DamaTier stays
    // closed.
    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    state.dora_indicators = vec![Tile::new(Tile::S7)]; // two S8
    assert_eq!(
        dama_tier_judgements(&state),
        (RiichiJudgement::Declare, RiichiJudgement::Damaten)
    );

    // Without mangan rounding up the hand is 7,700 and riichi makes it a
    // mangan, so it declares.
    state.kiriage_mangan = false;
    assert_eq!(
        dama_tier_judgements(&state),
        (RiichiJudgement::Declare, RiichiJudgement::Declare)
    );
}

#[test]
fn test_dama_tier_declares_where_riichi_makes_haneman() {
    // #399: with three dora the hand is a 5 han mangan and riichi makes
    // it a haneman. #170 stays closed; DamaTier leaves it to the other
    // rules, and the uncontested good shape declares (#169).
    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    state.dora_indicators = vec![Tile::new(Tile::S7), Tile::new(Tile::M3)];
    assert_eq!(
        dama_tier_judgements(&state),
        (RiichiJudgement::Damaten, RiichiJudgement::Declare)
    );

    // With a fourth dora it is a 6 han haneman either way: damaten.
    state.dora_indicators.push(Tile::new(Tile::P1)); // one P2
    assert_eq!(
        dama_tier_judgements(&state),
        (RiichiJudgement::Damaten, RiichiJudgement::Damaten)
    );
}

#[test]
fn test_dama_tier_keeps_the_far_behind_exception() {
    // #189 still declares a locked hand when far behind.
    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    state.my_seat_wind = Wind::South;
    state.dora_indicators = vec![Tile::new(Tile::S7)];
    state.scores = [42000, 8000, 25000, 25000];
    assert_eq!(dama_tier_judgements(&state).1, RiichiJudgement::Declare);
}

/// The judgement of `config` on `state`, and whether it recorded
/// `DamaTier` as having had a say (#410).
fn dama_tier_say(state: &CpuGameState, config: &CpuConfig) -> (RiichiJudgement, bool) {
    take_applied_groups();
    let judgement = judge_riichi(&CallContext { state, config }, None);
    let applied = take_applied_groups() & group_bit(HeuristicGroup::DamaTier) != 0;
    (judgement, applied)
}

#[test]
fn test_dama_tier_is_recorded_when_it_decides_or_vetoes() {
    // Review of #452: heuristic_probe counts the decisions a group had a
    // say in. DamaTier has one when it keeps a hand closed and when it
    // overrules #170's five-han damaten, but none where #170 cannot act.
    let on = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::DamaTier);
    let mut state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);

    // A 4 han mangan: DamaTier keeps it closed.
    state.dora_indicators = vec![Tile::new(Tile::S7)];
    assert_eq!(dama_tier_say(&state, &on), (RiichiJudgement::Damaten, true));
    // Without #170, which DamaTier only changes, it has no say.
    let without_170 = on.clone().without_group(HeuristicGroup::DamaMangan);
    assert_eq!(
        dama_tier_say(&state, &without_170),
        (RiichiJudgement::Declare, false)
    );
    // Nor far behind, where #189 declares whatever the tier.
    let mut far_behind = state.clone();
    far_behind.my_seat_wind = Wind::South;
    far_behind.scores = [42000, 8000, 25000, 25000];
    assert_eq!(
        dama_tier_say(&far_behind, &on),
        (RiichiJudgement::Declare, false)
    );

    // A 5 han mangan: DamaTier vetoes #170's damaten.
    state.dora_indicators.push(Tile::new(Tile::M3));
    assert_eq!(dama_tier_say(&state, &on), (RiichiJudgement::Declare, true));

    // Below mangan, neither line keeps the hand closed.
    state.dora_indicators.clear();
    assert_eq!(
        dama_tier_say(&state, &on),
        (RiichiJudgement::Declare, false)
    );
}

#[test]
fn test_dama_tier_is_off_by_default() {
    for level in [CpuLevel::Normal, CpuLevel::Strong] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        assert!(!config.uses(HeuristicGroup::DamaTier), "{level:?}");
    }
}

#[test]
fn test_judge_riichi_declares_good_shape() {
    // #169: an uncontested good shape declares even when cheap.
    let state = riichi_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_riichi(&ctx, None), RiichiJudgement::Declare);
}

#[test]
fn test_judge_riichi_cheap_kanchan_depends_on_turn() {
    // #171: a cheap bad shape declares early and uncontested,
    // stays damaten later.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);

    // Turn 1: declare.
    let state = riichi_state(&CHEAP_KANCHAN_TENPAI, Tile::Z4);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_riichi(&ctx, None), RiichiJudgement::Declare);

    // Turn 11: damaten.
    let mut state = riichi_state(&CHEAP_KANCHAN_TENPAI, Tile::Z4);
    state.all_discards[0] = vec![Tile::new(Tile::Z4); 10];
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_riichi(&ctx, None), RiichiJudgement::Damaten);
}

#[test]
fn test_late_cheap_riichi_leaves_a_live_wait_to_the_personality() {
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    // Turn 11, waiting for 7m: `seen` copies lie in another river, and the
    // rest of our own river is `river`.
    let judge = |config: &CpuConfig, seen: usize, river: u32| {
        let mut state = riichi_state(&CHEAP_KANCHAN_TENPAI, Tile::Z4);
        state.all_discards[0] = vec![Tile::new(Tile::Z4); 9];
        state.all_discards[0].push(Tile::new(river));
        state.all_discards[2] = vec![Tile::new(Tile::M7); seen];
        let ctx = CallContext {
            state: &state,
            config,
        };
        judge_riichi(&ctx, None)
    };
    assert_eq!(judge(&strong, 0, Tile::Z1), RiichiJudgement::Neutral);
    assert_eq!(judge(&strong, 1, Tile::Z1), RiichiJudgement::Neutral);
    // Two copies left, or none that we could ron.
    assert_eq!(judge(&strong, 2, Tile::Z1), RiichiJudgement::Damaten);
    assert_eq!(judge(&strong, 0, Tile::M7), RiichiJudgement::Damaten);

    let normal = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let without = strong.without_group(HeuristicGroup::LateCheapRiichi);
    for config in [normal, without] {
        assert_eq!(judge(&config, 0, Tile::Z1), RiichiJudgement::Damaten);
    }
}

#[test]
fn test_judge_riichi_declares_early_bad_shape() {
    // #171: an early uncontested bad shape declares. Strong waits for
    // upgrades only with Tegawari, which is off by default (#172, #420).
    let state = riichi_state(&CHEAP_KANCHAN_TENPAI, Tile::Z4);
    for level in [CpuLevel::Normal, CpuLevel::Strong] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        let ctx = CallContext {
            state: &state,
            config: &config,
        };
        assert_eq!(
            judge_riichi(&ctx, None),
            RiichiJudgement::Declare,
            "{level:?}"
        );
    }
}

#[test]
fn test_judge_riichi_neutral_when_disabled() {
    let state = riichi_state(&NO_YAKU_TENPAI, Tile::Z4);
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced).without_heuristics();
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_riichi(&ctx, None), RiichiJudgement::Neutral);
}

#[test]
fn test_estimate_ron_han() {
    // tanyao + pinfu + 3 dora = 5 han
    let state = {
        let mut s = CpuGameState::new();
        s.dora_indicators = vec![Tile::new(Tile::S7), Tile::new(Tile::M3)];
        s
    };
    let remaining = tiles(&GOOD_SHAPE_TENPAI);
    let han = estimate_ron_han(&state, &remaining, &[], Tile::M3);
    assert_eq!(han, Some(5));

    // No yaku: None.
    let state = CpuGameState::new();
    let remaining = tiles(&NO_YAKU_TENPAI);
    assert_eq!(estimate_ron_han(&state, &remaining, &[], Tile::M8), None);

    // An open tanyao-only hand cannot ron when kuitan is disabled.
    let mut state = CpuGameState::new();
    state.opened_all_inside = false;
    let remaining = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::S4,
        Tile::S5,
        Tile::S6,
        Tile::S6,
        Tile::S7,
        Tile::P5,
        Tile::P5,
    ]);
    assert_eq!(
        estimate_ron_han(&state, &remaining, &[chi_meld(Tile::P2)], Tile::S8),
        None
    );
}

// --- has_yaku_prospect ---

fn tiles(types: &[u32]) -> Vec<Tile> {
    types.iter().map(|&t| Tile::new(t)).collect()
}

fn pon_meld(tile_type: u32) -> Meld {
    Meld {
        tiles: vec![Tile::new(tile_type); 3],
        category: MeldType::Pon,
        from: MeldFrom::Unknown,
        called_tile: Some(Tile::new(tile_type)),
    }
}

fn chi_meld(start: u32) -> Meld {
    Meld {
        tiles: vec![Tile::new(start), Tile::new(start + 1), Tile::new(start + 2)],
        category: MeldType::Chi,
        from: MeldFrom::Previous,
        called_tile: Some(Tile::new(start)),
    }
}

#[test]
fn test_yaku_prospect_yakuhai_pair() {
    // A White dragon pair gives a value-honour prospect.
    let hand = tiles(&[Tile::Z5, Tile::Z5, Tile::M1, Tile::M9, Tile::P1, Tile::S9]);
    let melds = vec![chi_meld(Tile::P2)];
    assert!(has_yaku_prospect(
        &hand,
        &melds,
        Wind::East,
        Wind::East,
        false
    ));
}

#[test]
fn test_yaku_prospect_tanyao() {
    // Inside-only melds and hand give a tanyao prospect.
    let hand = tiles(&[Tile::M2, Tile::M3, Tile::P4, Tile::P5, Tile::S6, Tile::M9]);
    let melds = vec![chi_meld(Tile::S2)];
    assert!(has_yaku_prospect(
        &hand,
        &melds,
        Wind::East,
        Wind::East,
        false
    ));
}

#[test]
fn test_yaku_prospect_honitsu() {
    // Characters plus honours only: a flush prospect.
    let hand = tiles(&[Tile::M1, Tile::M2, Tile::M3, Tile::M7, Tile::Z2, Tile::Z3]);
    let melds = vec![chi_meld(Tile::M4)];
    assert!(has_yaku_prospect(
        &hand,
        &melds,
        Wind::East,
        Wind::East,
        false
    ));
}

#[test]
fn test_yaku_prospect_toitoi() {
    // All-triplet melds with a pair-heavy hand: a toitoi prospect.
    let hand = tiles(&[Tile::M9, Tile::M9, Tile::P1, Tile::P1, Tile::S9]);
    let melds = vec![pon_meld(Tile::M1), pon_meld(Tile::S1)];
    assert!(has_yaku_prospect(
        &hand,
        &melds,
        Wind::East,
        Wind::East,
        false
    ));
}

#[test]
fn test_yaku_prospect_none_for_junk_hand() {
    // Three scattered suits, orphan meld, no value honours: no prospect.
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::S4,
        Tile::S5,
        Tile::S6,
        Tile::S2,
        Tile::S7,
    ]);
    let melds = vec![pon_meld(Tile::M9)];
    assert!(!has_yaku_prospect(
        &hand,
        &melds,
        Wind::East,
        Wind::East,
        false
    ));
}

// --- judge_pon ---

fn call_state_with_hand(hand: Vec<Tile>) -> CpuGameState {
    let mut state = CpuGameState::new();
    state.my_hand = hand;
    state
}

#[test]
fn test_judge_pon_forbids_yakuless_call() {
    // 3 groups + M9 pair: the pon lowers shanten but leaves no yaku.
    let state = call_state_with_hand(tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::S4,
        Tile::S5,
        Tile::S6,
        Tile::M9,
        Tile::M9,
        Tile::S2,
        Tile::S7,
    ]));
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_pon(&ctx, Tile::new(Tile::M9)), CallJudgement::Forbid);

    // With the #162 group switched off, nothing forbids the call.
    let config = config.without_group(HeuristicGroup::NoYakuCall);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_pon(&ctx, Tile::new(Tile::M9)), CallJudgement::Neutral);
}

#[test]
fn test_judge_pon_forbids_fourth_meld() {
    // Already three melds: a pon into a bare pair is forbidden.
    let mut state = call_state_with_hand(tiles(&[Tile::S3, Tile::S3, Tile::M5, Tile::M9]));
    state.player_melds[0] = vec![chi_meld(Tile::M1), pon_meld(Tile::P5), pon_meld(Tile::S9)];
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_pon(&ctx, Tile::new(Tile::S3)), CallJudgement::Forbid);
}

#[test]
fn test_judge_pon_encourages_yakuhai() {
    // A White dragon pon is encouraged.
    let state = call_state_with_hand(tiles(&[
        Tile::Z5,
        Tile::Z5,
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S2,
        Tile::S2,
        Tile::M7,
        Tile::M8,
        Tile::S9,
    ]));
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(
        judge_pon(&ctx, Tile::new(Tile::Z5)),
        CallJudgement::Encourage
    );
}

#[test]
fn test_judge_pon_neutral_for_tanyao_call() {
    // An inside pon in an inside-heavy hand is neutral.
    let state = call_state_with_hand(tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::S4,
        Tile::S5,
        Tile::S6,
        Tile::S3,
        Tile::S3,
        Tile::M5,
        Tile::M6,
    ]));
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_pon(&ctx, Tile::new(Tile::S3)), CallJudgement::Neutral);

    let mut no_kuitan_state = state.clone();
    no_kuitan_state.opened_all_inside = false;
    let no_kuitan_ctx = CallContext {
        state: &no_kuitan_state,
        config: &config,
    };
    assert_eq!(
        judge_pon(&no_kuitan_ctx, Tile::new(Tile::S3)),
        CallJudgement::Forbid
    );
}

#[test]
fn test_hand_after_pon_preserves_red_tile_identity() {
    let mut state = call_state_with_hand(vec![
        Tile::new_red(Tile::M5),
        Tile::new(Tile::M5),
        Tile::new(Tile::P1),
    ]);

    let (remaining, melds) = hand_after_pon(&state, Tile::new(Tile::M5)).unwrap();
    assert_eq!(remaining, vec![Tile::new(Tile::P1)]);
    assert_eq!(
        melds[0]
            .tiles
            .iter()
            .filter(|tile| tile.is_red_dora())
            .count(),
        1
    );

    state.my_hand = vec![Tile::new(Tile::M5), Tile::new(Tile::M5)];
    let (_, melds) = hand_after_pon(&state, Tile::new_red(Tile::M5)).unwrap();
    assert_eq!(
        melds[0]
            .tiles
            .iter()
            .filter(|tile| tile.is_red_dora())
            .count(),
        1
    );
}

#[test]
fn test_judge_pon_neutral_when_heuristics_disabled() {
    // With heuristics off, even three melds stay Neutral (legacy).
    let mut state = call_state_with_hand(tiles(&[Tile::S3, Tile::S3, Tile::M5, Tile::M9]));
    state.player_melds[0] = vec![chi_meld(Tile::M1), pon_meld(Tile::P5), pon_meld(Tile::S9)];
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced).without_heuristics();
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_pon(&ctx, Tile::new(Tile::S3)), CallJudgement::Neutral);
}

// --- judge_chi ---

#[test]
fn test_judge_chi_forbids_yakuless_call() {
    // In a scattered three-suit hand an orphan chii leaves no yaku.
    // Hand: M789 + P345 + S456 + M9M9 + S2 S7; chii M9 with M7M8.
    let state = call_state_with_hand(tiles(&[
        Tile::M7,
        Tile::M8,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::S4,
        Tile::S5,
        Tile::S6,
        Tile::M1,
        Tile::M1,
        Tile::S2,
        Tile::S7,
        Tile::Z2,
    ]));
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Speedy);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    // The M9 chii kills tanyao (orphan in the meld), no value honours,
    // three suits: Forbid.
    assert_eq!(
        judge_chi(
            &ctx,
            Tile::new(Tile::M9),
            [Tile::new(Tile::M7), Tile::new(Tile::M8)]
        ),
        CallJudgement::Forbid
    );
}

#[test]
fn test_judge_chi_neutral_for_tanyao_call() {
    // An inside-only chii keeps the tanyao prospect: Neutral.
    let state = call_state_with_hand(tiles(&[
        Tile::M3,
        Tile::M4,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::S4,
        Tile::S5,
        Tile::S6,
        Tile::S3,
        Tile::S3,
        Tile::M5,
        Tile::M6,
        Tile::M7,
    ]));
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(
        judge_chi(
            &ctx,
            Tile::new(Tile::M5),
            [Tile::new(Tile::M3), Tile::new(Tile::M4)]
        ),
        CallJudgement::Neutral
    );
}

// --- judge_ankan ---

/// A hand a concealed kan would break: the four S5 serve a sequence
/// plus a triplet in a tenpai shape.
fn hand_breaking_kan_state() -> CpuGameState {
    let mut state = call_state_with_hand(tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P2,
        Tile::P3,
        Tile::P4,
        Tile::S4,
        Tile::S5,
        Tile::S5,
        Tile::S5,
        Tile::S6,
        Tile::Z1,
        Tile::Z3,
    ]));
    state.my_drawn = Some(Tile::new(Tile::S5));
    state
}

#[test]
fn test_judge_ankan_forbids_hand_breaking_kan() {
    // The four S5 form S456 + S555 at tenpai; the kan drops to 1-shanten.
    let state = hand_breaking_kan_state();
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_ankan(&ctx, Tile::S5), CallJudgement::Forbid);
}

#[test]
fn test_judge_ankan_neutral_for_weak_level() {
    // Weak is exempt, allowing beginner-style careless kans.
    let state = hand_breaking_kan_state();
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_ankan(&ctx, Tile::S5), CallJudgement::Neutral);
}

/// A 1-shanten hand where the kan keeps the shanten (four P2 as a
/// floating triplet plus one).
fn shanten_keeping_kan_state() -> CpuGameState {
    let mut state = call_state_with_hand(tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::M6,
        Tile::M7,
        Tile::S3,
        Tile::S3,
        Tile::P2,
        Tile::P2,
        Tile::P2,
        Tile::P2,
        Tile::Z1,
        Tile::Z2,
    ]));
    state.my_drawn = Some(Tile::new(Tile::M5));
    state
}

#[test]
fn test_judge_ankan_neutral_when_shanten_kept_and_no_riichi() {
    let state = shanten_keeping_kan_state();
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_ankan(&ctx, Tile::P2), CallJudgement::Neutral);
}

#[test]
fn test_judge_ankan_forbids_kan_during_opponent_riichi_without_tenpai() {
    // Under an opponent's riichi and not tenpai after the kan:
    // the new-dora risk is not worth it.
    let mut state = shanten_keeping_kan_state();
    state.player_riichi[2] = true; // West declared; we are East
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_ankan(&ctx, Tile::P2), CallJudgement::Forbid);
}

#[test]
fn test_heuristic_can_reference_candidate_and_context() {
    // A heuristic may read both the candidate and the context.
    let heuristics = [fixed_bonus_heuristic(
        "honour-in-defense",
        HeuristicGroup::Betaori,
        |ctx, c| {
            if !ctx.attacking && c.tile.get() >= 27 {
                50.0
            } else {
                0.0
            }
        },
    )];
    let state = CpuGameState::new();
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);

    let honour = make_candidate(Tile::Z1);
    let number = make_candidate(Tile::M5);

    let defending = DiscardContext {
        state: &state,
        config: &config,
        attacking: false,
    };
    assert_eq!(
        discard_adjustment_with(&heuristics, &defending, &honour),
        50.0
    );
    assert_eq!(
        discard_adjustment_with(&heuristics, &defending, &number),
        0.0
    );

    let attacking = DiscardContext {
        state: &state,
        config: &config,
        attacking: true,
    };
    assert_eq!(
        discard_adjustment_with(&heuristics, &attacking, &honour),
        0.0
    );
}

// --- Melds and extracted North tiles in the value estimate (#423, #422) ---

/// A 2-shanten hand around a P8 triplet that the dora (P8) makes worth
/// three han: concealed, or called as a pon.
fn dora_triplet_state(called: bool) -> CpuGameState {
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.dora_indicators = vec![Tile::new(Tile::P7)];
    state.player_riichi[2] = true;
    let mut hand = vec![
        Tile::M3,
        Tile::M4,
        Tile::M6,
        Tile::P4,
        Tile::P5,
        Tile::S6,
        Tile::S7,
        Tile::S2,
        Tile::S2,
        Tile::Z3,
    ];
    if called {
        state.player_melds[1] = vec![pon_meld(Tile::P8)];
    } else {
        hand.extend([Tile::P8; 3]);
    }
    state.my_hand = tiles(&hand);
    state
}

#[test]
fn test_judge_push_counts_dora_in_called_triplet() {
    // #423: a dora pon is worth as much as the same concealed triplet.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    for called in [false, true] {
        let state = dora_triplet_state(called);
        let ctx = CallContext {
            state: &state,
            config: &config,
        };
        assert_eq!(judge_push(&ctx, 1), PushJudgement::Push, "called: {called}");
    }
}

#[test]
fn test_hand_value_counts_melds() {
    // #423: dora, value honours and quads in melds count like the same
    // tiles in the hand.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.dora_indicators = vec![Tile::new(Tile::P7)];
    let hand = tiles(&[Tile::M3, Tile::M4]);

    let concealed = estimate_hand_value(
        &tiles(&[Tile::M3, Tile::M4, Tile::P8, Tile::P8, Tile::P8]),
        &[],
        &state,
    );
    let called = estimate_hand_value(&hand, &[pon_meld(Tile::P8)], &state);
    assert_eq!(called, concealed);

    let quad = Meld {
        category: MeldType::Kan,
        ..pon_meld(Tile::P8)
    };
    assert_eq!(
        estimate_hand_value(&hand, &[quad], &state),
        called + 2.0,
        "a quad holds four dora"
    );

    let white = estimate_hand_value(&hand, &[pon_meld(Tile::Z5)], &state);
    let guest = estimate_hand_value(&hand, &[pon_meld(Tile::Z3)], &state);
    assert!(white > guest, "a value-honour pon adds value");
}

#[test]
fn test_hand_value_all_simples_counts_melds() {
    // #423: a terminal in a meld rules out All Simples, and an open hand
    // has none when open All Simples is off.
    let state = CpuGameState::new();
    let hand = tiles(&[Tile::M3, Tile::M4, Tile::P5, Tile::P5]);
    let simple = estimate_hand_value(&hand, &[chi_meld(Tile::S2)], &state);
    let terminal = estimate_hand_value(&hand, &[chi_meld(Tile::S1)], &state);
    assert_eq!(simple - terminal, 1.5);

    let mut no_kuitan = CpuGameState::new();
    no_kuitan.opened_all_inside = false;
    assert_eq!(
        estimate_hand_value(&hand, &[chi_meld(Tile::S2)], &no_kuitan),
        terminal
    );
}

#[test]
fn test_hand_value_counts_extracted_north() {
    // #422: each extracted North is a han, and another when an indicator
    // points at North.
    let mut state = CpuGameState::new();
    state.three_player = true;
    state.nuki_dora = true;
    state.my_seat_wind = Wind::South;
    let hand = tiles(&[Tile::M1, Tile::P3]);
    let base = estimate_hand_value(&hand, &[], &state);

    state.pei_counts[1] = 2;
    assert_eq!(pei_dora_count(&state), 2);
    assert_eq!(estimate_hand_value(&hand, &[], &state), base + 4.0);

    state.dora_indicators = vec![Tile::new(Tile::Z3)]; // dora: North
    assert_eq!(pei_dora_count(&state), 4);
}

#[test]
fn test_extracted_north_is_a_value_element_for_calls() {
    // #422: a cheap distant call is not cheap with a North extracted.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    let melds = vec![chi_meld(Tile::S2)];
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::P4,
        Tile::P5,
        Tile::S6,
        Tile::S7,
        Tile::M6,
        Tile::P8,
        Tile::S4,
        Tile::M7,
    ]);
    assert!(is_cheap_distant_call(
        &state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));
    state.pei_counts[1] = 1;
    assert!(!is_cheap_distant_call(
        &state,
        &hand,
        &melds,
        &CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    ));
}

// --- Push/fold refinements (#415, #426, #427, #431) ---

/// South with a 5-6-7s chi, against a West riichi.
fn open_tenpai_state(hand: &[u32], drawn: u32) -> CpuGameState {
    let mut state = riichi_state(hand, drawn);
    state.my_seat_wind = Wind::South;
    state.player_melds[1] = vec![chi_meld(Tile::S5)];
    state.player_riichi[2] = true;
    state
}

#[test]
fn test_judge_push_counts_only_open_waits_with_a_yaku() {
    // #426: an open hand cannot win on a wait without a yaku. Without
    // CheapTenpaiPush, which keeps any tenpai that can win.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::CheapTenpaiPush);
    let judge = |state: &CpuGameState| {
        judge_push(
            &CallContext {
                state,
                config: &config,
            },
            1,
        )
    };

    // The hand from the issue: no yaku on the 1-4s wait.
    let no_yaku = [
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S2,
        Tile::S3,
        Tile::Z4,
        Tile::Z4,
    ];
    assert_eq!(
        judge(&open_tenpai_state(&no_yaku, Tile::M5)),
        PushJudgement::Fold
    );

    // Only 4s completes tanyao: four winning tiles are a bad shape.
    let partial = [
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::P8,
        Tile::P8,
        Tile::S2,
        Tile::S3,
    ];
    assert_eq!(
        judge(&open_tenpai_state(&partial, Tile::Z1)),
        PushJudgement::Fold
    );

    // Tanyao on both waits: a good shape pushes a single riichi.
    let mut tanyao = partial;
    tanyao[8] = Tile::S3;
    tanyao[9] = Tile::S4;
    assert_eq!(
        judge(&open_tenpai_state(&tanyao, Tile::Z1)),
        PushJudgement::Push
    );

    // A closed hand without a yaku can still win by declaring riichi.
    let mut closed = no_yaku.to_vec();
    closed.extend([Tile::S5, Tile::S6, Tile::S7]);
    let mut state = riichi_state(&closed, Tile::M5);
    state.my_seat_wind = Wind::South;
    state.player_riichi[2] = true;
    assert_eq!(judge(&state), PushJudgement::Push);
}

#[test]
fn test_judge_push_values_only_live_waits() {
    // Review of #437: with two S4 indicators the S5 wait is worth five
    // han and the S2 wait three. Once the S5 is gone (one in the chi,
    // three in the river), only the cheap bad-shape S2 wait can win.
    // Without CheapTenpaiPush, which keeps any tenpai that can win.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::CheapTenpaiPush);
    let hand = [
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
    ];
    let mut state = open_tenpai_state(&hand, Tile::Z1);
    state.dora_indicators = vec![Tile::new(Tile::S4); 2];
    let judge = |state: &CpuGameState| {
        judge_push(
            &CallContext {
                state,
                config: &config,
            },
            1,
        )
    };
    assert_eq!(judge(&state), PushJudgement::Push);

    state.all_discards[3] = vec![Tile::new(Tile::S5); 3];
    assert_eq!(judge(&state), PushJudgement::Fold);
}

#[test]
fn test_judge_push_leader_folds_only_with_a_lead() {
    // #431: the four cases from the issue, then the 4,000-point
    // threshold; a tanyao-pinfu 5-8s wait.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let hand = [
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P2,
        Tile::P3,
        Tile::P4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S2,
        Tile::S2,
        Tile::S6,
        Tile::S7,
    ];
    let cases = [
        // South 1, second by 100
        (4, [25000, 30000, 30100, 14900], PushJudgement::Push),
        // East 4, top by 100
        (3, [25000, 30100, 30000, 14900], PushJudgement::Push),
        // South 1, top by 100
        (4, [25000, 30100, 30000, 14900], PushJudgement::Push),
        // South 1, top by 20,000
        (4, [20000, 45000, 25000, 10000], PushJudgement::Fold),
        // South 1, top by exactly the threshold, and just below it
        (4, [25000, 30000, 26000, 19000], PushJudgement::Fold),
        (4, [25000, 30000, 26100, 18900], PushJudgement::Push),
    ];
    for (round_number, scores, expected) in cases {
        let mut state = riichi_state(&hand, Tile::M5);
        state.my_seat_wind = Wind::South;
        state.player_riichi[2] = true;
        state.total_rounds = 8;
        state.round_number = round_number;
        state.round_wind = if round_number < 4 {
            Wind::East
        } else {
            Wind::South
        };
        state.scores = scores;
        let ctx = CallContext {
            state: &state,
            config: &config,
        };
        assert_eq!(
            judge_push(&ctx, 1),
            expected,
            "round {round_number}, scores {scores:?}"
        );
    }
}

#[test]
fn test_push_safety_counts_only_while_pushing_into_a_threat() {
    // #427: safety breaks ties while pushing, but never outweighs a
    // shanten step (100).
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    let genbutsu = DiscardCandidate {
        safety: 1.0,
        ..make_candidate(Tile::M5)
    };
    let dangerous = DiscardCandidate {
        safety: 0.0,
        ..make_candidate(Tile::M5)
    };

    // No threat: nothing to weigh.
    assert_eq!(
        push_safety_bonus(&attack_ctx(&state, &config), &genbutsu),
        0.0
    );

    state.player_riichi[2] = true;
    let ctx = attack_ctx(&state, &config);
    let gain = push_safety_bonus(&ctx, &genbutsu) - push_safety_bonus(&ctx, &dangerous);
    assert!(gain > 0.0 && gain < 100.0, "gain {gain}");

    // Nor with a safety far below 0.0 (PR #472 review).
    let deadly = DiscardCandidate {
        safety: -3.0,
        ..make_candidate(Tile::M5)
    };
    let gain = push_safety_bonus(&ctx, &genbutsu) - push_safety_bonus(&ctx, &deadly);
    assert!(gain > 0.0 && gain < 100.0, "gain {gain}");

    // Folding weighs safety elsewhere (#173).
    let folding = DiscardContext {
        attacking: false,
        ..attack_ctx(&state, &config)
    };
    assert_eq!(push_safety_bonus(&folding, &genbutsu), 0.0);

    // A flush sign without a riichi is a threat too (#415).
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.player_melds[2] = vec![chi_meld(Tile::P1), chi_meld(Tile::P4)];
    state.all_discards[2] = tiles(&[Tile::M1, Tile::S9, Tile::M8, Tile::S2, Tile::M3, Tile::S5]);
    assert!(push_safety_bonus(&attack_ctx(&state, &config), &genbutsu) > 0.0);
}

#[test]
fn test_yakuman_guard_keeps_the_third_live_dragon() {
    // #415: West has called White and Green; a live Red feeds Big Dragons.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.player_melds[2] = vec![pon_meld(Tile::Z5), pon_meld(Tile::Z6)];
    let ctx = attack_ctx(&state, &config);
    let red = candidate_from(&ONE_SHANTEN_AFTER, Tile::Z7, 0.05);
    assert_eq!(yakuman_guard_penalty(&ctx, &red), -YAKUMAN_FEED_PENALTY);

    // A tile that keeps tenpai may still go out.
    let red_for_tenpai = candidate_from(&TENPAI_AFTER, Tile::Z7, 0.05);
    assert_eq!(yakuman_guard_penalty(&ctx, &red_for_tenpai), 0.0);

    // Neither a seen Red nor a number tile is guarded.
    let number = candidate_from(&ONE_SHANTEN_AFTER, Tile::M9, 0.5);
    assert_eq!(yakuman_guard_penalty(&ctx, &number), 0.0);
    state.all_discards[3] = tiles(&[Tile::Z7]);
    let ctx = attack_ctx(&state, &config);
    assert_eq!(yakuman_guard_penalty(&ctx, &red), 0.0);
}

// --- Riichi judgement (#419) ---

/// The hand from #419: yakuless tenpai on 2s (13 tiles), drawing Green.
const KANCHAN_2S_TENPAI: [u32; 13] = [
    Tile::M1,
    Tile::M2,
    Tile::M3,
    Tile::P4,
    Tile::P5,
    Tile::P6,
    Tile::S1,
    Tile::S3,
    Tile::S6,
    Tile::S7,
    Tile::S8,
    Tile::Z4,
    Tile::Z4,
];

#[test]
fn test_judge_riichi_skips_without_outs() {
    // #419: no winning tile left, or no draw of our own after riichi.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let judge = |state: &CpuGameState| {
        judge_riichi(
            &CallContext {
                state,
                config: &config,
            },
            None,
        )
    };

    // Every 2s is in the discards; with one left, riichi is the only way
    // to win the yakuless hand (#168).
    let mut state = riichi_state(&KANCHAN_2S_TENPAI, Tile::Z6);
    state.all_discards[1] = tiles(&[Tile::S2, Tile::S2, Tile::S2, Tile::S2]);
    assert_eq!(judge(&state), RiichiJudgement::Damaten);
    state.all_discards[1].pop();
    assert_eq!(judge(&state), RiichiJudgement::Declare);

    // Three or one tiles left after the draw: no draw of our own; four
    // leave one.
    for (remaining, expected) in [
        (3, RiichiJudgement::Damaten),
        (1, RiichiJudgement::Damaten),
        (4, RiichiJudgement::Declare),
    ] {
        let mut state = riichi_state(&KANCHAN_2S_TENPAI, Tile::Z6);
        state.remaining_tiles = remaining;
        assert_eq!(judge(&state), expected, "{remaining} left");
    }

    // Three players: two tiles leave no draw, three leave one.
    let mut state = riichi_state(&KANCHAN_2S_TENPAI, Tile::Z6);
    state.three_player = true;
    state.remaining_tiles = 2;
    assert_eq!(judge(&state), RiichiJudgement::Damaten);
    state.remaining_tiles = 3;
    assert_eq!(judge(&state), RiichiJudgement::Declare);
}

// --- Hand building (#418) ---

#[test]
fn test_preferred_form_five_pairs_closer_than_standard() {
    // #418: five flexible pairs, one step from seven pairs and two from
    // the standard form: seven pairs, although the pairs are not stiff.
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[
        Tile::M3,
        Tile::M3,
        Tile::M5,
        Tile::M5,
        Tile::P4,
        Tile::P4,
        Tile::P7,
        Tile::P7,
        Tile::S5,
        Tile::S5,
        Tile::S8,
        Tile::Z1,
        Tile::Z6,
    ]);
    state.my_drawn = Some(Tile::new(Tile::M9));
    let hand = Hand::new(
        state
            .my_hand
            .iter()
            .copied()
            .chain(state.my_drawn)
            .collect(),
        None,
    );
    assert_eq!(
        calc_shanten_number_by_form(&hand, Form::SevenPairs).as_i32(),
        1
    );
    assert!(calc_shanten_number_by_form(&hand, Form::Normal).as_i32() >= 2);
    assert_eq!(preferred_form(&state, true), Form::SevenPairs);

    // Four of the same pairs stay with the standard form (#155).
    state.my_hand[9] = Tile::new(Tile::S6);
    assert_eq!(preferred_form(&state, true), Form::Normal);
}

#[test]
fn test_cheap_call_allowed_for_the_final_round_leader() {
    // #429: the hand from the issue, chi 4m with 2m3m in South 4.
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M5,
        Tile::M8,
        Tile::M8,
        Tile::M9,
        Tile::P2,
        Tile::P6,
        Tile::P6,
        Tile::P8,
        Tile::S2,
        Tile::S4,
        Tile::S9,
    ]);
    // DistantCall refuses the chi whatever the scores.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::DistantCall);
    let judge = |round_number: usize, scores: [i32; 4]| {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::South;
        state.total_rounds = 8;
        state.round_number = round_number;
        state.round_wind = if round_number < 4 {
            Wind::East
        } else {
            Wind::South
        };
        state.scores = scores;
        state.my_hand = hand.clone();
        let ctx = CallContext {
            state: &state,
            config: &config,
        };
        judge_chi(
            &ctx,
            Tile::new(Tile::M4),
            [Tile::new(Tile::M2), Tile::new(Tile::M3)],
        )
    };

    // Second by 2,000, and top by 8,000: speed wins in South 4.
    assert_eq!(
        judge(7, [25000, 30000, 32000, 13000]),
        CallJudgement::Neutral
    );
    assert_eq!(
        judge(7, [25000, 33000, 25000, 17000]),
        CallJudgement::Neutral
    );
    // Top by 10,000 (the issue's case) stays closed: the measured cap.
    assert_eq!(
        judge(7, [25000, 35000, 25000, 15000]),
        CallJudgement::Forbid
    );
    // Earlier, the cheap distant call stays forbidden (#165).
    assert_eq!(
        judge(6, [25000, 33000, 25000, 17000]),
        CallJudgement::Forbid
    );
}

// --- One step from tenpai against a threat (#411) ---

/// The issue's hand: West, one step from tenpai with two closed waits, no
/// yaku and no dora, having drawn 5p.
const KANCHAN_ONE_SHANTEN: [u32; 14] = [
    Tile::M3,
    Tile::M7,
    Tile::M8,
    Tile::M9,
    Tile::P1,
    Tile::P2,
    Tile::P3,
    Tile::P8,
    Tile::P8,
    Tile::S1,
    Tile::S3,
    Tile::S7,
    Tile::S9,
    Tile::P5,
];

/// Three two-sided shapes, having drawn 7s: one step from tenpai on two
/// of them after discarding from the third (16 tiles make tenpai).
const WIDE_ONE_SHANTEN: [u32; 14] = [
    Tile::M7,
    Tile::M8,
    Tile::M9,
    Tile::M4,
    Tile::M5,
    Tile::P4,
    Tile::P5,
    Tile::P6,
    Tile::P8,
    Tile::P8,
    Tile::S2,
    Tile::S3,
    Tile::S6,
    Tile::S7,
];

fn one_shanten_state(hand: &[u32], seat: Wind) -> CpuGameState {
    let mut state = CpuGameState::new();
    state.my_seat_wind = seat;
    state.remaining_tiles = 50;
    state.my_hand = tiles(&hand[..13]);
    state.my_drawn = Some(Tile::new(hand[13]));
    // South is in riichi.
    state.player_riichi[1] = true;
    state.all_discards[1] = tiles(&[Tile::Z4, Tile::M9, Tile::S1, Tile::P9]);
    state
}

fn judge_push_with(state: &CpuGameState, config: &CpuConfig, threats: usize) -> PushJudgement {
    judge_push(&CallContext { state, config }, threats)
}

#[test]
fn test_judge_push_folds_a_cheap_one_shanten() {
    // #411: a cheap hand with two closed waits used to push against a
    // riichi.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let state = one_shanten_state(&KANCHAN_ONE_SHANTEN, Wind::West);
    assert_eq!(judge_push_with(&state, &config, 1), PushJudgement::Fold);

    // One dora (the 3m) is worth pushing against one threat.
    let mut one_dora = state.clone();
    one_dora.dora_indicators = vec![Tile::new(Tile::M2)];
    assert_eq!(
        judge_push_with(&one_dora, &config, 1),
        PushJudgement::Neutral
    );
    assert_eq!(judge_push_with(&one_dora, &config, 2), PushJudgement::Fold);

    // Two dora (the 8p pair) are too, but not against two threats.
    let mut valuable = state.clone();
    valuable.dora_indicators = vec![Tile::new(Tile::P7)];
    assert_eq!(
        judge_push_with(&valuable, &config, 1),
        PushJudgement::Neutral
    );
    assert_eq!(judge_push_with(&valuable, &config, 2), PushJudgement::Fold);

    // Without the group, the legacy judgement pushes.
    let without = config.without_group(HeuristicGroup::OneShantenFold);
    assert_eq!(judge_push_with(&state, &without, 1), PushJudgement::Neutral);
}

#[test]
fn test_judge_push_dealer_pushes_a_wide_one_shanten() {
    // #411: the dealer keeps pushing a wide shape against one threat,
    // cheap as it is; a non-dealer folds it.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let dealer = one_shanten_state(&WIDE_ONE_SHANTEN, Wind::East);
    assert_eq!(judge_push_with(&dealer, &config, 1), PushJudgement::Neutral);
    assert_eq!(judge_push_with(&dealer, &config, 2), PushJudgement::Fold);

    let child = one_shanten_state(&WIDE_ONE_SHANTEN, Wind::West);
    assert_eq!(judge_push_with(&child, &config, 1), PushJudgement::Fold);
}

// --- #404: yaku settled at the call ---

/// White pair + 23m 45p 678p 12s 77s: the S7 pon leaves the White pair
/// as the only yaku, a value-honour call made later (役牌バック). The S1
/// keeps it from counting as All Simples with two honours to discard.
fn yakuhai_back_state() -> CpuGameState {
    call_state_with_hand(tiles(&[
        Tile::Z5,
        Tile::Z5,
        Tile::M2,
        Tile::M3,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::P7,
        Tile::P8,
        Tile::S1,
        Tile::S2,
        Tile::S7,
        Tile::S7,
    ]))
}

fn judge_pon_in(state: &CpuGameState, style: Option<YakuCallStyle>, tile: u32) -> CallJudgement {
    let mut config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    config.yaku_calls = style;
    let ctx = CallContext {
        state,
        config: &config,
    };
    judge_pon(&ctx, Tile::new(tile))
}

#[test]
fn test_settled_style_refuses_a_yakuhai_back_pon() {
    // #404: the S7 pon relies on the White pair still to be called.
    let state = yakuhai_back_state();
    let (hand_after, melds_after) = hand_after_pon(&state, Tile::new(Tile::S7)).unwrap();
    assert!(!yaku_settled(&state, &hand_after, &melds_after));
    assert_eq!(
        judge_pon_in(&state, Some(YakuCallStyle::Settled), Tile::S7),
        CallJudgement::Forbid
    );
    assert_eq!(
        judge_pon_in(&state, Some(YakuCallStyle::SettledOrKuitan), Tile::S7),
        CallJudgement::Forbid
    );
    // The prospect is enough without a style or with Prospect.
    assert_eq!(judge_pon_in(&state, None, Tile::S7), CallJudgement::Neutral);
    assert_eq!(
        judge_pon_in(&state, Some(YakuCallStyle::Prospect), Tile::S7),
        CallJudgement::Neutral
    );

    // The White pon settles the yaku itself.
    let (hand_after, melds_after) = hand_after_pon(&state, Tile::new(Tile::Z5)).unwrap();
    assert!(yaku_settled(&state, &hand_after, &melds_after));
    assert_eq!(
        judge_pon_in(&state, Some(YakuCallStyle::Settled), Tile::Z5),
        CallJudgement::Encourage
    );
}

/// 33s 234m 345p 456s 56m, the last tiles replaced by `orphans`.
fn kuitan_state(orphans: &[u32]) -> CpuGameState {
    let mut hand = vec![
        Tile::S3,
        Tile::S3,
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::S4,
        Tile::S5,
        Tile::S6,
        Tile::M5,
        Tile::M6,
    ];
    hand.truncate(13 - orphans.len());
    hand.extend_from_slice(orphans);
    call_state_with_hand(tiles(&hand))
}

#[test]
fn test_settled_style_and_all_simples() {
    // #404: a hand of simples only is settled at the call.
    let state = kuitan_state(&[]);
    assert_eq!(
        judge_pon_in(&state, Some(YakuCallStyle::Settled), Tile::S3),
        CallJudgement::Neutral
    );

    // A terminal still in the hand: only the kuitan variant calls.
    let state = kuitan_state(&[Tile::M9]);
    let (hand_after, melds_after) = hand_after_pon(&state, Tile::new(Tile::S3)).unwrap();
    assert!(!yaku_settled(&state, &hand_after, &melds_after));
    assert!(kuitan_with_few_orphans(&state, &hand_after, &melds_after));
    assert_eq!(
        judge_pon_in(&state, Some(YakuCallStyle::Settled), Tile::S3),
        CallJudgement::Forbid
    );
    assert_eq!(
        judge_pon_in(&state, Some(YakuCallStyle::SettledOrKuitan), Tile::S3),
        CallJudgement::Neutral
    );

    // Three terminals or honours are no kuitan at all.
    let state = kuitan_state(&[Tile::M9, Tile::P1, Tile::Z3]);
    let (hand_after, melds_after) = hand_after_pon(&state, Tile::new(Tile::S3)).unwrap();
    assert!(!kuitan_with_few_orphans(&state, &hand_after, &melds_after));

    // Without open All Simples, nothing is settled.
    let mut state = kuitan_state(&[]);
    state.opened_all_inside = false;
    let (hand_after, melds_after) = hand_after_pon(&state, Tile::new(Tile::S3)).unwrap();
    assert!(!yaku_settled(&state, &hand_after, &melds_after));
}

#[test]
fn test_yaku_settled_by_a_flush() {
    // #404: a one-suit hand with honours is settled (Half Flush).
    let state = call_state_with_hand(tiles(&[
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::M8,
        Tile::M9,
        Tile::M9,
        Tile::Z3,
        Tile::Z3,
    ]));
    let melds = vec![chi_meld(Tile::M2)];
    assert!(yaku_settled(&state, &state.my_hand, &melds));
    let melds = vec![chi_meld(Tile::P2)];
    assert!(!yaku_settled(&state, &state.my_hand, &melds));
}

/// 12m 456m 78m 22p 7p 56s West: the M3 chi leaves the Pure Straight,
/// short of M9, as the only yaku (片アガリ).
fn straight_state() -> CpuGameState {
    call_state_with_hand(tiles(&[
        Tile::M1,
        Tile::M2,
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
    ]))
}

fn judge_straight_chi(state: &CpuGameState, style: Option<YakuCallStyle>) -> CallJudgement {
    let mut config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    config.yaku_calls = style;
    let ctx = CallContext {
        state,
        config: &config,
    };
    judge_chi(
        &ctx,
        Tile::new(Tile::M3),
        [Tile::new(Tile::M1), Tile::new(Tile::M2)],
    )
}

#[test]
fn test_broad_style_calls_for_a_straight() {
    // #404: only the broad style counts the Pure Straight.
    let state = straight_state();
    assert_eq!(judge_straight_chi(&state, None), CallJudgement::Forbid);
    assert_eq!(
        judge_straight_chi(&state, Some(YakuCallStyle::Prospect)),
        CallJudgement::Forbid
    );
    assert_ne!(
        judge_straight_chi(&state, Some(YakuCallStyle::Broad)),
        CallJudgement::Forbid
    );

    // With every M9 gone the straight is dead, and so is the call.
    let mut dead = state.clone();
    dead.all_discards[1] = tiles(&[Tile::M9, Tile::M9, Tile::M9, Tile::M9]);
    assert_eq!(
        judge_straight_chi(&dead, Some(YakuCallStyle::Broad)),
        CallJudgement::Forbid
    );
}

#[test]
fn test_straight_route_shanten() {
    // Review of #443: the distance counts the pattern's missing tiles and
    // what the other tiles need, and a tenpai needs a winnable wait.
    let state = straight_state();
    let melds = vec![chi_meld(Tile::M1)];

    // 456m and 78m in hand, 9m missing; 22p and 56s still need a step.
    let hand = tiles(&[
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
    ]);
    assert_eq!(straight_route_shanten(&state, &hand, &melds), Some(1));

    // 56778m: 4m and 9m both missing, beside 567s and 22p.
    let hand = tiles(&[
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::M7,
        Tile::M8,
        Tile::P2,
        Tile::P2,
        Tile::S5,
        Tile::S6,
        Tile::S7,
    ]);
    assert_eq!(straight_route_shanten(&state, &hand, &melds), Some(1));

    // The straight is complete; West waits for its pair.
    let hand = tiles(&[
        Tile::M4,
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::M8,
        Tile::M9,
        Tile::S5,
        Tile::S6,
        Tile::S7,
        Tile::Z3,
    ]);
    assert_eq!(straight_route_shanten(&state, &hand, &melds), Some(0));
    // With the other three Wests gone, it cannot win.
    let mut dead = state.clone();
    dead.all_discards[2] = tiles(&[Tile::Z3; 3]);
    assert_eq!(straight_route_shanten(&dead, &hand, &melds), Some(1));
}

#[test]
fn test_straight_route_shanten_needs_a_live_fourth_meld() {
    // Review of #443: 56s cannot become the fourth meld once every 4s and
    // 7s is visible, so the hand is two steps from the straight, not one.
    let mut state = straight_state();
    state.all_discards[1] = tiles(&[Tile::S4; 4]);
    state.all_discards[2] = tiles(&[Tile::S7; 4]);
    let melds = vec![chi_meld(Tile::M1)];
    let hand = tiles(&[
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
    ]);
    assert_eq!(straight_route_shanten(&state, &hand, &melds), Some(2));

    // A single cannot become the pair once its other copies are visible
    // either: 2p and 7p are both dead, so the pair needs two new tiles.
    let mut state = straight_state();
    state.all_discards[1] = tiles(&[Tile::P2, Tile::P2, Tile::P7, Tile::P7]);
    state.all_discards[2] = tiles(&[Tile::P7]);
    let hand = tiles(&[
        Tile::M4,
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::M8,
        Tile::P2,
        Tile::P7,
        Tile::S5,
        Tile::S6,
        Tile::S7,
    ]);
    assert_eq!(straight_route_shanten(&state, &hand, &melds), Some(2));
}

#[test]
fn test_straight_route_shanten_reserves_the_patterns_draws() {
    // Review of #443: the straight's 789m and the second 78m both need the
    // last 9m, with every 6m gone. The pattern takes it, so the fourth meld
    // has to come from 22p, and the hand is two steps away.
    let mut state = call_state_with_hand(tiles(&[
        Tile::M1,
        Tile::M2,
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
        Tile::Z3,
    ]));
    state.all_discards[1] = tiles(&[Tile::M6; 3]);
    state.all_discards[2] = tiles(&[Tile::M9; 3]);
    let melds = vec![chi_meld(Tile::M1)];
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
    assert_eq!(straight_route_shanten(&state, &hand, &melds), Some(2));

    // With a second 9m left, the 78m counts again.
    state.all_discards[2] = tiles(&[Tile::M9; 2]);
    assert_eq!(straight_route_shanten(&state, &hand, &melds), Some(1));
}

#[test]
fn test_straight_route_patterns() {
    // #404: the called 123m and the hand's 456m and 78m make the Pure
    // Straight with one tile missing.
    let state = straight_state();
    let hand = tiles(&[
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
    ]);
    let melds = vec![chi_meld(Tile::M1)];
    let straight: [TileType; 9] = std::array::from_fn(|i| Tile::M1 + i as TileType);
    assert_eq!(straight_route(&state, &hand, &melds), Some(straight));

    // A Mixed Triple Sequence of 345 short of S4 and S5.
    let hand = tiles(&[
        Tile::M3,
        Tile::M4,
        Tile::M5,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::S3,
        Tile::Z3,
        Tile::Z3,
        Tile::Z6,
        Tile::Z7,
    ]);
    let melds = vec![pon_meld(Tile::P9)];
    let triple = [
        Tile::M3,
        Tile::M4,
        Tile::M5,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::S3,
        Tile::S4,
        Tile::S5,
    ];
    assert_eq!(straight_route(&state, &hand, &melds), Some(triple));

    // Two melds outside the pattern leave no room for it.
    let melds = vec![pon_meld(Tile::P9), pon_meld(Tile::Z6)];
    assert_eq!(straight_route(&state, &hand, &melds), None);

    // Three tiles missing are too many.
    let hand = tiles(&[
        Tile::M3,
        Tile::M4,
        Tile::M5,
        Tile::P3,
        Tile::P4,
        Tile::Z3,
        Tile::Z3,
        Tile::Z5,
        Tile::Z6,
        Tile::Z7,
        Tile::S9,
    ]);
    let melds = vec![pon_meld(Tile::P9)];
    assert_eq!(straight_route(&state, &hand, &melds), None);
}

#[test]
fn test_straight_route_penalty_keeps_the_pattern_tiles() {
    // #404: after the M3 chi, the broad style keeps M7 and M8 and lets
    // the P7 go.
    let mut state = straight_state();
    state.my_hand = tiles(&[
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
    ]);
    state.player_melds[0] = vec![chi_meld(Tile::M1)];
    let after_call = state.my_hand.iter().map(Tile::get).collect::<Vec<_>>();
    let penalty = |state: &CpuGameState, style: Option<YakuCallStyle>, tile: u32| {
        let mut config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
        config.yaku_calls = style;
        let candidate = candidate_from(&after_call, tile, 0.5);
        straight_route_penalty(&attack_ctx(state, &config), &candidate)
    };
    let broad = Some(YakuCallStyle::Broad);
    assert_eq!(penalty(&state, broad, Tile::M7), -STRAIGHT_ROUTE_PENALTY);
    assert_eq!(penalty(&state, broad, Tile::M8), -STRAIGHT_ROUTE_PENALTY);
    assert_eq!(penalty(&state, broad, Tile::P7), 0.0);
    // Without the broad style it does nothing.
    assert_eq!(penalty(&state, None, Tile::M7), 0.0);

    // Another yaku prospect (a White pair) frees the pattern tiles.
    let mut white = state.clone();
    white.my_hand.truncate(9);
    white.my_hand.extend(tiles(&[Tile::Z5, Tile::Z5]));
    assert_eq!(penalty(&white, broad, Tile::M7), 0.0);
}

// --- Keeping a safe tile (#400) ---

#[test]
fn test_keep_safe_tile_is_off_by_default() {
    // #400: it measured weaker than playing without it.
    for level in [CpuLevel::Normal, CpuLevel::Strong] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        assert!(!config.uses(HeuristicGroup::KeepSafeTile), "{level:?}");
        let on = config.with_group(HeuristicGroup::KeepSafeTile);
        assert!(on.uses(HeuristicGroup::KeepSafeTile), "{level:?}");
        assert!(
            !on.without_heuristics().uses(HeuristicGroup::KeepSafeTile),
            "{level:?}"
        );
    }
}

#[test]
fn test_safe_tile_grade() {
    // #400: South's view; East and West discarded West and 5m, North 5m.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.my_hand = tiles(&[Tile::Z3, Tile::Z1, Tile::Z1, Tile::Z5, Tile::M5]);
    state.all_discards[0] = tiles(&[Tile::Z3, Tile::M5]);
    state.all_discards[2] = tiles(&[Tile::Z3, Tile::M5, Tile::Z5]);
    state.all_discards[3] = tiles(&[Tile::M5]);
    let grade = |state: &CpuGameState, tile: u32| {
        safe_tile_grade(state, &state.visible_tile_counts(), Tile::new(tile))
    };

    // Genbutsu against everyone, suit tile or not.
    assert_eq!(grade(&state, Tile::M5), Some(1));
    // West: our copy and two discards. East: our pair. White: ours and one.
    assert_eq!(grade(&state, Tile::Z3), Some(2));
    assert_eq!(grade(&state, Tile::Z1), Some(3));
    assert_eq!(grade(&state, Tile::Z5), Some(3));
    // A lone honour nobody has shown, and a suit tile only some discarded.
    assert_eq!(grade(&state, Tile::Z7), None);
    state.all_discards[3].clear();
    assert_eq!(grade(&state, Tile::M5), None);
}

#[test]
fn test_keep_safe_tile_penalty_guards_only_the_last_one() {
    // #400: two steps from tenpai, West (three visible) is the only safe
    // tile.
    let hand = [
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P3,
        Tile::P4,
        Tile::P6,
        Tile::P7,
        Tile::S5,
        Tile::S6,
        Tile::M7,
        Tile::M7,
        Tile::S1,
        Tile::Z3,
    ];
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.my_hand = tiles(&hand);
    state.my_drawn = Some(Tile::new(Tile::S9));
    state.all_discards[0] = tiles(&[Tile::Z3]);
    state.all_discards[2] = tiles(&[Tile::Z3]);
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let rest_without = |tile: u32| {
        let mut rest: Vec<u32> = hand.to_vec();
        rest.push(Tile::S9);
        let pos = rest.iter().position(|&t| t == tile).unwrap();
        rest.remove(pos);
        rest
    };
    let penalty = |state: &CpuGameState, tile: u32, ctx_attacking: bool| {
        let ctx = DiscardContext {
            state,
            config: &config,
            attacking: ctx_attacking,
        };
        keep_safe_tile_penalty(&ctx, &candidate_from(&rest_without(tile), tile, 1.0))
    };

    assert_eq!(penalty(&state, Tile::Z3, true), -KEEP_SAFE_TILE_PENALTY);
    assert_eq!(penalty(&state, Tile::S1, true), 0.0);
    // Folding is the defense's business.
    assert_eq!(penalty(&state, Tile::Z3, false), 0.0);

    // A second safe tile (1s as genbutsu against everyone) may go.
    let mut two_safe = state.clone();
    two_safe.all_discards[0].push(Tile::new(Tile::S1));
    two_safe.all_discards[2].push(Tile::new(Tile::S1));
    two_safe.all_discards[3] = tiles(&[Tile::S1]);
    assert_eq!(penalty(&two_safe, Tile::Z3, true), 0.0);

    // Once a riichi shows, keeping it for later is moot.
    let mut riichi = state.clone();
    riichi.player_riichi[3] = true;
    assert_eq!(penalty(&riichi, Tile::Z3, true), 0.0);
}

#[test]
fn test_keep_safe_tile_gives_way_to_tenpai() {
    // #400: discarding the safe tile reaches tenpai, so it goes.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.all_discards[0] = tiles(&[Tile::Z3]);
    state.all_discards[2] = tiles(&[Tile::Z3]);
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let tenpai_after = [
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::P7,
        Tile::S5,
        Tile::S6,
        Tile::S7,
        Tile::M7,
        Tile::M7,
    ];
    state.my_hand = tiles(&tenpai_after);
    state.my_drawn = Some(Tile::new(Tile::Z3));
    let candidate = candidate_from(&tenpai_after, Tile::Z3, 1.0);
    assert!(candidate.shanten.is_ready());
    assert_eq!(
        keep_safe_tile_penalty(&attack_ctx(&state, &config), &candidate),
        0.0
    );
}

// --- Live tiles in calls (#402) ---

#[test]
fn test_chi_waits_for_the_draw_counts_the_completing_tiles() {
    // #402: a closed two-sided shape has eight completing tiles; a closed
    // or edge shape has four at most, below LIVE_TILES_TO_WAIT.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    let waits = |state: &CpuGameState, called: u32, hand: [u32; 2]| {
        chi_waits_for_the_draw(state, Tile::new(called), hand.map(Tile::new))
    };
    assert!(waits(&state, Tile::P6, [Tile::P4, Tile::P5]));
    assert!(waits(&state, Tile::P3, [Tile::P5, Tile::P4]));
    assert!(!waits(&state, Tile::P5, [Tile::P4, Tile::P6]));
    assert!(!waits(&state, Tile::M3, [Tile::M1, Tile::M2]));
    assert!(!waits(&state, Tile::S7, [Tile::S8, Tile::S9]));

    // Three copies gone leave five.
    state.all_discards[0] = tiles(&[Tile::P3, Tile::P3, Tile::P6]);
    assert!(!waits(&state, Tile::P6, [Tile::P4, Tile::P5]));

    // An open hand calls whatever is left.
    state.all_discards[0].clear();
    state.player_melds[1] = vec![Meld {
        tiles: tiles(&[Tile::Z5, Tile::Z5, Tile::Z5]),
        category: MeldType::Pon,
        from: MeldFrom::Opposite,
        called_tile: None,
    }];
    assert!(!waits(&state, Tile::P6, [Tile::P4, Tile::P5]));
}

#[test]
fn test_judge_pon_refuses_a_call_with_no_live_tile_after_it() {
    // #402: with a White pon and a 1-2-3p chi, a 5s pon leaves 1m-1m-9m-9m
    // and Red: tenpai on 1m and 9m once Red goes, and every other 1m and
    // 9m is already discarded.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.my_hand = tiles(&[
        Tile::S5,
        Tile::S5,
        Tile::M1,
        Tile::M1,
        Tile::M9,
        Tile::M9,
        Tile::Z7,
    ]);
    state.player_melds[1] = vec![
        Meld {
            tiles: tiles(&[Tile::Z5, Tile::Z5, Tile::Z5]),
            category: MeldType::Pon,
            from: MeldFrom::Opposite,
            called_tile: None,
        },
        Meld {
            tiles: tiles(&[Tile::P1, Tile::P2, Tile::P3]),
            category: MeldType::Chi,
            from: MeldFrom::Previous,
            called_tile: None,
        },
    ];
    state.all_discards[2] = tiles(&[Tile::M1, Tile::M1, Tile::M9]);
    let default = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let live_tiles = default.clone().with_group(HeuristicGroup::LiveTileCalls);
    let judge = |state: &CpuGameState, config: &CpuConfig| {
        judge_pon(&CallContext { state, config }, Tile::new(Tile::S5))
    };

    // One 9m is still live.
    assert_eq!(judge(&state, &live_tiles), CallJudgement::Neutral);
    state.all_discards[2].push(Tile::new(Tile::M9));
    assert_eq!(judge(&state, &default), CallJudgement::Neutral);
    assert_eq!(judge(&state, &live_tiles), CallJudgement::Forbid);
}

#[test]
fn test_judge_chi_counts_only_live_waits_with_a_yaku_after_it() {
    // Review of #445: the 6s chi onto 5-7s is tenpai on 1s and 4s once
    // East goes, but only 4s gives All Simples. With every 4s gone the
    // live 1s cannot win, so nothing is left to win with.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.my_hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::P8,
        Tile::P8,
        Tile::S2,
        Tile::S3,
        Tile::S5,
        Tile::S7,
        Tile::Z1,
    ]);
    let live_tiles = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::LiveTileCalls);
    let judge = |state: &CpuGameState| {
        judge_chi(
            &CallContext {
                state,
                config: &live_tiles,
            },
            Tile::new(Tile::S6),
            [Tile::new(Tile::S5), Tile::new(Tile::S7)],
        )
    };

    assert_eq!(judge(&state), CallJudgement::Neutral);
    state.all_discards[2] = tiles(&[Tile::S4; 4]);
    assert_eq!(judge(&state), CallJudgement::Forbid);
}

// --- Final-hand riichi by placement (#428, off by default) ---

/// The issue's hand: 2-3-4m, 2-3-4p, 4-5-6p, 2s pair and 6-7s, waiting on
/// 5s-8s with All Simples and Pinfu, after discarding West.
const FINAL_ROUND_TENPAI: [u32; 13] = [
    Tile::M2,
    Tile::M3,
    Tile::M4,
    Tile::P2,
    Tile::P3,
    Tile::P4,
    Tile::P4,
    Tile::P5,
    Tile::P6,
    Tile::S2,
    Tile::S2,
    Tile::S6,
    Tile::S7,
];

/// South in the final hand of four, with South's score second in
/// `scores` order (East, South, West, North).
fn final_round_state(hand: &[u32], scores: [i32; 4]) -> CpuGameState {
    let mut state = riichi_state(hand, Tile::Z3);
    state.my_seat_wind = Wind::South;
    state.round_number = 3;
    state.total_rounds = 4;
    state.scores = scores;
    state
}

fn final_round_judgements(state: &CpuGameState) -> (RiichiJudgement, RiichiJudgement) {
    let default = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let final_round = default.clone().with_group(HeuristicGroup::FinalRoundRiichi);
    let judge = |config: &CpuConfig| judge_riichi(&CallContext { state, config }, None);
    (judge(&default), judge(&final_round))
}

#[test]
fn test_final_round_riichi_is_off_by_default() {
    for level in [CpuLevel::Normal, CpuLevel::Strong] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        assert!(!config.uses(HeuristicGroup::FinalRoundRiichi), "{level:?}");
    }
}

#[test]
fn test_estimate_ron_points_keeps_a_double_yakuman() {
    // Review of #446: a thirteen-sided Thirteen Orphans is a double
    // yakuman, which the rank alone counted as one.
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    let orphans = tiles(&[
        Tile::M1,
        Tile::M9,
        Tile::P1,
        Tile::P9,
        Tile::S1,
        Tile::S9,
        Tile::Z1,
        Tile::Z2,
        Tile::Z3,
        Tile::Z4,
        Tile::Z5,
        Tile::Z6,
        Tile::Z7,
    ]);
    let points = |state: &CpuGameState| {
        estimate_ron_points(state, &orphans, &[], Tile::M1, RiichiTiming::Never)
    };

    state.double_yakuman = true;
    assert_eq!(points(&state), Some(64000));
    state.double_yakuman = false;
    assert_eq!(points(&state), Some(32000));
    state.my_seat_wind = Wind::East;
    assert_eq!(points(&state), Some(48000));
}

#[test]
fn test_final_round_riichi_leader_stays_closed() {
    // #428: leading by 20,000, any win ends the game first, so riichi only
    // pays the deposit. The default CPU declares on the good wait (#169).
    let state = final_round_state(&FINAL_ROUND_TENPAI, [15000, 45000, 25000, 15000]);
    assert_eq!(
        final_round_judgements(&state),
        (RiichiJudgement::Declare, RiichiJudgement::Damaten)
    );

    // Before the final hand, the group does nothing.
    let mut earlier = state;
    earlier.round_number = 2;
    assert_eq!(
        final_round_judgements(&earlier),
        (RiichiJudgement::Declare, RiichiJudgement::Declare)
    );
}

#[test]
fn test_final_round_riichi_declares_when_only_riichi_climbs() {
    // #428: second, 10,000 behind, with three dora (2p, and the 2s pair).
    // A damaten win is a mangan, 8,000; with riichi it is a haneman,
    // 12,000, enough off anyone. The default CPU stays closed on the
    // mangan (#170).
    let mut state = final_round_state(&FINAL_ROUND_TENPAI, [35000, 25000, 20000, 20000]);
    state.dora_indicators = tiles(&[Tile::P1, Tile::S1]);
    assert_eq!(
        final_round_judgements(&state),
        (RiichiJudgement::Damaten, RiichiJudgement::Declare)
    );

    // Deposits on the table count: two leave the mangan level with the
    // leader, three put it ahead, so damaten is enough.
    state.riichi_sticks = 2;
    assert_eq!(final_round_judgements(&state).1, RiichiJudgement::Declare);
    state.riichi_sticks = 3;
    assert_eq!(final_round_judgements(&state).1, RiichiJudgement::Damaten);
}

#[test]
fn test_final_round_riichi_yakuless_leader_still_declares() {
    // #428: a leader without a yaku can only win with riichi (#168).
    let state = final_round_state(&NO_YAKU_TENPAI, [15000, 45000, 25000, 15000]);
    assert_eq!(
        final_round_judgements(&state),
        (RiichiJudgement::Declare, RiichiJudgement::Declare)
    );
}

// --- Hand value while far behind (#430, off by default) ---

#[test]
fn test_far_behind_value_passes_on_cheap_calls_from_the_second_half() {
    // #430: chi 4m with 2m3m leaves a cheap tanyao tenpai on 2-5p.
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::P3,
        Tile::P4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S6,
        Tile::S7,
        Tile::S7,
        Tile::S7,
        Tile::S8,
        Tile::P1,
    ]);
    let default = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let config = default.clone().with_group(HeuristicGroup::FarBehindValue);
    let judge_with =
        |config: &CpuConfig, round_number: usize, scores: [i32; 4], dora_indicator: Option<u32>| {
            let mut state = CpuGameState::new();
            state.my_seat_wind = Wind::South;
            state.total_rounds = 8;
            state.round_number = round_number;
            state.scores = scores;
            state.my_hand = hand.clone();
            state.dora_indicators = dora_indicator.map(Tile::new).into_iter().collect();
            let ctx = CallContext {
                state: &state,
                config,
            };
            judge_chi(
                &ctx,
                Tile::new(Tile::M4),
                [Tile::new(Tile::M2), Tile::new(Tile::M3)],
            )
        };
    let judge = |round_number: usize, scores: [i32; 4], dora_indicator: Option<u32>| {
        judge_with(&config, round_number, scores, dora_indicator)
    };
    let far_behind = [45000, 9000, 25000, 21000];

    // The group is off by default.
    assert!(!default.uses(HeuristicGroup::FarBehindValue));
    assert_eq!(
        judge_with(&default, 5, far_behind, None),
        CallJudgement::Neutral
    );

    assert_eq!(judge(5, [25000; 4], None), CallJudgement::Neutral);
    assert_eq!(judge(5, far_behind, None), CallJudgement::Forbid);
    // Early on, or with a dora (indicator 5p), the call is fine.
    assert_eq!(judge(1, far_behind, None), CallJudgement::Neutral);
    assert_eq!(judge(5, far_behind, Some(Tile::P5)), CallJudgement::Neutral);
}

#[test]
fn test_far_behind_value_weighs_hand_value_in_discards() {
    // #430: the bonus scales with the value kept, only far behind and
    // only while pushing.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let valuable = DiscardCandidate {
        estimated_value: 3.0,
        ..make_candidate(Tile::M5)
    };
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    assert_eq!(
        far_behind_value_bonus(&attack_ctx(&state, &config), &valuable),
        0.0
    );

    state.scores = [45000, 9000, 25000, 21000];
    assert_eq!(
        far_behind_value_bonus(&attack_ctx(&state, &config), &valuable),
        3.0 * FAR_BEHIND_VALUE_WEIGHT
    );
    let folding = DiscardContext {
        attacking: false,
        ..attack_ctx(&state, &config)
    };
    assert_eq!(far_behind_value_bonus(&folding, &valuable), 0.0);
}

#[test]
fn test_far_behind_value_discards_start_at_strong() {
    // Review of #447: only Strong estimates hand value, so at Normal the
    // bonus had nothing to weigh. The discard part runs from Strong up.
    let valuable = DiscardCandidate {
        estimated_value: 3.0,
        ..make_candidate(Tile::M5)
    };
    let mut state = CpuGameState::new();
    state.my_seat_wind = Wind::South;
    state.scores = [45000, 9000, 25000, 21000];
    let gain = |level: CpuLevel| {
        let default = CpuConfig::new(level, CpuPersonality::Balanced);
        let far_behind = default.clone().with_group(HeuristicGroup::FarBehindValue);
        discard_adjustment(&attack_ctx(&state, &far_behind), &valuable)
            - discard_adjustment(&attack_ctx(&state, &default), &valuable)
    };
    assert!(gain(CpuLevel::Normal).abs() < 1e-9);
    assert!((gain(CpuLevel::Strong) - 3.0 * FAR_BEHIND_VALUE_WEIGHT).abs() < 1e-9);
}

// --- Waiting for a better shape (#172, #420, off by default) ---

#[test]
fn test_good_shape_upgrade_draws_counts_real_upgrades() {
    // #420: the hand from the issue waits on 3s; only 5s turns it into
    // a two-sided wait (3-6s). Neighbours of complete sets do not count.
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::P6,
        Tile::P7,
        Tile::P8,
        Tile::S2,
        Tile::S4,
        Tile::S8,
        Tile::S8,
    ]);
    let mut visible = [0u8; 34];
    for t in &hand {
        visible[t.get() as usize] += 1;
    }
    assert_eq!(good_shape_upgrade_draws(&hand, &[], &visible), 4);

    // Seen copies are not live.
    visible[Tile::S5 as usize] += 3;
    assert_eq!(good_shape_upgrade_draws(&hand, &[], &visible), 1);

    // 46s waits on 5s; 3s and 7s each make a two-sided wait.
    let hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::P9,
        Tile::P9,
        Tile::S4,
        Tile::S6,
    ]);
    let mut visible = [0u8; 34];
    for t in &hand {
        visible[t.get() as usize] += 1;
    }
    assert_eq!(good_shape_upgrade_draws(&hand, &[], &visible), 8);
}

/// All Simples on a closed 4m wait: 3m and 5m with 6-7-8m. 2m, 6m and 9m
/// make two-sided waits, among other draws: 16 live upgrades.
const MANY_UPGRADES_TENPAI: [u32; 13] = [
    Tile::M3,
    Tile::M5,
    Tile::M6,
    Tile::M7,
    Tile::M8,
    Tile::P3,
    Tile::P4,
    Tile::P5,
    Tile::S2,
    Tile::S3,
    Tile::S4,
    Tile::S7,
    Tile::S7,
];

#[test]
fn test_tegawari_strong_waits_on_an_early_bad_shape_with_many_upgrades() {
    // #172: with the group on, Strong waits a turn on an early bad shape
    // that many draws improve. The group is off by default, and then the
    // early uncontested bad shape declares (#171).
    let mut state = riichi_state(&MANY_UPGRADES_TENPAI, Tile::Z4);
    let visible = state.visible_tile_counts();
    assert!(
        good_shape_upgrade_draws(&tiles(&MANY_UPGRADES_TENPAI), &[], &visible)
            >= TEGAWARI_MIN_UPGRADES
    );
    let judge = |state: &CpuGameState, level: CpuLevel, tegawari: bool| {
        let mut config = CpuConfig::new(level, CpuPersonality::Balanced);
        assert!(!config.uses(HeuristicGroup::Tegawari));
        if tegawari {
            config = config.with_group(HeuristicGroup::Tegawari);
        }
        judge_riichi(
            &CallContext {
                state,
                config: &config,
            },
            None,
        )
    };

    assert_eq!(
        judge(&state, CpuLevel::Strong, false),
        RiichiJudgement::Declare
    );
    assert_eq!(
        judge(&state, CpuLevel::Strong, true),
        RiichiJudgement::Damaten
    );
    // Strong only.
    assert_eq!(
        judge(&state, CpuLevel::Normal, true),
        RiichiJudgement::Declare
    );
    // From turn 7 on, it declares.
    state.all_discards[0] = vec![Tile::new(Tile::Z1); 6];
    assert_eq!(
        judge(&state, CpuLevel::Strong, true),
        RiichiJudgement::Declare
    );
}

/// The riichi verdict of a Strong CPU that answers riichi in `style`.
fn chase_judgement(state: &CpuGameState, style: ChaseRiichiStyle) -> RiichiJudgement {
    let config =
        CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced).with_chase_riichi(style);
    judge_riichi(
        &CallContext {
            state,
            config: &config,
        },
        None,
    )
}

/// `hand` with `drawn` to discard, after South's riichi, past our first
/// discard so that riichi is not a double riichi.
fn chase_state(hand: &[u32], drawn: u32) -> CpuGameState {
    let mut state = riichi_state(hand, drawn);
    state.player_riichi[1] = true;
    state.all_discards[0] = tiles(&[Tile::Z1]);
    state
}

#[test]
fn test_chase_riichi_styles_after_an_opponent_riichi() {
    use ChaseRiichiStyle as S;
    use RiichiJudgement::{Damaten, Declare};
    // Tanyao and pinfu waiting on 3m/6m: a good shape, 3 han with riichi.
    let good = chase_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    // Tanyao alone on a closed 7m wait.
    let bad = chase_state(&CHEAP_KANCHAN_TENPAI, Tile::Z3);
    // Two dora on the 8s pair: 4 han 30 fu, a mangan by rounding up even
    // without riichi.
    let mut mangan = good.clone();
    mangan.dora_indicators = vec![Tile::new(Tile::S7)];

    let cases = [
        (S::Always, [Declare, Declare, Declare]),
        (S::Damaten, [Damaten, Damaten, Damaten]),
        (S::Mangan, [Damaten, Damaten, Declare]),
        (S::GoodShape, [Declare, Damaten, Declare]),
        (S::GoodShapeOrMangan, [Declare, Damaten, Declare]),
        // Equal scores: neither first nor last alone.
        (S::NotTop, [Declare, Declare, Declare]),
        (S::Last, [Damaten, Damaten, Damaten]),
    ];
    for (style, expected) in cases {
        let got = [&good, &bad, &mangan].map(|state| chase_judgement(state, style));
        assert_eq!(got, expected, "{style:?}");
    }
}

#[test]
fn test_chase_riichi_reads_first_and_last_place() {
    let mut state = chase_state(&GOOD_SHAPE_TENPAI, Tile::Z3);
    state.scores = [30000, 25000, 25000, 20000];
    assert_eq!(
        chase_judgement(&state, ChaseRiichiStyle::NotTop),
        RiichiJudgement::Damaten
    );
    assert_eq!(
        chase_judgement(&state, ChaseRiichiStyle::Last),
        RiichiJudgement::Damaten
    );
    state.scores = [18000, 25000, 25000, 32000];
    assert_eq!(
        chase_judgement(&state, ChaseRiichiStyle::NotTop),
        RiichiJudgement::Declare
    );
    assert_eq!(
        chase_judgement(&state, ChaseRiichiStyle::Last),
        RiichiJudgement::Declare
    );
}

#[test]
fn test_chase_riichi_keeps_the_yakuless_and_dead_wait_rules() {
    // A yakuless hand still declares (#168), even in the damaten style.
    let yakuless = chase_state(&NO_YAKU_TENPAI, Tile::Z1);
    assert_eq!(
        chase_judgement(&yakuless, ChaseRiichiStyle::Damaten),
        RiichiJudgement::Declare
    );
    // With every 7m visible, nothing is left to win on (#419).
    let mut dead = chase_state(&CHEAP_KANCHAN_TENPAI, Tile::Z3);
    dead.all_discards[2] = tiles(&[Tile::M7, Tile::M7, Tile::M7, Tile::M7]);
    assert_eq!(
        chase_judgement(&dead, ChaseRiichiStyle::Always),
        RiichiJudgement::Damaten
    );
}

#[test]
fn test_chase_riichi_waits_for_an_opponent_riichi() {
    // Without an opponent's riichi, the style changes nothing.
    let state = riichi_state(&CHEAP_KANCHAN_TENPAI, Tile::Z3);
    let default = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let expected = judge_riichi(
        &CallContext {
            state: &state,
            config: &default,
        },
        None,
    );
    for style in [ChaseRiichiStyle::Always, ChaseRiichiStyle::Damaten] {
        assert_eq!(chase_judgement(&state, style), expected, "{style:?}");
    }
}

#[test]
fn test_chase_riichi_mangan_counts_a_double_riichi() {
    // Review of #455: South's first draw after East's riichi. Tanyao, one
    // dora and riichi on the closed 7m wait is 3 han 40 fu; a double
    // riichi makes it 4 han, a mangan.
    let mut state = riichi_state(&CHEAP_KANCHAN_TENPAI, Tile::Z3);
    state.my_seat_wind = Wind::South;
    state.player_riichi[0] = true;
    state.all_discards[0] = tiles(&[Tile::Z1]);
    state.dora_indicators = tiles(&[Tile::M1]);
    assert!(state.riichi_would_be_double());
    for style in [
        ChaseRiichiStyle::Mangan,
        ChaseRiichiStyle::GoodShapeOrMangan,
    ] {
        assert_eq!(
            chase_judgement(&state, style),
            RiichiJudgement::Declare,
            "{style:?}"
        );
    }

    // Past our first discard, or after a call, riichi is one han.
    let mut later = state.clone();
    later.all_discards[1] = tiles(&[Tile::Z2]);
    let mut called = state.clone();
    called.player_melds[2] = vec![pon_meld(Tile::Z5)];
    for state in [later, called] {
        assert!(!state.riichi_would_be_double());
        assert_eq!(
            chase_judgement(&state, ChaseRiichiStyle::Mangan),
            RiichiJudgement::Damaten
        );
    }
}

#[test]
fn test_chase_riichi_mangan_skips_a_wait_held_four_times() {
    // Review of #455: 1111234m 123p 123s waits on 1m and 4m, but all four
    // 1m are in the hand. On 4m, riichi, the mixed triple sequence and
    // the 2p dora make 4 han 40 fu, a mangan.
    let hand = [
        Tile::M1,
        Tile::M1,
        Tile::M1,
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P1,
        Tile::P2,
        Tile::P3,
        Tile::S1,
        Tile::S2,
        Tile::S3,
    ];
    let mut state = chase_state(&hand, Tile::Z3);
    state.dora_indicators = tiles(&[Tile::P1]);
    for (style, expected) in [
        (ChaseRiichiStyle::Mangan, RiichiJudgement::Declare),
        (
            ChaseRiichiStyle::GoodShapeOrMangan,
            RiichiJudgement::Declare,
        ),
        // Three live 4m are not a good shape.
        (ChaseRiichiStyle::GoodShape, RiichiJudgement::Damaten),
    ] {
        assert_eq!(chase_judgement(&state, style), expected, "{style:?}");
    }
}

#[test]
fn test_chase_riichi_yakuless_on_the_live_waits_declares() {
    // Review of #455: 23455m 456p 678s 55z waits on 5m and 5z. Only the
    // dead 5z carries a yaku (white dragon); on 5m the pair of whites
    // breaks All Simples, so riichi is the only way to win.
    let hand = [
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::M5,
        Tile::M5,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S6,
        Tile::S7,
        Tile::S8,
        Tile::Z5,
        Tile::Z5,
    ];
    let mut state = chase_state(&hand, Tile::Z3);
    state.all_discards[2] = tiles(&[Tile::Z5, Tile::Z5]);
    for style in [ChaseRiichiStyle::Damaten, ChaseRiichiStyle::Last] {
        assert_eq!(
            chase_judgement(&state, style),
            RiichiJudgement::Declare,
            "{style:?}"
        );
    }
    // With a white dragon left to win on, the hand has a yaku.
    state.all_discards[2] = tiles(&[Tile::Z5]);
    assert_eq!(
        chase_judgement(&state, ChaseRiichiStyle::Damaten),
        RiichiJudgement::Damaten
    );
}

/// 34m 67m 456p 789p 34s 99s with the 9s drawn: 34m or 67m must go, and
/// either leaves 16 tiles of acceptance (#454).
const TWO_SIDED_CHOICE: [u32; 13] = [
    Tile::M3,
    Tile::M4,
    Tile::M6,
    Tile::M7,
    Tile::P4,
    Tile::P5,
    Tile::P6,
    Tile::P7,
    Tile::P8,
    Tile::P9,
    Tile::S3,
    Tile::S4,
    Tile::S9,
];

/// The Strong CPU's discard from `hand` plus a drawn 9s, under `indicator`.
fn dora_acceptance_discard(hand: &[u32], indicator: u32, config: &CpuConfig) -> TileType {
    use crate::cpu::evaluator::{evaluate_discards, select_best_discard};
    let mut state = riichi_state(hand, Tile::S9);
    state.dora_indicators = vec![Tile::new(indicator)];
    let candidates = evaluate_discards(&state, config);
    select_best_discard(&candidates, config, true, &state)
        .expect("a discard")
        .get()
}

#[test]
fn test_dora_acceptance_keeps_the_shape_that_draws_dora() {
    // #454: with 2m dora, 34m stays and 67m goes; with 8m dora, the
    // reverse. Without the group the tie goes to the first tile in hand
    // order, whatever the dora.
    let default = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let without = default
        .clone()
        .without_group(HeuristicGroup::PointsAhead)
        .without_group(HeuristicGroup::ShapeUpgrades);
    let config = without.clone().with_group(HeuristicGroup::DoraAcceptance);
    let mut reordered = TWO_SIDED_CHOICE;
    reordered[..4].copy_from_slice(&[Tile::M6, Tile::M7, Tile::M3, Tile::M4]);
    for hand in [TWO_SIDED_CHOICE, reordered] {
        let from_67 = dora_acceptance_discard(&hand, Tile::M1, &config);
        assert!(matches!(from_67, Tile::M6 | Tile::M7), "dora 2m: {from_67}");
        let from_34 = dora_acceptance_discard(&hand, Tile::M7, &config);
        assert!(matches!(from_34, Tile::M3 | Tile::M4), "dora 8m: {from_34}");
    }

    // Off by default.
    assert!(!default.uses(HeuristicGroup::DoraAcceptance));
    assert_eq!(
        dora_acceptance_discard(&TWO_SIDED_CHOICE, Tile::M1, &without),
        Tile::M3
    );
    assert_eq!(
        dora_acceptance_discard(&reordered, Tile::M1, &without),
        Tile::M6
    );

    // This close to tenpai, the points of the wins say the same by default.
    for hand in [TWO_SIDED_CHOICE, reordered] {
        let from_67 = dora_acceptance_discard(&hand, Tile::M1, &default);
        assert!(matches!(from_67, Tile::M6 | Tile::M7), "dora 2m: {from_67}");
        let from_34 = dora_acceptance_discard(&hand, Tile::M7, &default);
        assert!(matches!(from_34, Tile::M3 | Tile::M4), "dora 8m: {from_34}");
    }
}

#[test]
fn test_dora_acceptance_counts_only_live_draws_that_advance() {
    // #454: discarding 6m leaves 34m, which a 2m advances: 4 live dora,
    // worth 4 more acceptance tiles at Balanced's speed weight.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let mut state = riichi_state(&TWO_SIDED_CHOICE, Tile::S9);
    state.dora_indicators = vec![Tile::new(Tile::M1)];
    let bonus = |state: &CpuGameState, tile: u32, attacking: bool| {
        let ctx = DiscardContext {
            state,
            config: &config,
            attacking,
        };
        let candidate = crate::cpu::evaluator::evaluate_discards(state, &config)
            .into_iter()
            .find(|c| c.tile.get() == tile)
            .expect("a candidate");
        dora_acceptance_bonus(&ctx, &candidate)
    };
    let per_tile = DORA_ACCEPTANCE_WEIGHT * config.params.speed_weight;
    assert_eq!(bonus(&state, Tile::M6, true), 4.0 * per_tile);
    // Discarding 3m leaves 4m, which a 2m does not advance.
    assert_eq!(bonus(&state, Tile::M3, true), 0.0);
    // Dora already seen are not drawn.
    state.all_discards[1] = tiles(&[Tile::M2, Tile::M2, Tile::M2]);
    assert_eq!(bonus(&state, Tile::M6, true), per_tile);
    // While defending, safety alone decides.
    assert_eq!(bonus(&state, Tile::M6, false), 0.0);
}

/// 129m 1239p 19s ESWN with a 3m drawn, East's seventh turn, all four
/// red dragons discarded: Thirteen Orphans is 3-shanten but dead (#161),
/// the standard form 4-shanten (#460, PR #461 review).
fn dead_orphans_state() -> CpuGameState {
    let mut state = drawn_hand(
        &[
            Tile::M1,
            Tile::M2,
            Tile::M9,
            Tile::P1,
            Tile::P2,
            Tile::P3,
            Tile::P9,
            Tile::S1,
            Tile::S9,
            Tile::Z1,
            Tile::Z2,
            Tile::Z3,
            Tile::Z4,
        ],
        Tile::M3,
    );
    state.all_discards[0] = tiles(&[Tile::M5, Tile::M6, Tile::P5, Tile::P6, Tile::S5, Tile::S6]);
    state.all_discards[1] = tiles(&[Tile::Z7, Tile::Z7]);
    state.all_discards[2] = tiles(&[Tile::Z7]);
    state.all_discards[3] = tiles(&[Tile::Z7]);
    state.dora_indicators = vec![Tile::new(Tile::S3)];
    state.scores = [25000; 4];
    state.remaining_tiles = 46;
    state
}

#[test]
fn test_rule_off_still_gives_up_dead_thirteen_orphans() {
    // #460: with #154's rule off, breaking 123m keeps the dead Thirteen
    // Orphans at 3-shanten but takes the standard form to 5. Ranking by
    // the closer of the standard form and seven pairs still penalizes it.
    let state = dead_orphans_state();
    assert_eq!(
        preferred_route(&state, true),
        (Form::Normal, RouteRule::FewPairs)
    );
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    assert!(!config.uses(HeuristicGroup::FewPairsStandard));
    let ctx = attack_ctx(&state, &config);
    assert_eq!(route_lock_bonus(&ctx, &make_candidate(Tile::M2)), -200.0);
    assert_eq!(route_lock_bonus(&ctx, &make_candidate(Tile::Z2)), 0.0);
}

#[test]
fn test_dead_thirteen_orphans_hand_keeps_its_sequences() {
    // #460 (PR #461 review): the default CPU broke 123m for the dead
    // Thirteen Orphans once #154's rule was off.
    use crate::cpu::evaluator::{evaluate_discards, select_best_discard};
    let state = dead_orphans_state();
    for level in [CpuLevel::Normal, CpuLevel::Strong] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        let candidates = evaluate_discards(&state, &config);
        let discard = select_best_discard(&candidates, &config, true, &state)
            .expect("a discard")
            .get();
        assert!(
            ![Tile::M1, Tile::M2, Tile::M3, Tile::P1, Tile::P2, Tile::P3].contains(&discard),
            "{level:?} broke a sequence with {discard}"
        );
    }
}

#[test]
fn test_thirteen_orphans_give_up_is_recorded_under_route_lock_only() {
    // #460 (PR #461 review): giving up a dead Thirteen Orphans costs the
    // same with a rule's group on or off, so it is RouteLock's say, not
    // the rule's (#410). Breaking 123m in the dead-orphans hand under
    // #154, and breaking a stiff pair under #156 with 1199m 1199p 19s ESW
    // and North drawn, show it for both kinds of route.
    let mut stiff = dead_orphans_state();
    stiff.my_hand = tiles(&[
        Tile::M1,
        Tile::M1,
        Tile::M9,
        Tile::M9,
        Tile::P1,
        Tile::P1,
        Tile::P9,
        Tile::P9,
        Tile::S1,
        Tile::S9,
        Tile::Z1,
        Tile::Z2,
        Tile::Z3,
    ]);
    stiff.my_drawn = Some(Tile::new(Tile::Z4));
    let route_lock = [fixed_bonus_heuristic(
        "follow-hand-route",
        HeuristicGroup::RouteLock,
        route_lock_bonus,
    )];
    let default = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    for (state, rule, group, tile, penalty) in [
        (
            dead_orphans_state(),
            RouteRule::FewPairs,
            HeuristicGroup::FewPairsStandard,
            Tile::M2,
            -200.0,
        ),
        (
            stiff,
            RouteRule::StiffPairs,
            HeuristicGroup::StiffSevenPairs,
            Tile::M1,
            -100.0,
        ),
    ] {
        assert_eq!(preferred_route(&state, true).1, rule);
        for config in [
            default.clone().with_group(group),
            default.clone().without_group(group),
        ] {
            let ctx = attack_ctx(&state, &config);
            take_applied_groups();
            assert_eq!(
                discard_adjustment_with(&route_lock, &ctx, &make_candidate(tile)),
                penalty,
                "{group:?}"
            );
            assert_eq!(
                take_applied_groups(),
                group_bit(HeuristicGroup::RouteLock),
                "{group:?}"
            );
        }
    }
}

/// The discard a CPU picks from 13 tiles and a draw while pushing.
fn pushing_discard(hand: &[TileType; 14], config: &CpuConfig) -> Tile {
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&hand[..13]);
    state.my_drawn = Some(Tile::new(hand[13]));
    // An empty wall would make this the last discard, where safety decides.
    state.remaining_tiles = 69;
    let candidates = evaluate_discards(&state, config);
    select_best_discard(&candidates, config, true, &state).expect("there are candidates")
}

#[test]
fn test_a_standard_route_keeps_its_pairs_and_cuts_a_lone_honour() {
    // #460: 113m7m 1348p 11s ESSC. The route is the standard form, four
    // steps away whether 1m or an honour goes, but cutting 1m used to look
    // far wider, since keeping every pair counted only seven-pairs draws.
    let hand = [
        Tile::M1,
        Tile::M1,
        Tile::M3,
        Tile::M7,
        Tile::P1,
        Tile::P3,
        Tile::P4,
        Tile::P8,
        Tile::S1,
        Tile::S1,
        Tile::Z1,
        Tile::Z2,
        Tile::Z2,
        Tile::Z7,
    ];
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::RouteAcceptance)
        .with_group(HeuristicGroup::FewPairsStandard);
    let cut = pushing_discard(&hand, &config).get();
    assert!([Tile::Z1, Tile::Z7].contains(&cut), "cut {cut}");

    let without = config.without_group(HeuristicGroup::RouteAcceptance);
    assert_eq!(pushing_discard(&hand, &without).get(), Tile::M1);
}

#[test]
fn test_route_acceptance_leaves_a_hand_without_a_second_form_alone() {
    // #460: far from seven pairs, the base count is already the route's.
    let hand = [
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::M6,
        Tile::M7,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::S5,
        Tile::S6,
        Tile::S8,
        Tile::S8,
        Tile::Z1,
        Tile::P9,
    ];
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&hand[..13]);
    state.my_drawn = Some(Tile::new(hand[13]));
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::RouteAcceptance)
        .with_group(HeuristicGroup::FewPairsStandard);
    let ctx = attack_ctx(&state, &config);
    for candidate in evaluate_discards(&state, &config) {
        assert_eq!(route_acceptance_bonus(&ctx, &candidate), 0.0);
    }
}

#[test]
fn test_route_acceptance_needs_the_route() {
    // #460: without the lock, or the rule that picks the route, the CPU
    // follows the nearest form and must count the tiles toward that one.
    let hand = [
        Tile::M1,
        Tile::M1,
        Tile::M3,
        Tile::M7,
        Tile::P1,
        Tile::P3,
        Tile::P4,
        Tile::P8,
        Tile::S1,
        Tile::S1,
        Tile::Z1,
        Tile::Z2,
        Tile::Z2,
        Tile::Z7,
    ];
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&hand[..13]);
    state.my_drawn = Some(Tile::new(hand[13]));
    let full = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::RouteAcceptance)
        .with_group(HeuristicGroup::FewPairsStandard);
    let adjusts = |config: &CpuConfig| {
        let ctx = attack_ctx(&state, config);
        evaluate_discards(&state, config)
            .iter()
            .any(|candidate| route_acceptance_bonus(&ctx, candidate) != 0.0)
    };
    assert!(adjusts(&full));
    for group in [HeuristicGroup::RouteLock, HeuristicGroup::FewPairsStandard] {
        assert!(!adjusts(&full.clone().without_group(group)), "{group:?}");
    }
}

#[test]
fn test_route_acceptance_ignores_draws_for_a_dead_thirteen_orphans() {
    // #460: with #154's rule off, the route is the closer of the standard
    // form and seven pairs. After a 2m discard the base count holds only
    // draws for the given-up Thirteen Orphans; the standard form has more.
    let state = dead_orphans_state();
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::RouteAcceptance);
    let ctx = attack_ctx(&state, &config);
    let candidate = evaluate_discards(&state, &config)
        .into_iter()
        .find(|c| c.tile.get() == Tile::M2)
        .expect("2m is a candidate");
    let closer = |hand: &Hand| shanten_along(hand, None);
    let remaining = tiles_after_discard(&state, candidate.tile).expect("2m is in the hand");
    let target = closer(&Hand::new(remaining.clone(), None));
    assert!(target > candidate.shanten);
    let along = count_acceptance_by(
        &remaining,
        &[],
        &state.visible_tile_counts(),
        target,
        closer,
    );
    assert_ne!(along, candidate.acceptance_count);
    assert_eq!(
        route_acceptance_bonus(&ctx, &candidate),
        (f64::from(along) - f64::from(candidate.acceptance_count)) * config.params.speed_weight
    );
}

#[test]
fn test_route_acceptance_is_off_by_default() {
    // #460
    let default = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    assert!(!default.uses(HeuristicGroup::RouteAcceptance));
}

/// 468m 23445788p 247s, 2-shanten: 4m leaves 15 tiles to draw, 7s 19.
fn closed_shape_or_wide_hand() -> CpuGameState {
    riichi_state(
        &[
            Tile::M4,
            Tile::M6,
            Tile::M8,
            Tile::P2,
            Tile::P3,
            Tile::P4,
            Tile::P4,
            Tile::P5,
            Tile::P7,
            Tile::P8,
            Tile::P8,
            Tile::S2,
            Tile::S4,
        ],
        Tile::S7,
    )
}

#[test]
fn test_near_tenpai_the_wider_discard_beats_a_shape_preference() {
    let mut state = closed_shape_or_wide_hand();
    state.dora_indicators = vec![Tile::new(Tile::P2)];
    // The rules that look further ahead prefer the same discard here.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::SecondAcceptance)
        .without_group(HeuristicGroup::PointsAhead);
    let discard = |config: &CpuConfig| {
        let candidates = crate::cpu::evaluator::evaluate_discards(&state, config);
        crate::cpu::evaluator::select_best_discard(&candidates, config, true, &state)
            .map(|t| t.get())
    };
    assert_eq!(discard(&config), Some(Tile::S7));
    let without = config.without_group(HeuristicGroup::NearTenpaiAcceptance);
    assert_eq!(discard(&without), Some(Tile::M4));
}

#[test]
fn test_near_tenpai_acceptance_stops_at_two_steps_and_while_folding() {
    let state = closed_shape_or_wide_hand();
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let candidates = crate::cpu::evaluator::evaluate_discards(&state, &config);
    let bonus = |candidate: &DiscardCandidate, attacking: bool| {
        let ctx = DiscardContext {
            state: &state,
            config: &config,
            attacking,
        };
        near_tenpai_acceptance_bonus(&ctx, candidate)
    };
    let (near, far): (Vec<_>, Vec<_>) = candidates.iter().partition(|c| c.shanten.as_i32() <= 2);
    assert!(!near.is_empty() && !far.is_empty());
    for candidate in near {
        let tiles = f64::from(candidate.acceptance_count);
        assert_eq!(
            bonus(candidate, true),
            tiles * NEAR_TENPAI_ACCEPTANCE_WEIGHT
        );
        // While defending, safety alone decides.
        assert_eq!(bonus(candidate, false), 0.0);
    }
    // Farther out the many tiles accepted could outbid a shanten step.
    for candidate in far {
        assert!(candidate.acceptance_count > 0);
        assert_eq!(bonus(candidate, true), 0.0);
    }
}

#[test]
fn test_near_tenpai_acceptance_counts_along_the_route() {
    // PR #465 review: 1199m 1199p 23467s East keeps to seven pairs. With
    // RouteAcceptance on, East (dora) and 3s leave the same draws along that
    // route, so the bonus must not add the standard form's draws back.
    let mut state = riichi_state(
        &[
            Tile::M1,
            Tile::M1,
            Tile::M9,
            Tile::M9,
            Tile::P1,
            Tile::P1,
            Tile::P9,
            Tile::P9,
            Tile::S2,
            Tile::S3,
            Tile::S4,
            Tile::S6,
            Tile::S7,
        ],
        Tile::Z1,
    );
    state.dora_indicators = vec![Tile::new(Tile::Z4)];
    state.remaining_tiles = 69;
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::RouteAcceptance);
    let ctx = attack_ctx(&state, &config);
    let candidates = evaluate_discards(&state, &config);
    let find = |tile: u32| {
        candidates
            .iter()
            .find(|c| c.tile.get() == tile)
            .expect("a candidate")
    };
    let (east, three) = (find(Tile::Z1), find(Tile::S3));
    assert_ne!(east.acceptance_count, three.acceptance_count);
    let expected = 15.0 * NEAR_TENPAI_ACCEPTANCE_WEIGHT;
    assert_eq!(near_tenpai_acceptance_bonus(&ctx, east), expected);
    assert_eq!(near_tenpai_acceptance_bonus(&ctx, three), expected);
    let discard = crate::cpu::evaluator::select_best_discard(&candidates, &config, true, &state);
    assert_eq!(discard.map(|t| t.get()), Some(Tile::S3));
}

#[test]
fn test_near_tenpai_acceptance_cuts_off_by_the_routes_shanten() {
    // PR #465 review: where the route is farther than the nearest form, its
    // own shanten decides whether the hand is near tenpai.
    // Eleven kinds of terminals and honours, but every red dragon is gone:
    // Thirteen Orphans is 2-shanten and given up (#161).
    let mut state = riichi_state(
        &[
            Tile::M1,
            Tile::M9,
            Tile::P1,
            Tile::P9,
            Tile::S1,
            Tile::S9,
            Tile::Z1,
            Tile::Z2,
            Tile::Z3,
            Tile::Z4,
            Tile::Z5,
            Tile::M5,
            Tile::P5,
        ],
        Tile::S5,
    );
    state.all_discards[1] = tiles(&[Tile::Z7; 4]);
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::RouteAcceptance);
    let ctx = attack_ctx(&state, &config);
    let mut farther = 0;
    for candidate in evaluate_discards(&state, &config) {
        let remaining = tiles_after_discard(&state, candidate.tile).expect("a tile in the hand");
        let route = shanten_along(&Hand::new(remaining, None), None);
        if candidate.shanten.as_i32() <= NEAR_TENPAI_SHANTEN && route.as_i32() > NEAR_TENPAI_SHANTEN
        {
            farther += 1;
            assert_eq!(near_tenpai_acceptance_bonus(&ctx, &candidate), 0.0);
        }
    }
    assert!(farther > 0);
}

#[test]
fn test_second_acceptance_picks_the_wider_next_hand_between_equal_discards() {
    // Discarding 7m or 3p from 1234579m 35789p 56s leaves 46 draws each,
    // two steps from tenpai, but those after 3p leave the wider hands. The
    // order of the hand used to decide.
    let mut state = riichi_state(
        &[
            Tile::M1,
            Tile::M2,
            Tile::M3,
            Tile::M4,
            Tile::M5,
            Tile::M7,
            Tile::M9,
            Tile::P3,
            Tile::P5,
            Tile::P7,
            Tile::P8,
            Tile::P9,
            Tile::S5,
        ],
        Tile::S6,
    );
    state.dora_indicators = vec![Tile::new(Tile::Z3)];
    // The points ahead prefer the same discard here.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::PointsAhead);
    let candidates = evaluate_discards(&state, &config);
    let find = |tile: u32| {
        candidates
            .iter()
            .find(|c| c.tile.get() == tile)
            .expect("a candidate")
    };
    let (seven, three) = (find(Tile::M7), find(Tile::P3));
    assert_eq!(seven.acceptance_count, three.acceptance_count);
    let ctx = attack_ctx(&state, &config);
    assert!(second_acceptance_bonus(&ctx, three) > second_acceptance_bonus(&ctx, seven));

    let discard = |config: &CpuConfig| {
        crate::cpu::evaluator::select_best_discard(&candidates, config, true, &state)
            .map(|t| t.get())
    };
    assert_eq!(discard(&config), Some(Tile::P3));
    let without = config
        .clone()
        .without_group(HeuristicGroup::SecondAcceptance);
    assert_eq!(discard(&without), Some(Tile::M7));
}

#[test]
fn test_second_acceptance_is_for_attacking_discards_near_tenpai_that_keep_the_shanten() {
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let two_steps = closed_shape_or_wide_hand();
    // 147m 258p 369s 1234z +5z: far from anything.
    let far = riichi_state(
        &[
            Tile::M1,
            Tile::M4,
            Tile::M7,
            Tile::P2,
            Tile::P5,
            Tile::P8,
            Tile::S3,
            Tile::S6,
            Tile::S9,
            Tile::Z1,
            Tile::Z2,
            Tile::Z3,
            Tile::Z4,
        ],
        Tile::Z5,
    );
    // 123m 456m 23p 67s 99s 1z +1p: tenpai without East.
    let tenpai = riichi_state(
        &[
            Tile::M1,
            Tile::M2,
            Tile::M3,
            Tile::M4,
            Tile::M5,
            Tile::M6,
            Tile::P2,
            Tile::P3,
            Tile::S6,
            Tile::S7,
            Tile::S9,
            Tile::S9,
            Tile::Z1,
        ],
        Tile::P1,
    );
    for (state, nearest) in [(&two_steps, 2), (&far, 6), (&tenpai, 0)] {
        let candidates = evaluate_discards(state, &config);
        let shanten = candidates.iter().map(|c| c.shanten.as_i32()).min();
        assert_eq!(shanten, Some(nearest));
        for candidate in &candidates {
            let ctx = attack_ctx(state, &config);
            let bonus = second_acceptance_bonus(&ctx, candidate);
            let expected = nearest == 2 && candidate.shanten.as_i32() == 2;
            assert_eq!(bonus > 0.0, expected, "{}", candidate.tile);
            // While defending, safety alone decides.
            let folding = DiscardContext {
                attacking: false,
                ..ctx
            };
            assert_eq!(second_acceptance_bonus(&folding, candidate), 0.0);
        }
    }
}

#[test]
fn test_second_acceptance_counts_along_the_route() {
    // As for the first acceptance (PR #465 review): 1199m 1199p 23467s East
    // keeps to seven pairs, where East and 3s leave the same hands. Each of
    // the five single tiles has three left, and then three singles remain.
    let mut state = riichi_state(
        &[
            Tile::M1,
            Tile::M1,
            Tile::M9,
            Tile::M9,
            Tile::P1,
            Tile::P1,
            Tile::P9,
            Tile::P9,
            Tile::S2,
            Tile::S3,
            Tile::S4,
            Tile::S6,
            Tile::S7,
        ],
        Tile::Z1,
    );
    state.dora_indicators = vec![Tile::new(Tile::Z4)];
    state.remaining_tiles = 69;
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::RouteAcceptance);
    let ctx = attack_ctx(&state, &config);
    let expected = f64::from(5 * 3 * (3 * 3)) * TWO_STEP_SECOND_ACCEPTANCE_WEIGHT;
    for candidate in evaluate_discards(&state, &config) {
        if [Tile::Z1, Tile::S3].contains(&candidate.tile.get()) {
            assert_eq!(second_acceptance_bonus(&ctx, &candidate), expected);
        }
    }
}

#[test]
fn test_points_ahead_keep_the_draw_that_completes_a_yaku() {
    // 23455668m 678p 468s: 8m and 4s leave the same draws and waits, but
    // only 4s keeps 678 in all three suits.
    let mut state = riichi_state(
        &[
            Tile::M2,
            Tile::M3,
            Tile::M4,
            Tile::M5,
            Tile::M6,
            Tile::M6,
            Tile::M8,
            Tile::P6,
            Tile::P7,
            Tile::P8,
            Tile::S4,
            Tile::S6,
            Tile::S8,
        ],
        Tile::M5,
    );
    state.scores = [25000; 4];
    state.dora_indicators = vec![Tile::new(Tile::Z3)];
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::ShapeUpgrades);
    let ctx = attack_ctx(&state, &config);
    let candidates = evaluate_discards(&state, &config);
    let find = |tile: u32| {
        candidates
            .iter()
            .find(|c| c.tile.get() == tile)
            .expect("a candidate")
    };
    let (eight, four) = (find(Tile::M8), find(Tile::S4));
    assert_eq!(eight.acceptance_count, four.acceptance_count);
    assert_eq!(
        second_acceptance_bonus(&ctx, eight),
        second_acceptance_bonus(&ctx, four)
    );
    let bonuses = points_ahead_bonuses(&ctx, &[four.clone(), eight.clone()]);
    assert!(bonuses[0] > bonuses[1]);

    let discard = |config: &CpuConfig| {
        crate::cpu::evaluator::select_best_discard(&candidates, config, true, &state)
            .map(|t| t.get())
    };
    assert_eq!(discard(&config), Some(Tile::S4));
    let without = config.clone().without_group(HeuristicGroup::PointsAhead);
    assert_eq!(discard(&without), Some(Tile::M8));

    // PR #468 review: with 4 tiles left, our next draw is the last tile, so
    // no one discards into the tenpai it makes.
    for (remaining_tiles, tile) in [(5, Tile::S4), (4, Tile::M8)] {
        state.remaining_tiles = remaining_tiles;
        let candidates = evaluate_discards(&state, &config);
        let discard = select_best_discard(&candidates, &config, true, &state);
        assert_eq!(discard.map(|t| t.get()), Some(tile), "{remaining_tiles}");
    }
}

#[test]
fn test_one_step_from_tenpai_keeps_the_tile_that_can_better_the_shape() {
    // 13457m 67p 12567s and a pair of South: neither 1m nor 7m draws anything
    // useful, but 2m makes a wait on two sides of 12345m, and 6m one on three
    // of 34567m.
    let mut state = riichi_state(
        &[
            Tile::M7,
            Tile::M1,
            Tile::M3,
            Tile::M4,
            Tile::M5,
            Tile::P6,
            Tile::P7,
            Tile::S1,
            Tile::S2,
            Tile::S5,
            Tile::S6,
            Tile::S7,
            Tile::Z2,
        ],
        Tile::Z2,
    );
    state.scores = [25000; 4];
    state.dora_indicators = vec![Tile::new(Tile::Z3)];
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let candidates = evaluate_discards(&state, &config);
    let of = |tile: u32| {
        candidates
            .iter()
            .position(|c| c.tile.get() == tile)
            .expect("a candidate")
    };
    let (one, seven) = (of(Tile::M1), of(Tile::M7));
    assert_eq!(
        candidates[seven].acceptance_count,
        candidates[one].acceptance_count
    );
    let bonuses = shape_upgrade_bonuses(&attack_ctx(&state, &config), &candidates);
    assert!(bonuses[one] > bonuses[seven]);
    // A step back gets nothing, nor does the worst of the others.
    for (c, &bonus) in candidates.iter().zip(&bonuses) {
        assert!(bonus == 0.0 || (bonus > 0.0 && c.shanten.as_i32() == 1));
    }

    let discard = |config: &CpuConfig| {
        select_best_discard(&candidates, config, true, &state).map(|tile| tile.get())
    };
    assert_eq!(discard(&config), Some(Tile::M1));
    // Without the group the tie goes to the first tile in hand order.
    let without = config.without_group(HeuristicGroup::ShapeUpgrades);
    assert_eq!(discard(&without), Some(Tile::M7));
}

#[test]
fn test_shape_upgrades_are_for_quiet_attacking_hands_one_step_from_tenpai() {
    let none = |bonuses: Vec<f64>| bonuses.iter().all(|&bonus| bonus == 0.0);
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let bonuses = |state: &CpuGameState, attacking: bool| {
        let ctx = DiscardContext {
            state,
            config: &config,
            attacking,
        };
        shape_upgrade_bonuses(&ctx, &evaluate_discards(state, &config))
    };
    let one_step = [
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::M5,
        Tile::M6,
        Tile::P2,
        Tile::P3,
        Tile::S6,
        Tile::S7,
        Tile::S9,
        Tile::S9,
        Tile::M7,
    ];
    let mut state = riichi_state(&one_step, Tile::Z1);
    state.scores = [25000; 4];
    assert!(!none(bonuses(&state, true)));
    assert!(none(bonuses(&state, false)));

    // With 4 tiles left, no one discards after our next draw.
    state.remaining_tiles = 4;
    assert!(none(bonuses(&state, true)));
    state.remaining_tiles = 40;
    state.player_riichi[2] = true;
    assert!(none(bonuses(&state, true)));

    // Tenpai, and two steps from it.
    let mut tenpai = one_step;
    tenpai[12] = Tile::S8;
    let mut two_steps = one_step;
    two_steps[5] = Tile::Z2;
    for hand in [tenpai, two_steps] {
        let mut state = riichi_state(&hand, Tile::Z1);
        state.scores = [25000; 4];
        assert!(none(bonuses(&state, true)), "{hand:?}");
    }
}

#[test]
fn test_a_push_must_pay_for_its_risk_over_the_safest_tile() {
    // 68m 1223p 7789p 45s and a Green pair, one step from tenpai without the
    // 2p; 3566m 3668p 7789s and a South pair, two without the 3p.
    let one_step = [
        Tile::M6,
        Tile::M8,
        Tile::P1,
        Tile::P2,
        Tile::P2,
        Tile::P3,
        Tile::P7,
        Tile::P7,
        Tile::P8,
        Tile::P9,
        Tile::S4,
        Tile::S5,
        Tile::Z6,
        Tile::Z6,
    ];
    let two_steps = [
        Tile::M3,
        Tile::M5,
        Tile::M6,
        Tile::M6,
        Tile::P3,
        Tile::P6,
        Tile::P6,
        Tile::P8,
        Tile::S7,
        Tile::S7,
        Tile::S8,
        Tile::S9,
        Tile::Z2,
        Tile::Z2,
    ];
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let rough = strong.clone().without_group(HeuristicGroup::DealInRates);
    for (hand, tile, steps) in [(one_step, Tile::P2, 1), (two_steps, Tile::P3, 2)] {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::South;
        state.my_hand = tiles(&hand);
        state.remaining_tiles = 40;
        state.player_riichi[2] = true;
        let rest = tiles_after_discard(&state, Tile::new(tile)).unwrap();
        let points = expected_points_after_discard(&state, rest, steps);
        // The chance of dealing in that the points just pay for.
        let fair = points / (steps as f64 * PUSH_COST_PER_STEP);
        let candidates = evaluate_discards(&state, &strong);
        let best = candidates.iter().find(|c| c.tile.get() == tile).unwrap();
        assert_eq!(best.shanten.as_i32(), steps as i32);
        let folds = |config: &CpuConfig, rate: f64, safest: f64| {
            let with_rate = |rate: f64| DiscardCandidate {
                safety: 1.0 - rate * defense::RISK_PER_RATE,
                ..best.clone()
            };
            let (best, safest) = (with_rate(rate), with_rate(safest));
            is_losing_push(&attack_ctx(&state, config), &best, &[best.clone(), safest])
        };
        assert!(folds(&strong, 1.1 * fair, 0.0), "{steps}");
        assert!(!folds(&strong, 0.9 * fair, 0.0), "{steps}");
        // Where the safest tile is risky too, only the difference counts.
        assert!(folds(&strong, 1.3 * fair, 0.2 * fair), "{steps}");
        assert!(!folds(&strong, 1.1 * fair, 0.2 * fair), "{steps}");
        // The rough safeties are no chances of dealing in.
        assert!(!folds(&rough, 1.1 * fair, 0.0), "{steps}");
    }
}

/// 68m 1223p 7789p 45s and a Green pair against a riichi: one step from tenpai
/// without the 2p, two without the 1p.
fn one_step_against_riichi() -> CpuGameState {
    let mut state = riichi_state(
        &[
            Tile::M6,
            Tile::M8,
            Tile::P1,
            Tile::P2,
            Tile::P3,
            Tile::P7,
            Tile::P7,
            Tile::P8,
            Tile::P9,
            Tile::S4,
            Tile::S5,
            Tile::Z6,
            Tile::Z6,
        ],
        Tile::P2,
    );
    state.my_seat_wind = Wind::South;
    state.scores = [30000, 25000, 25000, 20000];
    state.player_riichi[2] = true;
    state
}

/// What [`worthiest_discard`] plays in place of `chosen` when the tiles in
/// `rates` deal in that often, and all others half the time.
fn worthiest(
    state: &CpuGameState,
    config: &CpuConfig,
    chosen: u32,
    rates: &[(u32, f64)],
) -> Option<u32> {
    let mut candidates = evaluate_discards(state, config);
    for c in &mut candidates {
        let rate = rates.iter().find(|(tile, _)| *tile == c.tile.get());
        c.safety = 1.0 - rate.map_or(0.5, |(_, rate)| *rate) * defense::RISK_PER_RATE;
    }
    let chosen = candidates.iter().position(|c| c.tile.get() == chosen);
    let chosen = chosen.expect("a candidate");
    let worthiest = worthiest_discard(&attack_ctx(state, config), &candidates, chosen);
    (worthiest != chosen).then(|| candidates[worthiest].tile.get())
}

/// The chance of dealing in, in thousandths, from which the hand goes a step
/// back with a safe 1p instead of pushing the 2p.
fn step_back_rate(state: &CpuGameState, config: &CpuConfig) -> Option<u32> {
    let steps_back = |rate: u32| {
        let rates = [(Tile::P2, f64::from(rate) / 1000.0), (Tile::P1, 0.0)];
        worthiest(state, config, Tile::P2, &rates) == Some(Tile::P1)
    };
    let (mut pushed, mut stepped) = (0, 500);
    if steps_back(pushed) || !steps_back(stepped) {
        return None;
    }
    while stepped - pushed > 1 {
        let rate = (pushed + stepped) / 2;
        if steps_back(rate) {
            stepped = rate;
        } else {
            pushed = rate;
        }
    }
    Some(stepped)
}

#[test]
fn test_points_at_risk_decide_between_a_push_and_a_step_back() {
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let state = one_step_against_riichi();
    let back = step_back_rate(&state, &strong).expect("a rate to step back at");
    assert!((20..200).contains(&back), "{back}");

    // A hand about to step back pushes on when that is cheap: the margin is for
    // the discard that the score chose.
    let forward = |rate: u32| {
        let rates = [(Tile::P2, f64::from(rate) / 1000.0), (Tile::P1, 0.0)];
        worthiest(&state, &strong, Tile::P1, &rates)
    };
    assert_eq!(forward(0), Some(Tile::P2));
    assert_eq!(forward(back), None);

    // Only Strong weighs them, only against a riichi, and only with chances of
    // dealing in to go by.
    let normal = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    assert_eq!(step_back_rate(&state, &normal), None);
    for group in [HeuristicGroup::PointsAtRisk, HeuristicGroup::DealInRates] {
        let without = strong.clone().without_group(group);
        assert_eq!(step_back_rate(&state, &without), None, "{group:?}");
    }
    let mut quiet = state.clone();
    quiet.player_riichi[2] = false;
    assert_eq!(step_back_rate(&quiet, &strong), None);
}

#[test]
fn test_points_at_risk_follow_the_personality_and_the_place() {
    let rate = |state: &CpuGameState, personality| {
        let config = CpuConfig::new(CpuLevel::Strong, personality);
        step_back_rate(state, &config)
    };
    let even = one_step_against_riichi();
    let balanced = rate(&even, CpuPersonality::Balanced).unwrap();
    assert!(rate(&even, CpuPersonality::Defensive).unwrap() < balanced);
    assert!(rate(&even, CpuPersonality::Speedy).unwrap() > balanced);

    // South here: the leader has a place to lose, the last places to gain.
    let mut leader = even.clone();
    leader.scores = [25000, 30000, 25000, 20000];
    assert!(rate(&leader, CpuPersonality::Balanced).unwrap() < balanced);
    let mut last = even.clone();
    last.scores = [30000, 20000, 25000, 25000];
    assert!(rate(&last, CpuPersonality::Balanced).unwrap() > balanced);

    // Alone in last place in the final hand, there is nothing to lose.
    last.total_rounds = 8;
    last.round_number = 7;
    assert_eq!(rate(&last, CpuPersonality::Balanced), None);
}

#[test]
fn test_points_at_risk_leave_the_last_turn_of_a_tenpai_alone() {
    // 234m 456p 678p 46s and a 9p pair, waiting on the 5s. 4m is as useless.
    let mut state = riichi_state(
        &[
            Tile::M2,
            Tile::M3,
            Tile::M4,
            Tile::P4,
            Tile::P5,
            Tile::P6,
            Tile::P6,
            Tile::P7,
            Tile::P8,
            Tile::S4,
            Tile::S6,
            Tile::P9,
            Tile::P9,
        ],
        Tile::M4,
    );
    state.scores = [25000; 4];
    state.player_riichi[2] = true;
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let rates = [(Tile::M4, 0.4), (Tile::S6, 0.0)];
    assert_eq!(worthiest(&state, &strong, Tile::M4, &rates), Some(Tile::S6));
    // With no draw left, the last discard weighs the payment for a tenpai.
    state.remaining_tiles = 3;
    assert_eq!(worthiest(&state, &strong, Tile::M4, &rates), None);
}

#[test]
fn test_points_ahead_are_for_attacking_discards_near_tenpai_that_keep_the_shanten() {
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    // 468m 23445788p 247s: two steps from tenpai.
    let mut two_steps = closed_shape_or_wide_hand();
    two_steps.scores = [25000; 4];
    // 147m 258p 369s 1234z +5z: far from anything.
    let mut far = riichi_state(
        &[
            Tile::M1,
            Tile::M4,
            Tile::M7,
            Tile::P2,
            Tile::P5,
            Tile::P8,
            Tile::S3,
            Tile::S6,
            Tile::S9,
            Tile::Z1,
            Tile::Z2,
            Tile::Z3,
            Tile::Z4,
        ],
        Tile::Z5,
    );
    far.scores = [25000; 4];
    for (state, near) in [(&two_steps, true), (&far, false)] {
        let candidates = evaluate_discards(state, &config);
        let ctx = attack_ctx(state, &config);
        for (candidate, bonus) in candidates
            .iter()
            .zip(points_ahead_bonuses(&ctx, &candidates))
        {
            let expected = near && candidate.shanten.as_i32() == 2;
            assert_eq!(bonus > 0.0, expected, "{}", candidate.tile);
        }
        // While defending, safety alone decides.
        let folding = DiscardContext {
            attacking: false,
            ..ctx
        };
        let bonuses = points_ahead_bonuses(&folding, &candidates);
        assert!(bonuses.iter().all(|&bonus| bonus == 0.0));
    }
    // Our second draw from here is the eighth: a win needs a ninth, for an
    // opponent to discard.
    let candidates = evaluate_discards(&two_steps, &config);
    for (remaining_tiles, near) in [(9, true), (8, false)] {
        two_steps.remaining_tiles = remaining_tiles;
        let bonuses = points_ahead_bonuses(&attack_ctx(&two_steps, &config), &candidates);
        assert_eq!(bonuses.iter().any(|&bonus| bonus > 0.0), near);
    }
}

// --- Calls that lower the points to expect ---

/// The 4s chi with 3-5s on a closed hand two steps from tenpai: it leaves All
/// Simples and a red five, against a riichi with the 9m dora ahead.
fn losing_chi(state: &CpuGameState, config: &CpuConfig) -> CallJudgement {
    judge_chi(
        &CallContext { state, config },
        Tile::new(Tile::S4),
        [Tile::new(Tile::S3), Tile::new(Tile::S5)],
    )
}

fn losing_chi_state() -> CpuGameState {
    let mut state = call_state_with_hand(tiles(&[
        Tile::M6,
        Tile::M7,
        Tile::P3,
        Tile::P4,
        Tile::P6,
        Tile::S3,
        Tile::S4,
        Tile::S5,
        Tile::S5,
        Tile::S6,
        Tile::S6,
        Tile::S7,
        Tile::S7,
    ]));
    state.my_seat_wind = Wind::South;
    state.dora_indicators = tiles(&[Tile::M8]);
    state.scores = [25000; 4];
    state.remaining_tiles = 40;
    state
}

#[test]
fn test_no_call_that_lowers_the_points_to_expect() {
    let state = losing_chi_state();
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    assert_eq!(losing_chi(&state, &config), CallJudgement::Forbid);
    let without = config.without_group(HeuristicGroup::WorthwhileCall);
    assert_eq!(losing_chi(&state, &without), CallJudgement::Neutral);
    for level in [CpuLevel::Weak, CpuLevel::Normal] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        assert_eq!(losing_chi(&state, &config), CallJudgement::Neutral);
    }
}

#[test]
fn test_a_small_loss_of_points_is_worth_a_tenpai_only() {
    // Both hands hold three Reds, and the pon costs each about a seventh of
    // the points to expect.
    let judge = |hand: [TileType; 13], called: TileType, steps: usize| {
        let mut state = losing_chi_state();
        state.my_hand = tiles(&hand);
        state.dora_indicators = tiles(&[Tile::P5]);
        assert_eq!(steps_before_call(&state), steps as i32);
        let called = Tile::new(called);
        let (after, melds) = hand_after_pon(&state, called).expect("a pair to call with");
        let share =
            expected_points_after_call(&state, &after, &melds) / expected_points(&state, steps);
        assert!((0.85..0.9).contains(&share), "{share}");
        let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
        let ctx = CallContext {
            state: &state,
            config: &config,
        };
        judge_pon(&ctx, called)
    };
    // 45567m 99p 113s: the 9p pon makes it tenpai.
    let one_step = [
        Tile::M4,
        Tile::M5,
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::P9,
        Tile::P9,
        Tile::S1,
        Tile::S1,
        Tile::S3,
        Tile::Z7,
        Tile::Z7,
        Tile::Z7,
    ];
    assert_eq!(judge(one_step, Tile::P9, 1), CallJudgement::Neutral);
    // 567m 2889p 44s South: the 4s pon leaves it one step away.
    let two_steps = [
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::P2,
        Tile::P8,
        Tile::P8,
        Tile::P9,
        Tile::S4,
        Tile::S4,
        Tile::Z2,
        Tile::Z7,
        Tile::Z7,
        Tile::Z7,
    ];
    assert_eq!(judge(two_steps, Tile::S4, 2), CallJudgement::Forbid);
}

#[test]
fn test_calls_whatever_the_points_where_any_win_will_do() {
    // In the final hand, 2,500 behind third place any win climbs a place;
    // 12,000 behind, the points matter again.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let mut state = losing_chi_state();
    state.total_rounds = 8;
    state.round_number = 7;
    state.scores = [26000, 23000, 25500, 25500];
    assert_eq!(losing_chi(&state, &config), CallJudgement::Neutral);
    state.scores = [40000, 12000, 24000, 24000];
    assert_eq!(losing_chi(&state, &config), CallJudgement::Forbid);
}

#[test]
fn test_value_honour_pons_ignore_the_points_to_expect() {
    // A closed Pinfu hand with 9m dora ahead can expect more than White
    // alone wins, but the value-honour pon stays encouraged.
    let mut state = losing_chi_state();
    state.my_hand = tiles(&[
        Tile::M6,
        Tile::M7,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::P5,
        Tile::P6,
        Tile::P7,
        Tile::S3,
        Tile::S4,
        Tile::S8,
        Tile::Z5,
        Tile::Z5,
    ]);
    let white = Tile::new(Tile::Z5);
    let (hand, melds) = hand_after_pon(&state, white).expect("a White pair");
    assert!(expected_points_after_call(&state, &hand, &melds) < expected_points(&state, 1));
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let ctx = CallContext {
        state: &state,
        config: &config,
    };
    assert_eq!(judge_pon(&ctx, white), CallJudgement::Encourage);
}

// --- Calls far from tenpai ---

/// 23m 4577p 2s and two Whites, with 7p dora, and the four tiles `rest`: a
/// 4m chi with the 23m or a White pon brings the hand closer to tenpai.
fn dora_and_white(rest: [u32; 4]) -> CpuGameState {
    let mut state = CpuGameState::new();
    state.my_hand = tiles(&[
        Tile::M2,
        Tile::M3,
        Tile::P4,
        Tile::P5,
        Tile::P7,
        Tile::P7,
        Tile::Z5,
        Tile::Z5,
        Tile::S2,
    ]);
    state.my_hand.extend(tiles(&rest));
    state.my_seat_wind = Wind::South;
    state.dora_indicators = tiles(&[Tile::P6]);
    state.scores = [25000; 4];
    state.remaining_tiles = 40;
    state
}

#[test]
fn test_no_call_far_from_tenpai() {
    let judge = |state: &CpuGameState, config: &CpuConfig| {
        let ctx = CallContext { state, config };
        let with = [Tile::new(Tile::M2), Tile::new(Tile::M3)];
        [
            judge_chi(&ctx, Tile::new(Tile::M4), with),
            judge_pon(&ctx, Tile::new(Tile::Z5)),
        ]
    };
    use CallJudgement::{Encourage, Forbid, Neutral};
    let three_steps = dora_and_white([Tile::S3, Tile::S5, Tile::S6, Tile::S9]);
    let two_steps = dora_and_white([Tile::S3, Tile::S5, Tile::S6, Tile::S7]);
    let one_step = dora_and_white([Tile::S5, Tile::S5, Tile::P6, Tile::S5]);
    for (state, steps, quiet, riichi) in [
        (three_steps, 3, [Forbid, Encourage], [Forbid, Forbid]),
        (two_steps, 2, [Neutral, Encourage], [Forbid, Forbid]),
        (one_step, 1, [Neutral, Encourage], [Neutral, Encourage]),
    ] {
        assert_eq!(steps_before_call(&state), steps);
        let mut threatened = state.clone();
        threatened.player_riichi[2] = true;
        for level in [CpuLevel::Normal, CpuLevel::Strong] {
            // The points to expect have a say of their own.
            let config = CpuConfig::new(level, CpuPersonality::Balanced)
                .without_group(HeuristicGroup::WorthwhileCall);
            assert_eq!(judge(&state, &config), quiet, "{steps}, {level:?}");
            assert_eq!(judge(&threatened, &config), riichi, "{steps}, {level:?}");
            let without = config.without_group(HeuristicGroup::DistantCall);
            assert_eq!(judge(&threatened, &without), [Neutral, Encourage]);

            // A speedy CPU keeps its early calls, against a riichi too.
            let speedy = CpuConfig::new(level, CpuPersonality::Speedy)
                .without_group(HeuristicGroup::WorthwhileCall);
            assert_eq!(judge(&state, &speedy), [Neutral, Encourage], "{steps}");
            assert_eq!(judge(&threatened, &speedy), [Neutral, Encourage], "{steps}");
        }
        let weak = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
        assert_eq!(judge(&threatened, &weak), [Neutral, Encourage]);
    }
}

#[test]
fn test_tsumo_points_add_up_every_payment() {
    // PR #469 review. Riichi, Pinfu and Fully Concealed Hand on 4p: 700 and
    // 1,300, or 1,300 from everyone for the dealer.
    let pinfu = tiles(&[
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::M5,
        Tile::M6,
        Tile::P2,
        Tile::P3,
        Tile::S6,
        Tile::S7,
        Tile::S8,
        Tile::S9,
        Tile::S9,
    ]);
    // Three Great Dragons and a 1m head short of 5m: 8,000 and 16,000.
    let dragons = tiles(&[
        Tile::M1,
        Tile::M1,
        Tile::M4,
        Tile::M6,
        Tile::Z5,
        Tile::Z5,
        Tile::Z5,
        Tile::Z6,
        Tile::Z6,
        Tile::Z6,
        Tile::Z7,
        Tile::Z7,
        Tile::Z7,
    ]);
    let mut state = CpuGameState::new();
    let points = |state: &CpuGameState, hand, wait| {
        estimate_tsumo_points(state, hand, &[], wait, RiichiTiming::Later)
    };
    state.my_seat_wind = Wind::South;
    assert_eq!(points(&state, &pinfu, Tile::P4), Some(2700));
    assert_eq!(points(&state, &dragons, Tile::M5), Some(32000));
    state.my_seat_wind = Wind::East;
    assert_eq!(points(&state, &pinfu, Tile::P4), Some(3900));
    assert_eq!(points(&state, &dragons, Tile::M5), Some(48000));
    // One player fewer pays in a three-player game.
    state.three_player = true;
    assert_eq!(points(&state, &pinfu, Tile::P4), Some(2600));
    state.my_seat_wind = Wind::South;
    assert_eq!(points(&state, &pinfu, Tile::P4), Some(2000));
}
