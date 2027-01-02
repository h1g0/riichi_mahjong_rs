//! Heuristics framework (issue #142).
//!
//! Human-style discard wisdom is expressed as score adjustments on
//! discard candidates, with only the heuristics whose [`HeuristicTier`]
//! the CPU's level reaches applied. Each heuristic is a `DiscardHeuristic` registered in
//! `DISCARD_HEURISTICS` rather than a hard-coded branch, which makes
//! per-level toggling and per-heuristic testing possible.

use mahjong_core::hand::Hand;
use mahjong_core::hand_info::hand_analyzer::{
    ShantenNumber, calc_shanten_number, calc_shanten_number_by_form,
};
use mahjong_core::hand_info::meld::{Meld, MeldFrom, MeldType};
use mahjong_core::hand_info::status::Status;
use mahjong_core::scoring::score::{
    ScoreRank, calculate_base_points, calculate_complete_hand_score, determine_rank_with_rules,
    round_up_to_100,
};
use mahjong_core::settings::Settings;
use mahjong_core::tile::{Tile, TileType, Wind, dora_indicator_to_dora_in};
use mahjong_core::winning_hand::name::Form;

use super::aim::{aimed_form, call_keeps_aim, yaku_aim_penalty};
use super::client::{
    ChaseRiichiStyle, CpuConfig, CpuLevel, CpuPersonality, YakuCallStyle, is_yakuhai,
};
use super::defense::{self, ORPHAN_TYPES};
use super::evaluator::{
    DiscardCandidate, count_acceptance, count_acceptance_by, count_dora,
    count_second_acceptance_by, estimate_hand_value, get_yakuhai_types, pei_dora_count,
};
use super::lookahead::{
    Lookahead, expected_points, expected_points_after_call, expected_points_after_discard,
    expected_points_after_discards, expected_points_upgrading,
};
use super::state::CpuGameState;
use super::yaku_route::yaku_aware_shanten;

/// How demanding a [`HeuristicGroup`] is, which decides the CPU levels that
/// play it. Strong may grow as strong as it can; weak and normal must stay
/// opponents that a person can enjoy beating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HeuristicTier {
    /// What a beginner learns first: every level plays it.
    Basic,
    /// What people commonly play by, from normal up.
    Common,
    /// What takes calculation or statistics that few people do at the
    /// table: strong only.
    Advanced,
}

impl HeuristicTier {
    /// The lowest level that plays the tier.
    pub const fn min_level(self) -> CpuLevel {
        match self {
            HeuristicTier::Basic => CpuLevel::Weak,
            HeuristicTier::Common => CpuLevel::Normal,
            HeuristicTier::Advanced => CpuLevel::Strong,
        }
    }
}

/// Declares [`HeuristicGroup`] together with its `ALL` list and tiers, so a
/// new group can never lack a tier or be missing from the list the tools
/// iterate over.
macro_rules! heuristic_groups {
    ($($(#[$doc:meta])* $name:ident => $tier:ident,)*) => {
        /// A heuristic, or a few that only make sense together, that can be
        /// switched off on its own with [`CpuConfig::without_group`].
        ///
        /// Used for leave-one-out measurements: a CPU missing one group
        /// plays against the full CPU, and the difference in results is that
        /// group's contribution. Behaviour gated only by
        /// [`CpuConfig::heuristics_enabled`] belongs to no group. A group in
        /// [`HeuristicGroup::OFF_BY_DEFAULT`] starts off, and
        /// [`CpuConfig::with_group`] switches it on.
        ///
        /// Each group has a [`HeuristicTier`], and a CPU below the tier's
        /// level plays without the group whatever its switches.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum HeuristicGroup {
            $($(#[$doc])* $name,)*
        }

        impl HeuristicGroup {
            /// Every group, in declaration order.
            pub const ALL: &'static [HeuristicGroup] = &[$(HeuristicGroup::$name,)*];

            /// How demanding the group's play is.
            pub const fn tier(self) -> HeuristicTier {
                match self {
                    $(HeuristicGroup::$name => HeuristicTier::$tier,)*
                }
            }
        }
    };
}

heuristic_groups! {
    /// No call that leaves the hand without a yaku prospect (#162).
    NoYakuCall => Basic,
    /// The stricter All Triplets / All Simples prospect conditions used from
    /// normal up (#157, #164); without them the loose weak-level check applies.
    StrictProspect => Common,
    /// No fourth meld, which would leave a bare single wait (#166).
    AvoidBareTanki => Basic,
    /// Pon a value-honour pair from the first copy (#163).
    YakuhaiPon => Basic,
    /// No cheap call two or more steps from tenpai (#165).
    CheapDistantCall => Common,
    /// Closed kans that keep the hand, and none under riichi unless still
    /// tenpai (#167).
    KanControl => Common,
    /// Discard isolated honours and terminals first (#147).
    IsolatedFirst => Basic,
    /// Keep two-sided shapes over edge and closed shapes (#148).
    ProtectRyanmen => Basic,
    /// Do not discard dora carelessly (#152).
    ProtectDora => Basic,
    /// Trim a weak block when a standard hand has six or more (#149).
    FiveBlock => Common,
    /// Keep the only pair candidate (#151).
    SolePair => Common,
    /// Dismantle shapes whose waits are mostly visible (#153).
    DeadShapes => Common,
    /// Break up surplus pairs (#150).
    ExcessPairs => Advanced,
    /// Discard along the chosen route, seven pairs or standard (#154-#156).
    /// The rules of #154, #155 and #156 that choose the route also have a
    /// group each, which lifts that rule's choice between the standard
    /// form and seven pairs, and nothing else (#460). #154's and #155's,
    /// [`HeuristicGroup::FewPairsStandard`] and
    /// [`HeuristicGroup::CompositeStandard`], are off by default.
    RouteLock => Common,
    /// Under [`HeuristicGroup::RouteLock`], keep to seven pairs when most
    /// pairs are stiff (#156).
    StiffSevenPairs => Common,
    /// Aim for, or give up on, Thirteen Orphans (#158-#161).
    Kokushi => Basic,
    /// Discard genbutsu first when folding (#173, #174, #176). The mawashi
    /// and formal-tenpai weights live in the same adjustment, so disabling
    /// this group disables them too.
    Betaori => Basic,
    /// Treat opponents with three or more melds, flush signs, or yakuman
    /// signs as threats, not only riichi players (#180-#182).
    ThreatMelds => Common,
    /// One-chance, live value honours and dora neighbours in tile safety
    /// (#175, #177).
    ReadingDetail => Common,
    /// Keep a near-tenpai hand moving while discarding safely (#179); where
    /// [`HeuristicGroup::FirmFold`] applies, a tenpai only.
    Mawashi => Advanced,
    /// Never discard a dangerous tile as the last discard (#186).
    LastDiscard => Common,
    /// Late in the hand, rate tiles against every opponent when none shows a
    /// tenpai sign (#408).
    LatentThreat => Common,
    /// Build an open hand toward a tenpai that carries a yaku (#414).
    OpenHandYaku => Basic,
    /// Skip riichi when no winning tile, or no draw of our own, is left
    /// (#419).
    RiichiOuts => Basic,
    /// Always declare riichi on a tenpai with no yaku (#168).
    YakulessRiichi => Basic,
    /// Stay closed on a hand already worth mangan (#170).
    DamaMangan => Common,
    /// Declare riichi on an uncontested good wait (#169).
    GoodShapeRiichi => Basic,
    /// Declare a cheap bad-shape tenpai early, stay closed later (#171).
    CheapBadShapeRiichi => Common,
    /// Pick the riichi discard that leaves the most unseen copies of the
    /// waits, rather than the safest tenpai-keeping discard.
    RiichiTileWaits => Basic,
    /// Push good, valuable hands and fold bad, cheap ones (#178); fold a
    /// hand two or more steps from tenpai whatever the personality (#425).
    PushFold => Basic,
    /// While pushing against a threat, prefer the safer of discards that
    /// advance the hand alike (#427, #415).
    PushSafety => Common,
    /// Never feed a live honour to Big Dragons or Big/Little Winds signs
    /// while pushing, short of keeping tenpai (#415).
    YakumanGuard => Common,
    /// Fold a hand two or more steps from tenpai late in the round (#183).
    EndgameFold => Basic,
    /// Chase a formal tenpai near the exhaustive draw (#184, #185).
    Keishiki => Common,
    /// Near the exhaustive draw, call for a formal tenpai even without a
    /// yaku, given a safe discard against any threat (#409).
    KeishikiCall => Common,
    /// One step from tenpai against a threat, fold unless the hand is
    /// valuable, or the dealer's wide shape (#411).
    OneShantenFold => Common,
    /// A second-half leader avoids deal-ins above all (#188).
    TopFold => Common,
    /// Final-round gaps, being far behind, the dealer seat and the stakes on
    /// the table (#187, #189-#191).
    ScoreSituation => Common,
    /// Two steps from tenpai or closer, weigh the tiles a discard can draw
    /// over the shape and pair preferences.
    NearTenpaiAcceptance => Common,
    /// One or two steps from tenpai, weigh how many tiles the hand can draw
    /// after the next one that advances it.
    SecondAcceptance => Advanced,
    /// One or two steps from tenpai, weigh the points of the tenpais a
    /// discard leads to.
    PointsAhead => Advanced,
    /// One step from tenpai with no riichi against, weigh the points the hand
    /// can expect when a draw may better its shape first.
    ShapeUpgrades => Advanced,
    /// One or two steps from tenpai, no call that lowers the points the hand
    /// can expect to win, or by more than a fifth if it makes the hand tenpai.
    WorthwhileCall => Advanced,
    /// Three or more steps from tenpai, no call but the pon of a value
    /// honour; against a riichi, none from two steps. Speedy CPUs are exempt.
    DistantCall => Common,
    /// When folding against a riichi short of tenpai, weigh safety over any
    /// shape that a discard keeps.
    FirmFold => Common,
    /// One step from tenpai against a riichi, fold rather than push a
    /// dangerous tile for a narrow shape.
    RiskyPush => Advanced,
    /// One or two steps from tenpai against a riichi, fold where the points
    /// the hand can expect to win do not pay for the risk of its discard.
    WorthwhilePush => Advanced,
    /// Against a riichi, tenpai or one step from it, discard the tile worth the
    /// most points once its chance of dealing in is taken off.
    PointsAtRisk => Advanced,
    /// Judge a tile's danger by how often its kind deals in and how many
    /// two-sided waits are still open, in place of [`Self::ReadingDetail`]'s
    /// rough order, and add up the danger of every threat. Strong only.
    DealInRates => Advanced,
    /// Pick the riichi discard by the chance of winning on its waits, as
    /// honours and terminals come out more often than middle tiles, and by
    /// the points of the hand, in place of [`Self::RiichiTileWaits`]'s count.
    WaitKinds => Advanced,
    /// Leave a cheap bad-shape tenpai late in the hand to the personality,
    /// in place of [`Self::CheapBadShapeRiichi`]'s damaten, unless the wait
    /// is furiten or hardly any winning tile is left.
    LateCheapRiichi => Advanced,
    /// Keep a cheap bad-shape tenpai against a riichi that is the only
    /// threat, which [`Self::PushFold`] folds. Defensive CPUs are exempt.
    CheapTenpaiPush => Advanced,
    /// Go for Thirteen Orphans from ten kinds only, where
    /// [`Self::Kokushi`] does from seven or eight. A high-value CPU still
    /// goes for it from nine.
    TenOrphanKinds => Advanced,
    /// On the last discard, keep a tenpai for all that the draw pays it,
    /// where [`Self::LastDiscard`] breaks it for any dangerous tile.
    /// Defensive CPUs are exempt.
    LastTenpai => Advanced,
    /// Pon a value honour that brings the hand no closer to tenpai, unless
    /// that lowers the points the hand can expect to win.
    WorthwhilePon => Advanced,
    // The groups below are off by default; see `OFF_BY_DEFAULT`.
    /// Keep one safe tile until tenpai, for the first discard after a
    /// riichi (#400). Off by default.
    KeepSafeTile => Common,
    /// Count live tiles in calls: no call that cannot pay off, no chi a
    /// closed hand can draw itself, and the chi that leaves the most tiles
    /// to draw (#402). Off by default.
    LiveTileCalls => Common,
    /// In the final hand, decide riichi by the placement a win reaches
    /// (#428). Off by default.
    FinalRoundRiichi => Common,
    /// Far behind, weigh hand value more in discards (strong), and from
    /// the second half pass on cheap calls (normal+) (#430). Off by
    /// default.
    FarBehindValue => Common,
    /// Wait for an early bad-shape tenpai to improve (#172), counting
    /// only the draws that really make a good wait (#420). Off by default.
    Tegawari => Advanced,
    /// Aim for a yaku chosen from the starting hand, and discard and call
    /// toward it (#401, strong+). Off by default.
    YakuAim => Advanced,
    /// Keep seven pairs or Thirteen Orphans for the rest of the hand once
    /// the route choice picks one (#401, strong+). Off by default.
    FormAim => Advanced,
    /// In #170's damaten rule, stay closed when riichi's extra han would
    /// not raise a mangan-or-better hand's tier, rather than from five han
    /// up (#399). Off by default.
    DamaTier => Common,
    /// Among discards that leave the same acceptance, keep the shape that
    /// can draw dora (#454, normal+). Off by default.
    DoraAcceptance => Common,
    /// Under [`HeuristicGroup::RouteLock`], keep to the standard form with
    /// fewer than four pairs (#154). Off by default (#460).
    FewPairsStandard => Common,
    /// Under [`HeuristicGroup::RouteLock`], keep to the standard form with
    /// four or more pairs when it is closer, or when most pairs extend
    /// sideways (#155). Off by default.
    CompositeStandard => Common,
    /// Count the tiles a discard can draw along the route that
    /// [`HeuristicGroup::RouteLock`] follows, not toward whichever form is
    /// nearest after that discard (#460). Off by default.
    RouteAcceptance => Common,
}

impl HeuristicGroup {
    /// Groups that [`CpuConfig::new`] switches off. Each played weaker than
    /// the same CPU without it, and stays so that it can be measured again,
    /// switched on with [`CpuConfig::with_group`], once the logic around it
    /// changes.
    ///
    /// None of them may gate base logic through
    /// [`CpuConfig::allows_base_play`], or the default CPU would lose that
    /// play.
    pub const OFF_BY_DEFAULT: &'static [HeuristicGroup] = &[
        // #400: 0.032 ± 0.018 worse in average placement, and 496 ± 163
        // points a game fewer, than without it (2,000 duplicate pairs). It
        // dealt in 0.7 points less often but won 1.5 points less often.
        HeuristicGroup::KeepSafeTile,
        // #402: 0.013 ± 0.013 worse in average placement, and 131 ± 112
        // points a game fewer (2,000 pairs). Passing on chis a closed hand
        // can draw cost 0.6 points of win rate; without that part it made
        // no difference (+0.000 ± 0.003, 40 ± 31 points fewer).
        HeuristicGroup::LiveTileCalls,
        // #428: 0.012 ± 0.005 worse in average placement, and 210 ± 37
        // points a game fewer (2,000 pairs). Every narrower version, each
        // of its three rules alone and one that leaves the dealer out,
        // lost points too.
        HeuristicGroup::FinalRoundRiichi,
        // #430: 0.001 ± 0.005 worse in average placement, and 20 ± 50
        // points a game fewer (2,000 pairs). The call rule alone, and a
        // discard weight of 5, made no difference either.
        HeuristicGroup::FarBehindValue,
        // #172: with the count fixed in #420, +0.000 ± 0.002 in average
        // placement and 9 ± 18 points a game fewer at 12 upgrades (2,000
        // pairs); 8 and 4 made no difference either. With the old count
        // it was 0.011 ± 0.004 worse (#398).
        HeuristicGroup::Tegawari,
        // #401: +0.001 ± 0.008 in average placement, and 25 ± 66 points a
        // game fewer, than without it (2,000 pairs). On two other seeds it
        // was 0.010 ± 0.007 better and 0.009 ± 0.007 worse. Each kind of
        // yaku alone made no clear difference either. The version as
        // proposed, aiming one step behind the plain shanten at any
        // distance, with the forms kept, was 0.63 worse.
        HeuristicGroup::YakuAim,
        // #401: 0.022 ± 0.015 worse in average placement, and 152 ± 138
        // points a game fewer, than without it (1,000 pairs); 0.027 ±
        // 0.014 worse on another seed. It won 0.8 points less often, with
        // fewer calls.
        HeuristicGroup::FormAim,
        // #399: in place of #170's five-han line, +0.000 ± 0.004 in
        // average placement and 23 ± 36 points a game fewer (2,000
        // pairs); +0.001 ± 0.005 and 26 ± 45 points fewer on another
        // seed. It declared riichi 0.1 points less often. Against no
        // damaten rule at all it was 0.003 ± 0.004 worse in average
        // placement and 76 ± 33 points a game fewer.
        HeuristicGroup::DamaTier,
        // #454: +0.004 ± 0.008 in average placement, and 78 ± 66 points a
        // game more, than without it (2,000 pairs); 0.006 ± 0.008 worse
        // and 17 ± 60 points more on another seed. Each dora draw counted
        // a tenth of a tile, a tie-break only, it was 0.003 ± 0.004 worse
        // and 6 ± 37 points fewer; counted three tiles, 0.004 ± 0.010
        // worse and 32 ± 86 points more. Wins were worth 9 to 31 points
        // more, and won about as often.
        HeuristicGroup::DoraAcceptance,
        // #460: in East-South games, 0.035 ± 0.014 worse in average
        // placement, and 456 ± 160 points a game fewer, than without it
        // (1,000 pairs on each of two seeds). That is most of RouteLock's
        // cost, 0.041 ± 0.017 and 616 ± 205 points; #155 and #156 made no
        // clear difference. Without it, a hand with three pairs or fewer
        // discards by the closer of the standard form and seven pairs,
        // and its wins were worth 64 points more. In East-only games
        // there was no clear difference (+0.002 ± 0.012, 97 ± 103 points
        // fewer with it).
        HeuristicGroup::FewPairsStandard,
        // #155: 0.019 ± 0.013 worse in average placement, and 402 ± 152
        // points a game fewer, than without it (2,000 East-South pairs,
        // strong). Holding four pairs, it stepped back to the standard form
        // from seven pairs one step closer. Before NearTenpaiAcceptance it
        // had made no clear difference (#460).
        HeuristicGroup::CompositeStandard,
        // #460: in East-South games, 0.011 ± 0.014 worse in average
        // placement, and 70 ± 173 points a game fewer, than without it
        // (1,000 pairs on each of two seeds). Together with
        // FewPairsStandard it was 0.003 ± 0.015 worse and 64 ± 186 points
        // fewer than with neither.
        HeuristicGroup::RouteAcceptance,
    ];
}

// The disabled groups are kept as a `u128` bit mask in `CpuConfig`.
const _: () = assert!(HeuristicGroup::ALL.len() <= u128::BITS as usize);

/// Context for computing discard adjustments.
pub struct DiscardContext<'a> {
    /// The game state as the CPU sees it
    pub state: &'a CpuGameState,
    /// CPU configuration
    pub config: &'a CpuConfig,
    /// Whether we are pushing; false means defense takes priority
    pub attacking: bool,
}

/// One heuristic.
///
/// `apply` returns an adjustment to how good discarding the candidate is:
/// positive makes the tile easier to discard, negative harder. The scale
/// matches `select_best_discard`'s base score (one shanten step = 100.0).
pub struct DiscardHeuristic {
    /// Name, for logs and tests
    pub name: &'static str,
    /// Group whose tier decides which levels play it, and that switches it
    /// off in leave-one-out measurements
    pub group: HeuristicGroup,
    /// The adjustment function
    pub apply: fn(&DiscardContext, &DiscardCandidate) -> f64,
}

/// Registry of discard heuristics (issue #142).
///
/// Adjustments are summed, so registration order does not matter.
pub const DISCARD_HEURISTICS: &[DiscardHeuristic] = &[
    // #147: discard isolated honours and terminals first.
    DiscardHeuristic {
        name: "isolated-honour-terminal-first",
        group: HeuristicGroup::IsolatedFirst,
        apply: isolated_tile_bonus,
    },
    // #148: prefer two-sided shapes over edge/closed shapes.
    DiscardHeuristic {
        name: "protect-ryanmen-shapes",
        group: HeuristicGroup::ProtectRyanmen,
        apply: shape_protection_bonus,
    },
    // #152: do not discard dora carelessly.
    DiscardHeuristic {
        name: "protect-dora",
        group: HeuristicGroup::ProtectDora,
        apply: dora_protection_bonus,
    },
    // #173/#174/#176: when defending, genbutsu comes first.
    DiscardHeuristic {
        name: "genbutsu-first-when-defending",
        group: HeuristicGroup::Betaori,
        apply: defense_safety_bonus,
    },
    // #149: aim for five blocks in a standard hand.
    DiscardHeuristic {
        name: "five-block-surplus",
        group: HeuristicGroup::FiveBlock,
        apply: five_block_bonus,
    },
    // #151: do not casually break the only pair candidate.
    DiscardHeuristic {
        name: "protect-sole-pair",
        group: HeuristicGroup::SolePair,
        apply: sole_pair_protection,
    },
    // #153: adjust by how many useful tiles remain visible.
    DiscardHeuristic {
        name: "dismantle-dead-shapes",
        group: HeuristicGroup::DeadShapes,
        apply: dead_shape_bonus,
    },
    // #150: with three or more pairs, break some up.
    DiscardHeuristic {
        name: "break-excess-pairs",
        group: HeuristicGroup::ExcessPairs,
        apply: excess_pair_bonus,
    },
    // #154/#155/#156: discard along the chosen route,
    // seven pairs vs standard.
    DiscardHeuristic {
        name: "follow-hand-route",
        group: HeuristicGroup::RouteLock,
        apply: route_lock_bonus,
    },
    // #460: count acceptance along that route too.
    DiscardHeuristic {
        name: "route-acceptance",
        group: HeuristicGroup::RouteAcceptance,
        apply: route_acceptance_bonus,
    },
    // Near tenpai, acceptance outweighs the shape preferences.
    DiscardHeuristic {
        name: "near-tenpai-acceptance",
        group: HeuristicGroup::NearTenpaiAcceptance,
        apply: near_tenpai_acceptance_bonus,
    },
    // Near tenpai, look one more draw ahead.
    DiscardHeuristic {
        name: "second-acceptance",
        group: HeuristicGroup::SecondAcceptance,
        apply: second_acceptance_bonus,
    },
    // #186: never discard dangerously on the final discard.
    DiscardHeuristic {
        name: "safe-last-discard",
        group: HeuristicGroup::LastDiscard,
        apply: last_discard_safety_bonus,
    },
    // #414: an open hand needs a yaku, not just tenpai.
    DiscardHeuristic {
        name: "open-hand-yaku",
        group: HeuristicGroup::OpenHandYaku,
        apply: open_hand_yaku_penalty,
    },
    // #427, #415: safety still counts while pushing.
    DiscardHeuristic {
        name: "push-safety",
        group: HeuristicGroup::PushSafety,
        apply: push_safety_bonus,
    },
    // #400: keep one safe tile until tenpai (off by default).
    DiscardHeuristic {
        name: "keep-safe-tile",
        group: HeuristicGroup::KeepSafeTile,
        apply: keep_safe_tile_penalty,
    },
    // #430: far behind, keep the value (off by default). Strong only, as
    // only Strong estimates the hand value it weighs.
    DiscardHeuristic {
        name: "far-behind-value",
        group: HeuristicGroup::FarBehindValue,
        apply: far_behind_value_bonus,
    },
    // #404: an open hand keeps the tiles of its straight-type yaku, with
    // YakuCallStyle::Broad.
    DiscardHeuristic {
        name: "straight-route",
        group: HeuristicGroup::OpenHandYaku,
        apply: straight_route_penalty,
    },
    // #401: discard toward the yaku chosen from the starting hand
    // (off by default).
    DiscardHeuristic {
        name: "yaku-aim",
        group: HeuristicGroup::YakuAim,
        apply: yaku_aim_penalty,
    },
    // #454: keep the shapes that can draw dora.
    DiscardHeuristic {
        name: "dora-acceptance",
        group: HeuristicGroup::DoraAcceptance,
        apply: dora_acceptance_bonus,
    },
    // #415: no live honour into yakuman signs.
    DiscardHeuristic {
        name: "yakuman-guard",
        group: HeuristicGroup::YakumanGuard,
        apply: yakuman_guard_penalty,
    },
];

// ============================================================================
// Discard heuristic implementations.
// ============================================================================

/// Tile-kind counts of the hand after removing the candidate,
/// i.e. the shape that would remain after the discard.
fn remaining_counts(state: &CpuGameState, discard: Tile) -> [u8; 34] {
    let mut counts = [0u8; 34];
    for t in &state.my_hand {
        counts[t.get() as usize] += 1;
    }
    if let Some(d) = state.my_drawn {
        counts[d.get() as usize] += 1;
    }
    let idx = discard.get() as usize;
    counts[idx] = counts[idx].saturating_sub(1);
    counts
}

/// #147: make isolated honours and terminals easier to discard.
///
/// In a scattered early hand the discard preference runs guest wind >
/// terminal > value honour > 2/8. Value honours outrank terminals as
/// keeps because pairing one yields a yaku. Isolated inside tiles get no
/// bonus and are therefore kept.
fn isolated_tile_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    let counts = remaining_counts(ctx.state, c.tile);
    let tt = c.tile.get();

    if counts[tt as usize] >= 1 {
        return 0.0;
    }

    if tt >= 27 {
        if is_yakuhai(tt, ctx.state.my_seat_wind, ctx.state.round_wind) {
            8.0
        } else {
            16.0
        }
    } else {
        // A suit tile with a neighbour within two ranks is a partial
        // sequence candidate, not isolated.
        let pos = (tt % 9) as i32;
        let suit_start = tt - tt % 9;
        let near = |offset: i32| -> bool {
            let q = pos + offset;
            (0..9).contains(&q) && counts[(suit_start + q as TileType) as usize] > 0
        };
        if near(-2) || near(-1) || near(1) || near(2) {
            return 0.0;
        }
        match pos {
            0 | 8 => 10.0, // 1, 9
            1 | 7 => 5.0,  // 2, 8
            _ => 0.0,      // Inside tiles are never discarded carelessly.
        }
    }
}

/// #148: protect two-sided shapes; loosen edge and closed shapes.
fn shape_protection_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if !ctx.attacking {
        return 0.0;
    }

    let tt = c.tile.get();
    if tt >= 27 {
        return 0.0; // Honours form no sequences.
    }

    let counts = remaining_counts(ctx.state, c.tile);
    if counts[tt as usize] >= 1 {
        return 0.0; // Pairs/triplets are judged elsewhere.
    }

    let pos = (tt % 9) as i32;
    let suit_start = tt - tt % 9;
    let has = |offset: i32| -> bool {
        let q = pos + offset;
        (0..9).contains(&q) && counts[(suit_start + q as TileType) as usize] > 0
    };

    let lower = has(-1);
    let upper = has(1);

    if lower && upper {
        return 0.0; // Middle of a sequence; the shanten term covers it.
    }

    if lower || upper {
        // Two adjacent tiles: the lower end position tells two-sided
        // (0-indexed start 1..=6) from edge shapes.
        let pair_low = if lower { pos - 1 } else { pos };
        let two_sided = (1..=6).contains(&pair_low);
        return if two_sided {
            -6.0 // Keep two-sided shapes.
        } else {
            3.0 // Edge shapes (12/89) may go.
        };
    }

    if has(-2) || has(2) {
        return 3.0; // Closed shapes are weak too.
    }

    0.0
}

/// #152: do not discard dora or red fives carelessly.
///
/// While pushing, each dora carries a penalty that keeps it in hand.
/// No adjustment while defending, where safety must win.
fn dora_protection_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if !ctx.attacking {
        return 0.0;
    }

    let mut dora_count = u32::from(c.tile.is_red_dora());
    for indicator in &ctx.state.dora_indicators {
        if dora_indicator_to_dora_in(indicator.get(), ctx.state.three_player) == c.tile.get() {
            dora_count += 1;
        }
    }
    -(dora_count as f64) * 12.0
}

/// Ordinary acceptance tiles that a live dora advancing the hand counts
/// for on top of itself (#454). 0.1 and 3 measured no better.
const DORA_ACCEPTANCE_WEIGHT: f64 = 1.0;

/// #454: among discards that leave the same acceptance, keep the shape
/// that can draw dora.
///
/// Each live copy of a dora that would advance the hand after this
/// discard counts [`DORA_ACCEPTANCE_WEIGHT`] more ordinary acceptance
/// tiles. A tile that two indicators make dora counts twice. Red fives
/// are not counted. No adjustment while defending, where safety must win.
fn dora_acceptance_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if !ctx.attacking || ctx.state.dora_indicators.is_empty() {
        return 0.0;
    }
    let mut remaining = ctx.state.my_hand.clone();
    if let Some(drawn) = ctx.state.my_drawn {
        remaining.push(drawn);
    }
    let Some(pos) = remaining.iter().position(|t| *t == c.tile) else {
        return 0.0;
    };
    remaining.remove(pos);
    let melds = ctx.state.my_melds_for_analysis();
    let visible = ctx.state.visible_tile_counts();
    let live: u32 = ctx
        .state
        .dora_indicators
        .iter()
        .map(|indicator| dora_indicator_to_dora_in(indicator.get(), ctx.state.three_player))
        .filter_map(|dora| {
            let live = 4u32.saturating_sub(u32::from(visible[dora as usize]));
            let hand =
                Hand::new_with_melds(remaining.clone(), melds.clone(), Some(Tile::new(dora)));
            (live > 0 && calc_shanten_number(&hand) < c.shanten).then_some(live)
        })
        .sum();
    f64::from(live) * DORA_ACCEPTANCE_WEIGHT * ctx.config.params.speed_weight
}

/// Farthest shanten after the discard at which the bonus below applies.
const NEAR_TENPAI_SHANTEN: i32 = 2;

/// Added to the personality's `speed_weight` for each acceptance tile.
///
/// In East-South games (1,000 duplicate pairs on each of two seeds) 0.5
/// placed 0.065 ± 0.017 better and scored 653 ± 214 points a game more than
/// no bonus; 1.0 gained 0.034 ± 0.017 and 333 ± 214.
const NEAR_TENPAI_ACCEPTANCE_WEIGHT: f64 = 0.5;

/// Near tenpai, acceptance counts for more than `speed_weight` alone gives
/// it: at Balanced's 0.5, the +3 for a closed or edge shape is worth six
/// tiles, and the CPU broke such shapes for a clearly narrower hand.
///
/// Only up to two steps from tenpai. Farther out a hand accepts so many
/// tiles that the same weight would outbid a whole shanten step and move
/// the hand backward. No adjustment while defending, where safety must win.
fn near_tenpai_acceptance_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if !ctx.attacking {
        return 0.0;
    }
    // Where RouteAcceptance corrects the base count, weigh the same count.
    let (shanten, tiles) = ctx
        .config
        .uses(HeuristicGroup::RouteAcceptance)
        .then(|| acceptance_along_route(ctx, c))
        .flatten()
        .unwrap_or((c.shanten, c.acceptance_count));
    if shanten.as_i32() > NEAR_TENPAI_SHANTEN {
        return 0.0;
    }
    f64::from(tiles) * NEAR_TENPAI_ACCEPTANCE_WEIGHT
}

/// Added for each pair of a tile that advances the hand and a tile that
/// advances it again (see [`count_second_acceptance_by`]), one step from
/// tenpai. Two steps out there are several times as many pairs, so each
/// counts for less.
///
/// In East-South games (2,000 duplicate pairs on each of two seeds) these
/// placed 0.051 ± 0.011 better and scored 830 ± 144 points a game more than
/// no bonus. On the first seed, weights up to four times as large gained
/// about as much.
const ONE_STEP_SECOND_ACCEPTANCE_WEIGHT: f64 = 0.2;
/// See [`ONE_STEP_SECOND_ACCEPTANCE_WEIGHT`].
const TWO_STEP_SECOND_ACCEPTANCE_WEIGHT: f64 = 0.05;

/// Near tenpai, a discard is worth more when the draws it waits for leave a
/// wide hand too. The acceptance alone counts a draw that makes a closed
/// wait as much as one that makes a two-sided wait, and where it ties, the
/// order of the hand decided.
///
/// Only discards that keep the hand's shanten: the others are a whole step
/// behind. No adjustment while defending, where safety must win, nor without
/// a draw of our own left (see [`last_discard_safety_bonus`]).
fn second_acceptance_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if !ctx.attacking || !ctx.state.has_draw_after_this() {
        return 0.0;
    }
    let melds = ctx.state.my_melds_for_analysis();
    // Where RouteAcceptance counts along the route, so does this.
    let route = (ctx.config.uses(HeuristicGroup::RouteAcceptance)
        && ctx.config.uses(HeuristicGroup::RouteLock)
        && melds.is_empty())
    .then(|| locked_route(ctx))
    .flatten();
    let shanten_of = |hand: &Hand| match route {
        Some((route, _)) => shanten_along(hand, route),
        None => calc_shanten_number(hand),
    };
    let shanten_with =
        |tiles: &[Tile]| shanten_of(&Hand::new_with_melds(tiles.to_vec(), melds.clone(), None));

    let Some(remaining) = tiles_after_discard(ctx.state, c.tile) else {
        return 0.0;
    };
    let shanten = shanten_with(&remaining);
    let weight = match shanten.as_i32() {
        1 => ONE_STEP_SECOND_ACCEPTANCE_WEIGHT,
        2 => TWO_STEP_SECOND_ACCEPTANCE_WEIGHT,
        _ => return 0.0,
    };
    let mut tiles = remaining.clone();
    tiles.push(c.tile);
    if shanten_with(&tiles) < shanten {
        return 0.0;
    }
    let visible = ctx.state.visible_tile_counts();
    let pairs = count_second_acceptance_by(&remaining, &melds, &visible, shanten, shanten_of);
    f64::from(pairs) * weight
}

/// Added for every 1,000 points that a discard one step from tenpai can win
/// by each pair of a tile that makes tenpai and a tile that then wins (see
/// [`Lookahead`]).
///
/// In East-South games (2,000 duplicate pairs on each of two seeds) this
/// placed 0.026 ± 0.011 better and scored 419 ± 133 points a game more than
/// no bonus. On the seed that chose the weight, twice as much gained the same
/// and four times as much gained less, as did counting the points in place of
/// [`ONE_STEP_SECOND_ACCEPTANCE_WEIGHT`] rather than beside it.
const ONE_STEP_POINTS_WEIGHT: f64 = 0.1;

/// Added likewise for each run of three tiles, two steps from tenpai. There
/// are many times as many.
///
/// Measured like the weight above and on top of it, this placed 0.033 ± 0.010
/// better and scored 295 ± 125 points a game more. On the seed that chose it,
/// half as much and 2.5 times as much gained less, all within the error.
const TWO_STEP_POINTS_WEIGHT: f64 = 0.004;

/// Near tenpai, prefer the discards that lead to the most points.
///
/// The estimated value looks at the hand as it is, so it cannot tell a draw
/// that completes a yaku from one that does not, and the second acceptance
/// counts every winning tile alike.
///
/// Returns one adjustment for each candidate, on top of
/// [`discard_adjustment`]: the discards of a turn lead to the same hands, so
/// rating them together saves most of the work. No adjustment while
/// defending, where safety must win, nor for discards a step behind others,
/// nor when no opponent will discard after the draw that makes tenpai.
pub fn points_ahead_bonuses(ctx: &DiscardContext, candidates: &[DiscardCandidate]) -> Vec<f64> {
    let none = vec![0.0; candidates.len()];
    if !ctx.attacking || !ctx.config.uses(HeuristicGroup::PointsAhead) {
        return none;
    }
    let nearest = candidates.iter().map(|c| c.shanten).min();
    let (steps, weight) = match nearest.map(|shanten| shanten.as_i32()) {
        Some(1) => (1, ONE_STEP_POINTS_WEIGHT),
        Some(2) => (2, TWO_STEP_POINTS_WEIGHT),
        _ => return none,
    };
    if ctx.state.remaining_tiles <= steps * ctx.state.player_count() {
        return none;
    }
    let mut lookahead = Lookahead::new(ctx.state, steps);
    let bonuses: Vec<f64> = candidates
        .iter()
        .map(|c| {
            tiles_after_discard(ctx.state, c.tile)
                .filter(|_| Some(c.shanten) == nearest)
                .map_or(0.0, |hand| lookahead.points(hand) / 1000.0 * weight)
        })
        .collect();
    // As in `discard_adjustment`, the group has a say only with a bonus.
    if bonuses.iter().any(|&bonus| bonus > 0.0) && ctx.config.applies(HeuristicGroup::PointsAhead) {
        bonuses
    } else {
        none
    }
}

/// Weight of the natural logarithm of the points that a discard one step from
/// tenpai can expect when a draw may better the shape first: twice the points
/// are worth 69. Over 4,000 self-play games with both answers played out, this
/// gained a seat 326 points a game (standard error 57); in 2,000 of them, a
/// weight of 250 gained no more.
const UPGRADE_POINTS_WEIGHT: f64 = 100.0;

/// Added to those points, so that a hand that expects next to nothing is not
/// judged by its last few.
const UPGRADE_POINTS_BASE: f64 = 50.0;

/// One step from tenpai, prefer the discards that leave a hand that can still
/// get better.
///
/// The acceptance and [`points_ahead_bonuses`] count only the draws that make
/// tenpai. To them a lone middle tile is as useless as a lone terminal, though
/// drawing its neighbour would leave a wait on two sides in place of a worse
/// shape.
///
/// Returns one adjustment for each candidate, more points to expect than the
/// least of those nearest to tenpai. None against a riichi, when there is
/// little time for a better shape, nor while defending.
pub fn shape_upgrade_bonuses(ctx: &DiscardContext, candidates: &[DiscardCandidate]) -> Vec<f64> {
    let mut bonuses = vec![0.0; candidates.len()];
    let nearest = candidates.iter().map(|c| c.shanten).min();
    if !ctx.attacking
        || nearest.is_none_or(|shanten| shanten.as_i32() != 1)
        || ctx.state.opponent_in_riichi()
        || ctx.state.remaining_tiles <= ctx.state.player_count()
        || !ctx.config.uses(HeuristicGroup::ShapeUpgrades)
    {
        return bonuses;
    }
    let (near, hands): (Vec<usize>, Vec<Vec<Tile>>) = (0..candidates.len())
        .filter(|&i| Some(candidates[i].shanten) == nearest)
        .filter_map(|i| Some((i, tiles_after_discard(ctx.state, candidates[i].tile)?)))
        .unzip();
    // The search is costly, and a lone discard needs no comparison.
    if near.len() < 2 {
        return bonuses;
    }
    let points = expected_points_upgrading(ctx.state, hands, 1);
    let least = points.iter().copied().fold(f64::INFINITY, f64::min);
    for (i, points) in near.into_iter().zip(points) {
        let ratio = (points + UPGRADE_POINTS_BASE) / (least + UPGRADE_POINTS_BASE);
        bonuses[i] = UPGRADE_POINTS_WEIGHT * ratio.ln();
    }
    // As in `discard_adjustment`, the group has a say only with a bonus.
    if bonuses.iter().any(|&bonus| bonus > 0.0) {
        ctx.config.applies(HeuristicGroup::ShapeUpgrades);
    }
    bonuses
}

/// Weight of safety when folding short of tenpai against a riichi. A suji is
/// worth a shanten step less than a genbutsu: a hand that will not push has
/// little use for its shape. Against melds alone the shape is worth more, since
/// the threat may be none.
const FIRM_FOLD_WEIGHT: f64 = 400.0;

/// The same under [`HeuristicGroup::DealInRates`]. Its safeties lie closer
/// together, most honours being nearly safe, and tell small risks apart: a
/// step is worth a chance of dealing in of about 0.7%.
const RATED_FOLD_WEIGHT: f64 = 2000.0;

/// #173/#174/#176: when defending, safety dominates (full fold).
///
/// A heavy weight on safety orders discards genbutsu > suji/honours >
/// off-suji terminals > off-suji inside tiles (456 most dangerous).
/// Weight 300 equals three shanten steps, so genbutsu is discarded even
/// at the cost of tenpai.
///
/// Short of tenpai against a riichi, [`FIRM_FOLD_WEIGHT`] takes its place
/// (normal+), or [`RATED_FOLD_WEIGHT`] (strong), the latter also for a tenpai
/// that cannot win.
///
/// #179 (strong): when folding at tenpai, or a step from it against melds
/// alone, the weight drops to 150. A suji-sized safety difference (0.25 ->
/// 37.5 points) can then no longer beat one shanten step (100), so instead
/// of wrecking the shape with genbutsu the CPU plays safe-ish tiles (suji,
/// honours) and keeps the shape - "mawashi" play. The gap to an off-suji
/// inside tile (0.85 -> 127.5) still exceeds a shanten step, so the shape is
/// never protected by pushing a dangerous tile.
fn defense_safety_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if ctx.attacking {
        return 0.0;
    }

    let mut weight = 300.0;

    let mut all_tiles = ctx.state.my_hand.clone();
    if let Some(drawn) = ctx.state.my_drawn {
        all_tiles.push(drawn);
    }
    let melds = ctx.state.my_melds_for_analysis();
    let hand = Hand::new_with_melds(all_tiles.clone(), melds.clone(), None);
    let shanten = calc_shanten_number(&hand).as_i32();
    let firm = shanten >= 1
        && ctx.state.opponent_in_riichi()
        && ctx.config.applies(HeuristicGroup::FirmFold);
    // Under DealInRates few tiles are dangerous enough to give up a tenpai at
    // the default weight, so a tenpai that cannot win folds like a hand short
    // of tenpai (#426).
    let dead_tenpai = shanten == 0
        && ctx.config.applies(HeuristicGroup::DealInRates)
        && widest_winning_wait(ctx.state, &all_tiles, &melds).0 == 0;
    if firm || dead_tenpai {
        weight = if ctx.config.applies(HeuristicGroup::DealInRates) {
            RATED_FOLD_WEIGHT
        } else {
            FIRM_FOLD_WEIGHT
        };
    }

    if shanten <= 1 {
        // #179 (strong): mawashi play.
        if !firm && !dead_tenpai && ctx.config.applies(HeuristicGroup::Mawashi) {
            weight = 150.0;
        }
        // #184 (normal+): near the exhaustive draw, chase a formal tenpai
        // while still discarding safe-ish tiles.
        if ctx.state.remaining_tiles <= KEISHIKI_TILES
            && ctx.config.applies(HeuristicGroup::Keishiki)
        {
            weight = 150.0;
            // #185 (strong): the dealer, or a non-leader in the final
            // hand, values keeping tenpai even more.
            if ctx.config.level >= CpuLevel::Strong
                && (ctx.state.my_seat_wind == Wind::East
                    || (ctx.state.is_final_round() && !ctx.state.is_top()))
            {
                weight = 120.0;
            }
        }
    }

    c.safety * weight
}

/// Weight of safety on the CPU's last discard of the hand (#186, #407).
const LAST_DISCARD_SAFETY_WEIGHT: f64 = 1000.0;

/// What keeping tenpai is worth on the last discard, in the same units:
/// a safety difference above 0.5 (an off-suji inside tile against a
/// genbutsu) still outweighs the exhaustive-draw payment.
const LAST_DISCARD_TENPAI_WORTH: f64 = 500.0;

/// The same under [`HeuristicGroup::LastTenpai`]. Whoever else is tenpai, a
/// tenpai ends the draw 2,500 to 3,000 points better than a hand that is
/// not, and dealing in costs about 9,000, those points included. So tenpai
/// pays for up to 28% more of a chance to deal in, which is 1.9 in safety
/// (see [`defense::RISK_PER_RATE`]). It does not pay for a tile that may
/// complete a yakuman ([`defense::risks_yakuman`]), which costs several times
/// as much.
const LAST_TENPAI_WORTH: f64 = 1900.0;

/// #186, #407: never discard dangerously on the CPU's last discard.
///
/// With no draw of its own left, advancing the hand is worthless: only
/// keeping tenpai still pays, at the exhaustive draw. This cancels the
/// shanten term of the base score, credits tenpai, and lets safety decide
/// the rest. Riichi hands have no choice to make.
fn last_discard_safety_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    let state = ctx.state;
    if state.is_riichi || state.has_draw_after_this() {
        return 0.0;
    }

    let shanten = c.shanten.as_i32().max(0);
    let tenpai = if shanten > 0 {
        0.0
    } else if ctx.config.personality != CpuPersonality::Defensive
        && !defense::risks_yakuman(c.tile, state, ctx.config)
        && ctx.config.applies(HeuristicGroup::LastTenpai)
    {
        LAST_TENPAI_WORTH
    } else {
        LAST_DISCARD_TENPAI_WORTH
    };
    c.safety * LAST_DISCARD_SAFETY_WEIGHT + tenpai + f64::from(shanten) * 100.0
}

/// Weight of safety while pushing against a threat (#427): below one
/// shanten step (100), so safety never costs the hand a step, but above the
/// small shape preferences, so it decides between discards that advance
/// the hand alike.
const PUSH_SAFETY_WEIGHT: f64 = 40.0;

/// #427, #415: while pushing against a threat, prefer safer discards.
///
/// Folding already weighs safety heavily (#173); pushing used to ignore it,
/// so an equally useful genbutsu lost to a dangerous tile, and flush signs
/// changed nothing.
///
/// Safety can fall far below 0.0 under [`HeuristicGroup::DealInRates`], so it
/// counts from 0.0 up here: whether a tile is too dangerous to push at all is
/// for [`judge_push`], [`is_risky_push`] and [`is_losing_push`] to say.
fn push_safety_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if !ctx.attacking || !defense::any_threat(ctx.state, ctx.config) {
        return 0.0;
    }
    c.safety.max(0.0) * PUSH_SAFETY_WEIGHT
}

/// Safety below which a discard is dangerous to push with one step from
/// tenpai: anything but a suji, a wall or one-chance tile, or an honour
/// with two or more copies seen.
const RISKY_PUSH_SAFETY: f64 = 0.45;

/// The same under [`HeuristicGroup::DealInRates`]: a chance of dealing in
/// above about 4.4%.
const RATED_RISKY_PUSH_SAFETY: f64 = 0.7;

/// Tenpai-making tiles left at which such a discard is still worth it.
const RISKY_PUSH_ACCEPTANCE: u32 = 12;

/// Whether the best discard of a pushing hand risks too much against a
/// riichi: a dangerous tile that leaves the hand a step from tenpai with
/// little to draw. [`judge_push`] weighs the hand alone, before it is known
/// which tile the push would cost. The dealer keeps pushing, and so does a
/// player alone in last place, who has little to lose.
pub(crate) fn is_risky_push(ctx: &DiscardContext, best: &DiscardCandidate) -> bool {
    let state = ctx.state;
    let dangerous = if ctx.config.applies(HeuristicGroup::DealInRates) {
        RATED_RISKY_PUSH_SAFETY
    } else {
        RISKY_PUSH_SAFETY
    };
    ctx.attacking
        && state.my_seat_wind != Wind::East
        && best.shanten.as_i32() == 1
        && best.safety < dangerous
        && best.acceptance_count < RISKY_PUSH_ACCEPTANCE
        && state.opponent_in_riichi()
        && !state.is_sole_last()
        && ctx.config.applies(HeuristicGroup::RiskyPush)
}

/// Points a push must expect for each step from tenpai, if its discard were
/// certain to deal in. A deal-in costs about 6,000, and the hand that pushes on
/// has more dangerous tiles to discard on its way.
///
/// Over 4,000 self-play games with both answers played out, folding below this
/// gained 0.010 ± 0.002 in placement a game. 12,000 gained as much, 8,000 and
/// 14,000 less.
const PUSH_COST_PER_STEP: f64 = 10000.0;

/// Whether the best discard of a hand one or two steps from tenpai risks more
/// against a riichi than the hand can expect to win. The safest of
/// `candidates` sets the risk of folding, as a hand without a safe tile risks
/// something either way.
///
/// The dealer folds such a hand too, since a win as dealer is in the points to
/// expect. Alone in last place in the final hand, there is nothing to lose.
pub(crate) fn is_losing_push(
    ctx: &DiscardContext,
    best: &DiscardCandidate,
    candidates: &[DiscardCandidate],
) -> bool {
    let state = ctx.state;
    let steps = best.shanten.as_i32();
    // The search is costly, so it runs last and only with the group on. Only
    // the safety by deal-in rates is a chance of dealing in.
    if !ctx.attacking
        || !(1..=2).contains(&steps)
        || !ctx.config.uses(HeuristicGroup::WorthwhilePush)
        || !ctx.config.uses(HeuristicGroup::DealInRates)
        || !state.opponent_in_riichi()
        || (state.is_final_round() && state.is_sole_last())
    {
        return false;
    }
    // The risks of several threats add up, so even this can be below zero.
    let safest = candidates
        .iter()
        .map(|c| c.safety)
        .fold(f64::NEG_INFINITY, f64::max);
    let risk = (safest - best.safety) / defense::RISK_PER_RATE;
    let cost = risk * f64::from(steps) * PUSH_COST_PER_STEP;
    cost > 0.0
        && tiles_after_discard(state, best.tile)
            .is_some_and(|hand| expected_points_after_discard(state, hand, steps as usize) < cost)
        && ctx.config.applies(HeuristicGroup::WorthwhilePush)
}

/// What counts against a riichi, in points, for a hand some steps from tenpai.
struct RiskWorths {
    /// Cost of a discard that is certain to deal in, for the balanced
    /// personality.
    deal_in: f64,
    /// Cost of a discard that leaves the hand a step further from tenpai.
    step_back: f64,
    /// Worth of each tile accepted, which the points to expect understate.
    accepted: f64,
}

/// At tenpai. A hand that folds now never comes back, so the risk weighs less
/// and the step back more.
const TENPAI_RISK_WORTHS: RiskWorths = RiskWorths {
    deal_in: 15_000.0,
    step_back: 1_400.0,
    accepted: 400.0,
};

/// One step from tenpai. More dangerous tiles will have to go on the way.
const ONE_STEP_RISK_WORTHS: RiskWorths = RiskWorths {
    deal_in: 27_000.0,
    step_back: 500.0,
    accepted: 100.0,
};

/// Worth of discarding from a pair or a triplet: its other tiles are as safe on
/// the turns to come.
const PAIR_LEFT_WORTH: f64 = 600.0;

/// Worth of a discard that is all but certain to pass.
const SAFE_WORTH: f64 = 700.0;

/// Safety above which a discard is all but certain to pass.
const SAFE_DISCARD: f64 = 0.99;

/// Points another discard must be worth more to take the place of the one
/// chosen by score, which knows things about the hand that these do not.
const WORTH_MARGIN: f64 = 700.0;

/// How many times a deal-in costs the leader, who has a place to lose.
const LEADER_DEAL_IN: f64 = 1.5;

/// How many times a win is worth to the last, who has places to gain.
const LAST_WIN: f64 = 2.0;

/// The balanced personality's `retreat_threshold`, for which the costs of
/// dealing in above are meant.
const BALANCED_RETREAT_THRESHOLD: f64 = 0.5;

/// Which of the candidates to discard: `chosen`, the best by score, unless
/// against a riichi another is worth clearly more points. That is what the hand
/// can expect to win, less what the tile risks.
///
/// Pushing and folding weigh a discard in different ways, and the score allows
/// nothing between them. Judged in points, a hand can go a step back with a
/// tile that is nearly as useful and much safer, or step forward again when
/// that is cheap.
///
/// The weights follow the discards a much stronger AI prefers. Over 4,000
/// self-play games with both answers played out, they gained 0.015 ± 0.003 in
/// placement and 243 ± 39 points a game. The cost of dealing in also depends on
/// the personality.
pub(crate) fn worthiest_discard(
    ctx: &DiscardContext,
    candidates: &[DiscardCandidate],
    chosen: usize,
) -> usize {
    let state = ctx.state;
    let Some(nearest) = candidates.iter().map(|c| c.shanten.as_i32()).min() else {
        return chosen;
    };
    let worths = match nearest {
        0 => TENPAI_RISK_WORTHS,
        1 => ONE_STEP_RISK_WORTHS,
        _ => return chosen,
    };
    // Only the safety by deal-in rates is a chance of dealing in.
    if !ctx.config.uses(HeuristicGroup::PointsAtRisk)
        || !ctx.config.uses(HeuristicGroup::DealInRates)
        || !state.opponent_in_riichi()
        || (state.is_final_round() && state.is_sole_last())
    {
        return chosen;
    }

    // Without another draw of our own, a tenpai is worth only the payment for
    // it, and anything short of one next to nothing: the last discard is for
    // `last_discard_safety_bonus` to choose.
    let turns = state.remaining_tiles / state.player_count();
    if turns == 0 {
        return chosen;
    }
    // On the turn before, what a hand one step from tenpai accepts, drawn or
    // called, still makes the tenpai that an exhaustive draw pays for. Earlier,
    // a hand that expects nothing cannot win, and what it accepts is no use.
    let too_late_to_win = nearest == 1 && turns == 1;

    let caution = ctx.config.params.retreat_threshold / BALANCED_RETREAT_THRESHOLD;
    let leading = if state.is_top() { LEADER_DEAL_IN } else { 1.0 };
    let deal_in = worths.deal_in * caution * leading;
    let win = if state.is_last() { LAST_WIN } else { 1.0 };
    let points = points_after_discards(state, candidates);
    let worth = |i: usize| {
        let c = &candidates[i];
        let risk = (1.0 - c.safety) / defense::RISK_PER_RATE;
        let mut worth = points[i] * win - risk * deal_in;
        if c.shanten.as_i32() > nearest {
            worth -= worths.step_back;
        } else if points[i] > 0.0 || too_late_to_win {
            worth += f64::from(c.acceptance_count) * worths.accepted;
        }
        let held = state.my_hand.iter().chain(&state.my_drawn);
        if held.filter(|t| t.get() == c.tile.get()).count() >= 2 {
            worth += PAIR_LEFT_WORTH;
        }
        if c.safety > SAFE_DISCARD {
            worth += SAFE_WORTH;
        }
        worth
    };

    let mut best = (chosen, worth(chosen) + WORTH_MARGIN);
    for (i, c) in candidates.iter().enumerate() {
        // The cost above is that of an ordinary hand.
        if i != chosen && !defense::risks_yakuman(c.tile, state, ctx.config) {
            let worth = worth(i);
            if worth > best.1 {
                best = (i, worth);
            }
        }
    }
    if best.0 != chosen {
        ctx.config.applies(HeuristicGroup::PointsAtRisk);
    }
    best.0
}

/// The points to expect after each of the candidates, none for a hand more than
/// two steps from tenpai.
fn points_after_discards(state: &CpuGameState, candidates: &[DiscardCandidate]) -> Vec<f64> {
    let mut points = vec![0.0; candidates.len()];
    for steps in 0..=2 {
        let (at, hands): (Vec<usize>, Vec<Vec<Tile>>) = (0..candidates.len())
            .filter(|&i| candidates[i].shanten.as_i32() == steps as i32)
            .filter_map(|i| Some((i, tiles_after_discard(state, candidates[i].tile)?)))
            .unzip();
        for (i, expected) in at
            .into_iter()
            .zip(expected_points_after_discards(state, hands, steps))
        {
            points[i] = expected;
        }
    }
    points
}

/// Extra weight of hand value in discards while far behind (#430), on top
/// of the personality's `value_weight`.
const FAR_BEHIND_VALUE_WEIGHT: f64 = 2.0;

/// #430: far behind, a cheap win barely helps, so discards keep dora,
/// value honours and tanyao.
fn far_behind_value_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    // Only Strong estimates the hand value weighed here.
    if ctx.config.level < CpuLevel::Strong || !ctx.attacking || !is_far_behind(ctx.state) {
        return 0.0;
    }
    c.estimated_value * FAR_BEHIND_VALUE_WEIGHT
}

/// Penalty for discarding the hand's last safe tile before tenpai (#400):
/// more than the #147 bonus for an isolated honour and most acceptance
/// differences, less than a shanten step.
const KEEP_SAFE_TILE_PENALTY: f64 = 60.0;

/// #400: how sure `tile` is to be safe against every opponent before any
/// threat shows. Grade 1: genbutsu against everyone, or an honour with all
/// four copies visible. Grade 2: an honour with three visible, which only
/// a single wait or Thirteen Orphans can hit. Grade 3: an honour with two
/// visible. Our own copies count as visible; `visible` is
/// [`CpuGameState::visible_tile_counts`].
pub(crate) fn safe_tile_grade(state: &CpuGameState, visible: &[u8; 34], tile: Tile) -> Option<u8> {
    let tt = tile.get();
    let my_idx = CpuGameState::wind_to_index(state.my_seat_wind);
    let genbutsu_for_all = (0..state.player_count())
        .filter(|&i| i != my_idx)
        .all(|i| state.all_discards[i].iter().any(|d| d.get() == tt));
    if genbutsu_for_all {
        return Some(1);
    }
    if tt < 27 {
        return None;
    }
    match visible[tt as usize] {
        4.. => Some(1),
        3 => Some(2),
        2 => Some(3),
        _ => None,
    }
}

/// #400: while building a hand with no threat shown, keep its last safe
/// tile, so that a riichi still finds one to discard. A discard that
/// reaches tenpai goes ahead, and a second safe tile may go.
fn keep_safe_tile_penalty(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    let state = ctx.state;
    if !ctx.attacking || c.shanten.as_i32() < 1 {
        return 0.0;
    }
    let visible = state.visible_tile_counts();
    if safe_tile_grade(state, &visible, c.tile).is_none() || defense::any_threat(state, ctx.config)
    {
        return 0.0;
    }
    let mut rest = state.my_hand.clone();
    rest.extend(state.my_drawn);
    if let Some(pos) = rest.iter().position(|t| t.get() == c.tile.get()) {
        rest.remove(pos);
    }
    if rest
        .iter()
        .any(|&t| safe_tile_grade(state, &visible, t).is_some())
    {
        return 0.0;
    }
    -KEEP_SAFE_TILE_PENALTY
}

/// Penalty for feeding a live honour to yakuman signs: three shanten
/// steps.
const YAKUMAN_FEED_PENALTY: f64 = 300.0;

/// #415: while pushing, never discard a live honour that Big Dragons or
/// Big/Little Winds signs may be waiting on, unless the discard keeps
/// tenpai. Folding already treats such tiles as deadly (#182).
fn yakuman_guard_penalty(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if !ctx.attacking
        || c.shanten.is_ready()
        || !defense::feeds_yakuman(c.tile, ctx.state, ctx.config)
    {
        return 0.0;
    }
    -YAKUMAN_FEED_PENALTY
}

/// Tiles left in the wall at or below which a formal tenpai is worth
/// chasing: a tenpai without a yaku still earns the exhaustive-draw
/// payment (#184, #409).
pub(crate) const KEISHIKI_TILES: usize = 8;

/// #414: ranks an open hand's discards by the distance to a tenpai that
/// carries a yaku instead of the plain shanten.
fn open_hand_yaku_penalty(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    let state = ctx.state;
    if !ctx.attacking
        || state.remaining_tiles <= KEISHIKI_TILES
        || !state.my_melds().iter().any(|m| m.from != MeldFrom::Myself)
    {
        return 0.0;
    }
    let mut rest = state.my_hand.clone();
    rest.extend(state.my_drawn);
    if let Some(pos) = rest.iter().position(|t| *t == c.tile) {
        rest.remove(pos);
    }
    let extra =
        yaku_aware_shanten(&rest, &state.my_melds_for_analysis(), state) - c.shanten.as_i32();
    extra as f64 * -100.0
}

/// Counts blocks in the whole hand (drawn tile and melds included).
///
/// Block = group (melds included) + pair + partial sequence. A winning
/// hand is 4 groups + 1 pair = 5 blocks, so 6+ is a surplus.
///
/// `HandAnalyzer` only records the five blocks the shanten needs (extras
/// become isolated tiles), so this counts greedily from tile-kind counts:
/// triplets, then sequences, pairs, and partial sequences.
fn count_blocks(state: &CpuGameState) -> usize {
    let mut counts = [0u8; 34];
    for t in &state.my_hand {
        counts[t.get() as usize] += 1;
    }
    if let Some(drawn) = state.my_drawn {
        counts[drawn.get() as usize] += 1;
    }

    state.my_melds().len() + greedy_block_count(counts)
}

/// Greedy block count from tile-kind counts:
/// triplets, sequences, pairs, then partial sequences.
fn greedy_block_count(mut counts: [u8; 34]) -> usize {
    let mut blocks = 0;

    for c in counts.iter_mut() {
        if *c >= 3 {
            *c -= 3;
            blocks += 1;
        }
    }

    for suit_start in [0usize, 9, 18] {
        for pos in 0..7 {
            let i = suit_start + pos;
            while counts[i] > 0 && counts[i + 1] > 0 && counts[i + 2] > 0 {
                counts[i] -= 1;
                counts[i + 1] -= 1;
                counts[i + 2] -= 1;
                blocks += 1;
            }
        }
    }

    for c in counts.iter_mut() {
        if *c >= 2 {
            *c -= 2;
            blocks += 1;
        }
    }

    for suit_start in [0usize, 9, 18] {
        for pos in 0..8 {
            let i = suit_start + pos;
            if counts[i] > 0 && counts[i + 1] > 0 {
                counts[i] -= 1;
                counts[i + 1] -= 1;
                blocks += 1;
            } else if pos < 7 && counts[i] > 0 && counts[i + 2] > 0 {
                counts[i] -= 1;
                counts[i + 2] -= 1;
                blocks += 1;
            }
        }
    }

    blocks
}

/// Tile kinds held exactly twice (pairs); three or more copies count as
/// triplets (or kan material) and are excluded.
fn pair_types(state: &CpuGameState) -> Vec<TileType> {
    let mut counts = [0u8; 34];
    for t in &state.my_hand {
        counts[t.get() as usize] += 1;
    }
    if let Some(d) = state.my_drawn {
        counts[d.get() as usize] += 1;
    }
    counts
        .iter()
        .enumerate()
        .filter(|&(_, &c)| c == 2)
        .map(|(i, _)| i as TileType)
        .collect()
}

/// #149: with six or more blocks, shed the weak ones
/// (edge/closed shapes, surplus pairs).
fn five_block_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if !ctx.attacking {
        return 0.0;
    }
    if count_blocks(ctx.state) < 6 {
        return 0.0;
    }

    let tt = c.tile.get();
    let counts = remaining_counts(ctx.state, c.tile);

    // With two or more pairs, one may be shed.
    if counts[tt as usize] == 1 && pair_types(ctx.state).len() >= 2 {
        return 4.0;
    }

    if tt < 27 && counts[tt as usize] == 0 {
        let pos = (tt % 9) as i32;
        let suit_start = tt - tt % 9;
        let has = |offset: i32| -> bool {
            let q = pos + offset;
            (0..9).contains(&q) && counts[(suit_start + q as TileType) as usize] > 0
        };
        let lower = has(-1);
        let upper = has(1);
        if lower != upper {
            // Edge shapes may be shed.
            let pair_low = if lower { pos - 1 } else { pos };
            if !(1..=6).contains(&pair_low) {
                return 6.0;
            }
        } else if !lower && !upper && (has(-2) || has(2)) {
            // So may closed shapes.
            return 6.0;
        }
    }

    0.0
}

/// #151: never break the only pair candidate.
fn sole_pair_protection(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if !ctx.attacking {
        return 0.0;
    }

    let pairs = pair_types(ctx.state);
    if pairs.len() != 1 || pairs[0] != c.tile.get() {
        return 0.0;
    }

    // A triplet can also supply the pair.
    let mut counts = [0u8; 34];
    for t in &ctx.state.my_hand {
        counts[t.get() as usize] += 1;
    }
    if let Some(d) = ctx.state.my_drawn {
        counts[d.get() as usize] += 1;
    }
    if counts.iter().any(|&n| n >= 3) {
        return 0.0;
    }

    -12.0
}

/// #153: dismantle shapes whose winning tiles are nearly dead.
///
/// Closed and edge shapes wait on one kind, so one remaining copy or
/// fewer makes them dead; a two-sided shape is treated the same when both
/// waits total two copies or fewer.
fn dead_shape_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if !ctx.attacking {
        return 0.0;
    }

    let tt = c.tile.get();
    if tt >= 27 {
        return 0.0;
    }

    let counts = remaining_counts(ctx.state, c.tile);
    if counts[tt as usize] > 0 {
        return 0.0; // Pairs/triplets are out of scope.
    }

    let pos = (tt % 9) as i32;
    let suit_start = tt - tt % 9;
    let has = |offset: i32| -> bool {
        let q = pos + offset;
        (0..9).contains(&q) && counts[(suit_start + q as TileType) as usize] > 0
    };

    let visible = ctx.state.visible_tile_counts();
    let remaining_of = |p: i32| -> u32 {
        if (0..9).contains(&p) {
            4u32.saturating_sub(visible[(suit_start + p as TileType) as usize] as u32)
        } else {
            0
        }
    };

    let lower = has(-1);
    let upper = has(1);

    if lower && upper {
        return 0.0; // Middle of a sequence.
    }

    if lower || upper {
        // Adjacent shape: two-sided waits on both ends, edge on one.
        let pair_low = if lower { pos - 1 } else { pos };
        let waits = remaining_of(pair_low - 1) + remaining_of(pair_low + 2);
        if waits <= 1 {
            return 10.0;
        }
        if waits <= 2 {
            return 4.0;
        }
        return 0.0;
    }

    if has(-2) || has(2) {
        // Closed shape: only the middle tile completes it.
        let mid = if has(-2) { pos - 1 } else { pos + 1 };
        let waits = remaining_of(mid);
        if waits <= 1 {
            return 10.0;
        }
        if waits <= 2 {
            return 4.0;
        }
    }

    0.0
}

/// #150 (strong): with three or more pairs, break up the ones that
/// convert to sequences most easily.
///
/// Applies only when the standard form is clearly closer than seven
/// pairs. Inside-tile pairs go first: the remaining tile becomes a
/// two-sided candidate. Honour pairs stay as pon material or the head.
fn excess_pair_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    if !ctx.attacking {
        return 0.0;
    }

    let pairs = pair_types(ctx.state);
    if pairs.len() < 3 || !pairs.contains(&c.tile.get()) {
        return 0.0;
    }

    let mut all_tiles = ctx.state.my_hand.clone();
    if let Some(drawn) = ctx.state.my_drawn {
        all_tiles.push(drawn);
    }
    let hand = Hand::new_with_melds(all_tiles, ctx.state.my_melds_for_analysis(), None);
    let normal = calc_shanten_number_by_form(&hand, Form::Normal);
    let seven_pairs = calc_shanten_number_by_form(&hand, Form::SevenPairs);
    if seven_pairs <= normal {
        return 0.0;
    }

    let tt = c.tile.get();
    if tt >= 27 {
        return 0.0; // Keep honour pairs.
    }
    match tt % 9 {
        0 | 8 => 3.0,
        _ => 5.0, // The freed inside tile keeps sequence potential.
    }
}

/// Sums every active heuristic's adjustment for one candidate.
pub fn discard_adjustment(ctx: &DiscardContext, candidate: &DiscardCandidate) -> f64 {
    discard_adjustment_with(DISCARD_HEURISTICS, ctx, candidate)
}

/// Sums adjustments from an explicit registry.
///
/// Heuristics whose group does not apply (see [`CpuConfig::uses`]) are
/// skipped without being computed; `heuristics_enabled` false disables everything (for A/B
/// comparison).
fn discard_adjustment_with(
    heuristics: &[DiscardHeuristic],
    ctx: &DiscardContext,
    candidate: &DiscardCandidate,
) -> f64 {
    if !ctx.config.heuristics_enabled {
        return 0.0;
    }
    heuristics
        .iter()
        // Checking the group only after `apply` made the default CPU run
        // the shanten searches of groups that are off, such as #454.
        .filter(|h| ctx.config.uses(h.group))
        .map(|h| {
            // A non-zero adjustment means the heuristic had a say (#410).
            let adjustment = (h.apply)(ctx, candidate);
            if adjustment != 0.0 && ctx.config.applies(h.group) {
                adjustment
            } else {
                0.0
            }
        })
        .sum()
}

/// Picks the hand's main route: seven pairs, thirteen orphans, or the
/// standard form (#154/#155/#156, #158-#161).
///
/// - Any meld forces the standard form (the others are closed-only).
/// - The orphan-kind count and score situation may select the Thirteen
///   Orphans route (#158-#161).
/// - Fewer than four pairs means standard (#154).
/// - Even with four pairs, standard wins when it is closer or the pairs
///   sit in composite shapes (#155).
/// - Five or more pairs closer than the standard form, a seven-pairs
///   tenpai included, mean seven pairs (#418).
/// - When most pairs are "stiff" (honours, terminals, isolated suit
///   pairs that cannot extend sideways), head for seven pairs (#156).
///
/// `allow_kokushi` false never picks Thirteen Orphans, for a CPU whose
/// [`HeuristicGroup::Kokushi`] is switched off.
pub(crate) fn preferred_form(state: &CpuGameState, allow_kokushi: bool) -> Form {
    preferred_route(state, allow_kokushi).0
}

/// The rule by which [`preferred_route`] chose the route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteRule {
    /// A meld leaves only the standard form.
    Melded,
    /// Thirteen Orphans is viable (#158-#161).
    ThirteenOrphans,
    /// Fewer than four pairs (#154).
    FewPairs,
    /// Four or more pairs, but the standard form is closer or most pairs
    /// extend sideways (#155).
    Composite,
    /// Five or more pairs, closer than the standard form (#418).
    ManyPairs,
    /// Mostly stiff pairs (#156).
    StiffPairs,
}

impl RouteRule {
    /// The group that lifts this rule's choice of route in
    /// [`route_lock_bonus`] (#460). [`HeuristicGroup::Kokushi`] already
    /// gates the Thirteen Orphans route. A melded hand, and a seven-pairs
    /// route that is strictly closer (#418), cost no discard anything: a
    /// melded hand has only the standard form, and one discard cannot put
    /// the standard form ahead of a closer seven pairs. A group of their
    /// own would measure nothing.
    fn group(self) -> Option<HeuristicGroup> {
        match self {
            RouteRule::Melded | RouteRule::ThirteenOrphans | RouteRule::ManyPairs => None,
            RouteRule::FewPairs => Some(HeuristicGroup::FewPairsStandard),
            RouteRule::Composite => Some(HeuristicGroup::CompositeStandard),
            RouteRule::StiffPairs => Some(HeuristicGroup::StiffSevenPairs),
        }
    }
}

/// [`preferred_form`], with the rule that chose it.
fn preferred_route(state: &CpuGameState, allow_kokushi: bool) -> (Form, RouteRule) {
    if !state.my_melds().is_empty() {
        return (Form::Normal, RouteRule::Melded);
    }

    let mut all_tiles = state.my_hand.clone();
    if let Some(drawn) = state.my_drawn {
        all_tiles.push(drawn);
    }

    if allow_kokushi && kokushi_route_viable(state, &all_tiles) {
        return (Form::ThirteenOrphans, RouteRule::ThirteenOrphans);
    }

    let pairs = pair_types(state);
    if pairs.len() < 4 {
        return (Form::Normal, RouteRule::FewPairs);
    }

    let hand = Hand::new(all_tiles.clone(), None);
    let seven_pairs = calc_shanten_number_by_form(&hand, Form::SevenPairs);
    let normal = calc_shanten_number_by_form(&hand, Form::Normal);
    if seven_pairs > normal {
        return (Form::Normal, RouteRule::Composite);
    }
    // #418: five or more pairs closer than the normal hand, a seven-pairs
    // tenpai included, are past the stage where pair quality decides.
    if pairs.len() >= 5 && seven_pairs < normal {
        return (Form::SevenPairs, RouteRule::ManyPairs);
    }

    // Pair quality: mostly stiff pairs leans seven pairs.
    let mut counts = [0u8; 34];
    for t in &all_tiles {
        counts[t.get() as usize] += 1;
    }
    let stiff = pairs
        .iter()
        .filter(|&&tt| is_stiff_pair(&counts, tt))
        .count();
    if stiff * 2 > pairs.len() {
        (Form::SevenPairs, RouteRule::StiffPairs)
    } else {
        (Form::Normal, RouteRule::Composite)
    }
}

/// Whether Thirteen Orphans should be the main route (#158-#161).
///
/// - #160: 10+ orphan kinds make it the main route.
/// - #158: 8-9 kinds qualify when at least as close as the other forms;
///   7 kinds only when the normal hand is hopeless (5+ shanten).
/// - #159: when far behind, chase from 7 kinds even if slightly farther —
///   a yakuman is worth the comeback.
/// - #161: a missing requirement that is dead (4 visible) makes the form
///   impossible; from mid-game, two or more missing kinds with at most
///   one copy left also abandon the chase. This is our own decision, so
///   all visibility including our own hand counts.
///
/// [`too_few_orphans`] then drops the route for a strong CPU with fewer
/// than ten kinds.
fn kokushi_route_viable(state: &CpuGameState, all_tiles: &[Tile]) -> bool {
    let mut counts = [0u8; 34];
    for t in all_tiles {
        counts[t.get() as usize] += 1;
    }
    let kinds = orphan_kinds(state);
    if kinds < 7 {
        return false;
    }

    // #161: dead-tile checks on missing requirements.
    let visible = state.visible_tile_counts();
    let missing_dead = ORPHAN_TYPES
        .iter()
        .any(|&t| counts[t as usize] == 0 && visible[t as usize] >= 4);
    if missing_dead {
        return false;
    }
    let thin_missing = ORPHAN_TYPES
        .iter()
        .filter(|&&t| counts[t as usize] == 0 && visible[t as usize] >= 3)
        .count();
    if state.turn() >= 7 && thin_missing >= 2 {
        return false;
    }

    if kinds >= 10 {
        return true;
    }

    let hand = Hand::new(all_tiles.to_vec(), None);
    let orphans = calc_shanten_number_by_form(&hand, Form::ThirteenOrphans);
    let best_other = calc_shanten_number_by_form(&hand, Form::Normal)
        .min(calc_shanten_number_by_form(&hand, Form::SevenPairs));

    if kinds >= 8 && orphans <= best_other {
        return true;
    }

    if is_far_behind(state) && orphans.as_i32() <= best_other.as_i32() + 1 {
        return true;
    }

    orphans <= best_other && best_other.as_i32() >= 5
}

/// How many of the 13 terminals and honours the hand holds, the drawn tile
/// included.
pub(crate) fn orphan_kinds(state: &CpuGameState) -> usize {
    ORPHAN_TYPES
        .iter()
        .filter(|&&t| {
            let mut tiles = state.my_hand.iter().chain(&state.my_drawn);
            tiles.any(|tile| tile.get() == t)
        })
        .count()
}

/// Whether the hand has too few orphan kinds for Thirteen Orphans under
/// [`HeuristicGroup::TenOrphanKinds`], however close the form is. From
/// fewer, a strong CPU wins more by building a standard hand, even far
/// behind.
pub(crate) fn too_few_orphans(state: &CpuGameState, config: &CpuConfig) -> bool {
    let needed = if config.personality == CpuPersonality::HighValue {
        9
    } else {
        10
    };
    orphan_kinds(state) < needed && config.applies(HeuristicGroup::TenOrphanKinds)
}

/// Whether we are far behind (#159): last place and 8000+ points off the
/// lead, or 16000+ off it from any place — situations where chasing a
/// yakuman gains value.
pub(crate) fn is_far_behind(state: &CpuGameState) -> bool {
    let gap = state.gap_to_leader();
    gap >= 16000 || (state.is_last() && gap >= 8000)
}

/// Whether a pair is "stiff" (#156): honours, terminals, or isolated
/// suit pairs with no neighbour within two ranks rarely become
/// sequences, which suits seven pairs.
fn is_stiff_pair(counts: &[u8; 34], tile_type: TileType) -> bool {
    if tile_type >= 27 {
        return true; // honour
    }
    let pos = (tile_type % 9) as i32;
    if pos == 0 || pos == 8 {
        return true; // terminal
    }
    let suit_start = tile_type - tile_type % 9;
    let near = |offset: i32| -> bool {
        let q = pos + offset;
        (0..9).contains(&q) && q != pos && counts[(suit_start + q as TileType) as usize] > 0
    };
    !(near(-2) || near(-1) || near(1) || near(2))
}

/// The route [`HeuristicGroup::RouteLock`] follows and the group of the
/// rule that chose it, if it has one. `None` while defending and under a
/// yaku aim, which leave the discard alone.
///
/// When the group of the rule that chose the route ([`RouteRule::group`])
/// is off, only that rule's choice between the standard form and seven
/// pairs is lifted, so that each rule can be measured alone (#460): the
/// route is then `None`, the closer of the two (see [`shanten_along`]).
fn locked_route(ctx: &DiscardContext) -> Option<(Option<Form>, Option<HeuristicGroup>)> {
    if !ctx.attacking {
        return None;
    }

    // #401: a yaku aim measures its own distance, and a locked route is
    // not chosen again.
    match aimed_form(ctx.state, ctx.config) {
        Some(Form::Normal) => None,
        Some(route) => Some((Some(route), None)),
        None => {
            let (route, rule) = match preferred_route(ctx.state, true) {
                (Form::ThirteenOrphans, _)
                    if !ctx.config.applies(HeuristicGroup::Kokushi)
                        || too_few_orphans(ctx.state, ctx.config) =>
                {
                    preferred_route(ctx.state, false)
                }
                chosen => chosen,
            };
            Some(match rule.group() {
                // Leaving the discard alone here let the base score's
                // overall shanten, Thirteen Orphans included, rank discards:
                // with #154's rule off, a hand broke sequences for a
                // Thirteen Orphans that #161 had given up (#460).
                Some(group) if !ctx.config.uses(group) => (None, None),
                group => (Some(route), group),
            })
        }
    }
}

/// The shanten along `route`, or with `None` along the closer of the
/// standard form and seven pairs.
fn shanten_along(hand: &Hand, route: Option<Form>) -> ShantenNumber {
    match route {
        Some(route) => calc_shanten_number_by_form(hand, route),
        None => calc_shanten_number_by_form(hand, Form::Normal)
            .min(calc_shanten_number_by_form(hand, Form::SevenPairs)),
    }
}

/// The concealed tiles left after discarding `tile`, or `None` if it is not
/// in the hand.
fn tiles_after_discard(state: &CpuGameState, tile: Tile) -> Option<Vec<Tile>> {
    let mut remaining = state.my_hand.clone();
    remaining.extend(state.my_drawn);
    let pos = remaining.iter().position(|t| *t == tile)?;
    remaining.remove(pos);
    Some(remaining)
}

/// #154/#155/#156: penalize discards that stray from the chosen route.
///
/// The overall shanten (min across forms) drifts towards seven pairs as
/// pairs accumulate, so the difference between the route's shanten and
/// the overall shanten becomes a penalty — effectively ranking discards
/// by the chosen route's shanten. A Thirteen Orphans hand that is not the
/// route costs too, whichever rule is off (#460).
fn route_lock_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    let Some((route, rule_group)) = locked_route(ctx) else {
        return 0.0;
    };
    let Some(remaining) = tiles_after_discard(ctx.state, c.tile) else {
        return 0.0;
    };

    let hand = Hand::new_with_melds(remaining, ctx.state.my_melds_for_analysis(), None);
    let target = shanten_along(&hand, route);
    let overall = calc_shanten_number(&hand);

    let diff = (target.as_i32() - overall.as_i32()).max(0);
    // The rule had a say only where its route costs more than the closer
    // form would (#410). Recording it wherever the penalty was non-zero
    // also counted giving up a Thirteen Orphans that is not the route,
    // which stays with the rule switched off; the registry records that
    // under RouteLock (#460).
    if let Some(group) = rule_group.filter(|_| target > shanten_along(&hand, None)) {
        ctx.config.applies(group);
    }
    -(diff as f64) * 100.0
}

/// #460: score the acceptance along the chosen route.
///
/// [`route_lock_bonus`] ranks discards by the route's shanten, but the base
/// score counts the tiles that bring the nearest form closer. With three
/// pairs, a discard that kept them counted only the few tiles that make a
/// fourth pair, and one that broke a pair counted every tile that helps
/// either form. The CPU broke the pair and kept a lone honour, although the
/// standard form it was locked to gained nothing from that.
fn route_acceptance_bonus(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    acceptance_along_route(ctx, c).map_or(0.0, |(_, along_route)| {
        (f64::from(along_route) - f64::from(c.acceptance_count)) * ctx.config.params.speed_weight
    })
}

/// The shanten and acceptance along the chosen route after the discard, or
/// `None` where the candidate's own already are the route's (#460).
fn acceptance_along_route(
    ctx: &DiscardContext,
    c: &DiscardCandidate,
) -> Option<(ShantenNumber, u32)> {
    // An open hand has only one form, so its acceptance is already right.
    if !ctx.config.uses(HeuristicGroup::RouteLock)
        || !ctx.config.level.uses_acceptance_count()
        || !ctx.state.my_melds().is_empty()
    {
        return None;
    }
    let (route, _) = locked_route(ctx)?;
    let remaining = tiles_after_discard(ctx.state, c.tile)?;

    let hand = Hand::new(remaining.clone(), None);
    let target = shanten_along(&hand, route);
    let others_farther = [Form::Normal, Form::SevenPairs, Form::ThirteenOrphans]
        .into_iter()
        .filter(|&form| match route {
            Some(route) => form != route,
            None => form == Form::ThirteenOrphans,
        })
        .all(|form| calc_shanten_number_by_form(&hand, form) > target);
    // One tile cannot bring a farther form past the route, so the count in
    // the base score is the route's own.
    if others_farther {
        return None;
    }
    let visible = ctx.state.visible_tile_counts();
    let along_route = count_acceptance_by(&remaining, &[], &visible, target, |hand| {
        shanten_along(hand, route)
    });
    Some((target, along_route))
}

// ============================================================================
// Call heuristics.
//
// Unlike discard heuristics (summed adjustments), a call is a discrete
// decision, expressed as forbid / encourage / neutral. Forbid wins over
// encourage.
// ============================================================================

/// Context for call decisions.
pub struct CallContext<'a> {
    /// The game state as the CPU sees it
    pub state: &'a CpuGameState,
    /// CPU configuration
    pub config: &'a CpuConfig,
}

/// Heuristic verdict on a call or kan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallJudgement {
    /// The heuristics forbid the call
    Forbid,
    /// The heuristics encourage it, overriding personality/aggressiveness
    Encourage,
    /// The heuristics abstain; personality/aggressiveness decides
    Neutral,
}

/// Heuristic verdict on a pon.
///
/// Applies:
/// - avoid the bare pair (#166, weak+): never make a fourth meld;
/// - no yakuless calls (#162, weak+); the toitoi/kuitan prospects use
///   the stricter #157/#164 conditions from normal up;
/// - suppress cheap distant calls (#165, normal+): no yaku-less 2+
///   shanten calls (the dealer is exempt);
/// - no call far from tenpai (normal+, but not speedy CPUs), but for a value
///   honour with no one in riichi;
/// - pon value-honour pairs early (#163, weak+), whatever the
///   personality.
///
/// The caller has already verified that the call lowers the shanten, or is
/// worth it all the same ([`is_worthwhile_honour_pon`]).
pub fn judge_pon(ctx: &CallContext, called_tile: Tile) -> CallJudgement {
    if !ctx.config.heuristics_enabled {
        return CallJudgement::Neutral;
    }

    if ctx.state.my_melds().len() >= 3 && ctx.config.applies(HeuristicGroup::AvoidBareTanki) {
        return CallJudgement::Forbid;
    }

    let yakuhai = is_yakuhai(
        called_tile.get(),
        ctx.state.my_seat_wind,
        ctx.state.round_wind,
    );
    if let Some((hand_after, melds_after)) = hand_after_pon(ctx.state, called_tile) {
        // #401: no call that rules out the aim; one that keeps a yaku aim
        // has its yaku prospect.
        let keeps_aim = call_keeps_aim(ctx, &hand_after, &melds_after);
        if keeps_aim == Some(false) {
            return CallJudgement::Forbid;
        }

        if !has_yaku_prospect_with_rules(
            &hand_after,
            &melds_after,
            ctx.state.my_seat_wind,
            ctx.state.round_wind,
            ctx.config.applies(HeuristicGroup::StrictProspect),
            ctx.state.opened_all_inside,
        ) && !(ctx.config.yaku_calls == Some(YakuCallStyle::Broad)
            && straight_route(ctx.state, &hand_after, &melds_after).is_some())
            && keeps_aim != Some(true)
            && ctx.config.applies(HeuristicGroup::NoYakuCall)
        {
            return CallJudgement::Forbid;
        }

        if !yaku_call_allowed(ctx, &hand_after, &melds_after) {
            return CallJudgement::Forbid;
        }

        // The search is costly, so it runs only with the group on.
        if ctx.config.uses(HeuristicGroup::LiveTileCalls)
            && is_dead_call(ctx, &hand_after, &melds_after)
            && ctx.config.applies(HeuristicGroup::LiveTileCalls)
        {
            return CallJudgement::Forbid;
        }

        if ctx.config.uses(HeuristicGroup::CheapDistantCall)
            && is_cheap_distant_call(ctx.state, &hand_after, &melds_after, ctx.config)
            && ctx.config.applies(HeuristicGroup::CheapDistantCall)
        {
            return CallJudgement::Forbid;
        }

        if ctx.config.uses(HeuristicGroup::FarBehindValue)
            && is_cheap_far_behind_call(ctx.state, &hand_after, &melds_after)
            && ctx.config.applies(HeuristicGroup::FarBehindValue)
        {
            return CallJudgement::Forbid;
        }

        if ctx.config.uses(HeuristicGroup::DistantCall)
            && is_distant_call(ctx, yakuhai)
            && ctx.config.applies(HeuristicGroup::DistantCall)
        {
            return CallJudgement::Forbid;
        }

        // The search is costly, so it runs last and only with the group on.
        if ctx.config.uses(HeuristicGroup::WorthwhileCall)
            && !yakuhai
            && is_losing_call(ctx.state, &hand_after, &melds_after)
            && ctx.config.applies(HeuristicGroup::WorthwhileCall)
        {
            return CallJudgement::Forbid;
        }
    }

    if yakuhai && ctx.config.applies(HeuristicGroup::YakuhaiPon) {
        return CallJudgement::Encourage;
    }

    CallJudgement::Neutral
}

/// #404: whether the call suits the configured [`YakuCallStyle`]. The
/// settled styles refuse a call whose yaku is not settled when made.
fn yaku_call_allowed(ctx: &CallContext, hand_after: &[Tile], melds_after: &[Meld]) -> bool {
    match ctx.config.yaku_calls {
        Some(YakuCallStyle::Settled) => yaku_settled(ctx.state, hand_after, melds_after),
        Some(YakuCallStyle::SettledOrKuitan) => {
            yaku_settled(ctx.state, hand_after, melds_after)
                || kuitan_with_few_orphans(ctx.state, hand_after, melds_after)
        }
        _ => true,
    }
}

/// #404: whether the hand after a call already holds its yaku: a
/// value-honour triplet, simples only (where open All Simples counts), or
/// a flush.
pub(crate) fn yaku_settled(
    state: &CpuGameState,
    hand_after: &[Tile],
    melds_after: &[Meld],
) -> bool {
    let tiles = || {
        hand_after
            .iter()
            .chain(melds_after.iter().flat_map(|m| &m.tiles))
    };
    let mut counts = [0u8; 34];
    for t in tiles() {
        counts[t.get() as usize] += 1;
    }
    if get_yakuhai_types(state.my_seat_wind, state.round_wind)
        .iter()
        .any(|&yh| counts[yh as usize] >= 3)
    {
        return true;
    }
    if state.opened_all_inside && tiles().all(|t| !t.is_1_9_honour()) {
        return true;
    }
    let mut suits_used = [false; 3];
    for t in tiles().filter(|t| t.get() < 27) {
        suits_used[(t.get() / 9) as usize] = true;
    }
    suits_used.iter().filter(|&&u| u).count() <= 1
}

/// #404: an All Simples call with up to two terminals or honours left in
/// the hand, which the #164 prospect accepts.
fn kuitan_with_few_orphans(
    state: &CpuGameState,
    hand_after: &[Tile],
    melds_after: &[Meld],
) -> bool {
    state.opened_all_inside
        && melds_after
            .iter()
            .all(|m| m.tiles.iter().all(|t| !t.is_1_9_honour()))
        && hand_after.iter().filter(|t| t.is_1_9_honour()).count() <= 2
}

/// #404: the nine tiles of a Mixed Triple Sequence or Pure Straight the
/// hand can still make: every called sequence belongs to it, at most one
/// other meld, and at most two of its tiles missing, each with a copy
/// left. The pattern missing the fewest wins.
pub(crate) fn straight_route(
    state: &CpuGameState,
    hand: &[Tile],
    melds: &[Meld],
) -> Option<[TileType; 9]> {
    straight_fits(state, hand, melds)
        .into_iter()
        .min_by_key(|fit| fit.missing)
        .map(|fit| fit.pattern)
}

/// #404: shanten toward the nearest pattern of [`straight_route`]: the
/// pattern's missing tiles and what the hand's other tiles need for the
/// last meld and the pair, less one. A tenpai counts only through a wait
/// with a copy left that scores a yaku; otherwise the hand is a step away.
pub(crate) fn straight_route_shanten(
    state: &CpuGameState,
    hand: &[Tile],
    melds: &[Meld],
) -> Option<i32> {
    let visible = state.visible_tile_counts();
    let shanten = straight_fits(state, hand, melds)
        .iter()
        .map(|fit| (fit.missing + tiles_for_rest(&fit.rest, 1 - fit.others, &fit.taken)) as i32 - 1)
        .min()?;
    if shanten > 0 {
        return Some(shanten);
    }
    let winnable = waiting_tiles(hand, melds).iter().any(|&wait| {
        visible[wait as usize] < 4 && estimate_ron_han(state, hand, melds, wait).is_some()
    });
    Some(if winnable { shanten } else { 1 })
}

/// A pattern of [`straight_route`] that the hand can still make.
struct StraightFit {
    pattern: [TileType; 9],
    /// Pattern tiles neither in the hand nor called
    missing: u32,
    /// The hand's tiles outside the pattern, by kind
    rest: [u8; 34],
    /// Melds outside the pattern: none or one
    others: u32,
    /// Copies of each kind visible or still to be drawn for the pattern
    taken: [u8; 34],
}

fn straight_fits(state: &CpuGameState, hand: &[Tile], melds: &[Meld]) -> Vec<StraightFit> {
    let visible = state.visible_tile_counts();
    let mut counts = [0u8; 34];
    for t in hand {
        counts[t.get() as usize] += 1;
    }
    let triples = (0..7).map(|r| {
        [
            r,
            r + 1,
            r + 2,
            r + 9,
            r + 10,
            r + 11,
            r + 18,
            r + 19,
            r + 20,
        ]
    });
    let straights = (0..3).map(|s: TileType| std::array::from_fn(|i| s * 9 + i as TileType));
    let mut fits = Vec::new();
    'pattern: for pattern in triples.chain(straights) {
        let sequences = [&pattern[0..3], &pattern[3..6], &pattern[6..9]];
        let mut melded = [false; 3];
        let mut others = 0;
        for meld in melds {
            let mut types: Vec<TileType> = meld.tiles.iter().map(Tile::get).collect();
            types.sort_unstable();
            let slot = (meld.category == MeldType::Chi)
                .then(|| (0..3).find(|&i| !melded[i] && sequences[i] == types.as_slice()))
                .flatten();
            match slot {
                Some(i) => melded[i] = true,
                None => others += 1,
            }
        }
        if others > 1 {
            continue;
        }
        let mut left = counts;
        let mut taken = visible;
        let mut missing = 0;
        for (i, sequence) in sequences.iter().enumerate() {
            if melded[i] {
                continue;
            }
            for &t in *sequence {
                if left[t as usize] > 0 {
                    left[t as usize] -= 1;
                } else if visible[t as usize] >= 4 {
                    continue 'pattern;
                } else {
                    missing += 1;
                    taken[t as usize] += 1;
                }
            }
        }
        if missing <= 2 {
            fits.push(StraightFit {
                pattern,
                missing,
                rest: left,
                others,
                taken,
            });
        }
    }
    fits
}

/// Tiles still needed to make `need` melds, at most one, and a pair from
/// the tiles in `counts`. `taken` counts the copies of each kind visible or
/// already drawn for something else: a block counts only through draws with
/// copies left, and the pair only through the copies the meld leaves.
fn tiles_for_rest(counts: &[u8; 34], need: u32, taken: &[u8; 34]) -> u32 {
    let drawable = |taken: &[u8; 34], tiles: &[usize]| {
        tiles
            .iter()
            .all(|&u| usize::from(taken[u]) + tiles.iter().filter(|&&v| v == u).count() <= 4)
    };
    let pair = |counts: &[u8; 34], taken: &[u8; 34]| {
        if counts.iter().any(|&c| c >= 2) {
            0
        } else if (0..34).any(|t| counts[t] == 1 && drawable(taken, &[t])) {
            1
        } else {
            2
        }
    };
    if need == 0 {
        return pair(counts, taken);
    }
    let mut best = 3 + pair(counts, taken);
    for t in (0..34).filter(|&t| counts[t] > 0) {
        let rank = t % 9;
        let suited = t < 27;
        // A meld from t, by the tiles held and the ways to complete it:
        // complete, two tiles of one, or t alone.
        let mut blocks = vec![(vec![t, t, t], vec![vec![]]), (vec![t, t], vec![vec![t]])];
        let mut alone = vec![vec![t, t]];
        if suited {
            if rank >= 2 {
                alone.push(vec![t - 2, t - 1]);
            }
            if (1..=7).contains(&rank) {
                alone.push(vec![t - 1, t + 1]);
            }
            if rank <= 6 {
                alone.push(vec![t + 1, t + 2]);
                blocks.push((vec![t, t + 1, t + 2], vec![vec![]]));
                blocks.push((vec![t, t + 2], vec![vec![t + 1]]));
            }
            if rank <= 7 {
                let mut ends = Vec::new();
                if rank >= 1 {
                    ends.push(vec![t - 1]);
                }
                if rank <= 6 {
                    ends.push(vec![t + 2]);
                }
                blocks.push((vec![t, t + 1], ends));
            }
        }
        blocks.push((vec![t], alone));
        for (tiles, completions) in blocks {
            let mut left = *counts;
            let held = tiles.iter().all(|&u| {
                let ok = left[u] > 0;
                left[u] = left[u].saturating_sub(1);
                ok
            });
            if !held {
                continue;
            }
            for draws in completions.iter().filter(|draws| drawable(taken, draws)) {
                let mut after = *taken;
                for &u in draws {
                    after[u] += 1;
                }
                best = best.min(draws.len() as u32 + pair(&left, &after));
            }
        }
    }
    best
}

/// Penalty for discarding a tile an open hand's only yaku, a Mixed Triple
/// Sequence or Pure Straight, needs (#404, [`YakuCallStyle::Broad`]).
const STRAIGHT_ROUTE_PENALTY: f64 = 60.0;

/// #404: with [`YakuCallStyle::Broad`], an open hand relying on a Mixed
/// Triple Sequence or Pure Straight keeps its last copy of each tile the
/// pattern needs.
fn straight_route_penalty(ctx: &DiscardContext, c: &DiscardCandidate) -> f64 {
    let state = ctx.state;
    if ctx.config.yaku_calls != Some(YakuCallStyle::Broad)
        || ctx.config.level < CpuLevel::Normal
        || !ctx.attacking
        || !state.my_melds().iter().any(|m| m.from != MeldFrom::Myself)
    {
        return 0.0;
    }
    let mut all_tiles = state.my_hand.clone();
    all_tiles.extend(state.my_drawn);
    let melds = state.my_melds_for_analysis();
    if all_tiles.iter().filter(|t| t.get() == c.tile.get()).count() != 1
        || has_yaku_prospect_with_rules(
            &all_tiles,
            &melds,
            state.my_seat_wind,
            state.round_wind,
            true,
            state.opened_all_inside,
        )
    {
        return 0.0;
    }
    match straight_route(state, &all_tiles, &melds) {
        Some(pattern) if pattern.contains(&c.tile.get()) => -STRAIGHT_ROUTE_PENALTY,
        _ => 0.0,
    }
}

/// Live tiles completing a closed hand's shape at or above which it
/// passes on the chi and draws the tile itself (#402).
const LIVE_TILES_TO_WAIT: u32 = 6;

/// #402 (normal+): whether a call cannot pay off with the tiles left: the
/// yaku it relies on is a value-honour pair with no copy left, or after it
/// no live tile advances the hand.
fn is_dead_call(ctx: &CallContext, hand_after: &[Tile], melds_after: &[Meld]) -> bool {
    let state = ctx.state;
    let visible = state.visible_tile_counts();
    let strict = ctx.config.uses(HeuristicGroup::StrictProspect);
    let prospect = |visible: Option<&[u8; 34]>| {
        has_yaku_prospect_seeing(
            hand_after,
            melds_after,
            state.my_seat_wind,
            state.round_wind,
            strict,
            state.opened_all_inside,
            visible,
        )
    };
    (prospect(None) && !prospect(Some(&visible)))
        || acceptance_after_call(state, hand_after, melds_after) == 0
}

/// How many steps our hand is from tenpai before a call.
fn steps_before_call(state: &CpuGameState) -> i32 {
    let hand = Hand::new_with_melds(state.my_hand.clone(), state.my_melds_for_analysis(), None);
    calc_shanten_number(&hand).as_i32()
}

/// Whether a call comes too far from tenpai to be worth the riichi and the
/// safe tiles it gives up, dora or not. The pon of a value honour (`yakuhai`)
/// secures a yaku, but not even that is worth it against a riichi, which
/// leaves no time for the steps that remain.
///
/// A speedy CPU calls early all the same. That is its style, not its best
/// play.
fn is_distant_call(ctx: &CallContext, yakuhai: bool) -> bool {
    if ctx.config.personality == CpuPersonality::Speedy {
        return false;
    }
    let steps = steps_before_call(ctx.state);
    (steps >= 3 && !yakuhai) || (steps >= 2 && ctx.state.opponent_in_riichi())
}

/// Share of the points to expect that a call must leave at the least if it
/// makes the hand tenpai. The tenpai makes up for the rest: the hand is over
/// sooner, and the draw pays it. Two steps away, that made no difference.
const TENPAI_CALL_SHARE: f64 = 0.8;

/// Whether a call one or two steps from tenpai leaves too few of the points the
/// hand can expect without it: it speeds the hand up, but gives up the riichi
/// and often a yaku or the better shape.
fn is_losing_call(state: &CpuGameState, hand_after: &[Tile], melds_after: &[Meld]) -> bool {
    // Where any win settles the placement, its points do not matter.
    if any_win_will_do(state) {
        return false;
    }
    let steps = steps_before_call(state);
    if !(1..=2).contains(&steps) {
        return false;
    }
    // A call one step away may also leave the hand where it is, for a yaku or
    // for more tiles to draw.
    let share = if leaves_tenpai(hand_after, melds_after) {
        TENPAI_CALL_SHARE
    } else {
        1.0
    };
    expected_points_after_call(state, hand_after, melds_after)
        < share * expected_points(state, steps as usize)
}

/// Whether the hand after a call is tenpai with one of the discards allowed.
fn leaves_tenpai(hand_after: &[Tile], melds_after: &[Meld]) -> bool {
    let forbidden = melds_after
        .last()
        .map(Meld::forbidden_swap_tiles)
        .unwrap_or_default();
    (0..hand_after.len())
        .filter(|&i| !forbidden.contains(&hand_after[i].get()))
        .any(|i| {
            let mut rest = hand_after.to_vec();
            rest.remove(i);
            calc_shanten_number(&Hand::new_with_melds(rest, melds_after.to_vec(), None)).is_ready()
        })
}

/// Whether the pon of a value honour is worth it though it brings the hand no
/// closer to tenpai: with its yaku secured, the hand can call for all the rest.
/// A hand with three of them has the yaku already.
///
/// One or two steps from tenpai, the points to expect decide, even where the
/// pon leads from one step for Seven Pairs to two. They are not searched
/// deeper than that, and no other pon that leaves the hand farther gained
/// anything when played out, so those are refused. Farther away, only a CPU
/// that likes to call gives up its closed hand.
///
/// Against a riichi there is no time for it, nor with too few turns left to
/// win at a step a turn: then both hands can expect nothing, and the pon costs
/// a draw that could still make tenpai. A hand that is as close to Thirteen
/// Orphans has better to do.
pub(crate) fn is_worthwhile_honour_pon(ctx: &CallContext, called_tile: Tile) -> bool {
    let state = ctx.state;
    let held = state
        .my_hand
        .iter()
        .filter(|t| t.get() == called_tile.get());
    if state.opponent_in_riichi() || held.count() > 2 {
        return false;
    }
    let steps = steps_before_call(state);
    let hand = Hand::new_with_melds(state.my_hand.clone(), state.my_melds_for_analysis(), None);
    if steps < 1 || calc_shanten_number_by_form(&hand, Form::ThirteenOrphans).as_i32() <= steps {
        return false;
    }
    let Some((hand_after, melds_after)) = hand_after_pon(state, called_tile) else {
        return false;
    };
    let after = Hand::new_with_melds(hand_after.clone(), melds_after.clone(), None);
    let steps_after = calc_shanten_number(&after).as_i32();
    let turns = (state.remaining_tiles / state.player_count()) as i32;
    if steps_after > steps.max(2) || steps_after >= turns {
        return false;
    }
    if steps > 2 {
        return ctx.config.params.call_aggressiveness >= 0.5;
    }
    let points = expected_points_after_call(state, &hand_after, &melds_after);
    points > 0.0 && points >= expected_points(state, steps as usize)
}

/// #402: tiles left that advance the hand after a call, after its best
/// discard. A discard that leaves tenpai counts only the waits with a copy
/// left that carry a yaku, since the open hand can win on no other.
pub(crate) fn acceptance_after_call(
    state: &CpuGameState,
    hand_after: &[Tile],
    melds_after: &[Meld],
) -> u32 {
    let visible = state.visible_tile_counts();
    let shanten_of = |tiles: &[Tile]| {
        calc_shanten_number(&Hand::new_with_melds(
            tiles.to_vec(),
            melds_after.to_vec(),
            None,
        ))
    };
    let shanten = shanten_of(hand_after);
    (0..hand_after.len())
        .filter_map(|i| {
            let mut rest = hand_after.to_vec();
            rest.remove(i);
            let after = shanten_of(&rest);
            if after > shanten {
                return None;
            }
            if !after.is_ready() {
                return Some(count_acceptance(&rest, melds_after, &visible, after));
            }
            Some(
                waiting_tiles(&rest, melds_after)
                    .into_iter()
                    .filter(|&wait| estimate_ron_han(state, &rest, melds_after, wait).is_some())
                    .map(|wait| 4u32.saturating_sub(u32::from(visible[wait as usize])))
                    .sum(),
            )
        })
        .max()
        .unwrap_or(0)
}

/// #402 (normal+): whether a closed hand had better draw the tile a chi
/// would take: [`LIVE_TILES_TO_WAIT`] or more copies of the tiles that
/// complete the shape are left. An open hand has no closed value to keep.
fn chi_waits_for_the_draw(state: &CpuGameState, called_tile: Tile, hand_tiles: [Tile; 2]) -> bool {
    if state.my_melds().iter().any(|m| m.from != MeldFrom::Myself) {
        return false;
    }
    let (lo, hi) = {
        let (a, b) = (hand_tiles[0].get(), hand_tiles[1].get());
        (a.min(b), a.max(b))
    };
    let rank = |t: TileType| t % 9;
    let completing: Vec<TileType> = if hi - lo == 2 {
        vec![lo + 1]
    } else {
        let mut tiles = Vec::new();
        if rank(lo) > 0 {
            tiles.push(lo - 1);
        }
        if rank(hi) < 8 {
            tiles.push(hi + 1);
        }
        tiles
    };
    debug_assert!(completing.contains(&called_tile.get()));
    let visible = state.visible_tile_counts();
    let live: u32 = completing
        .iter()
        .map(|&t| 4u32.saturating_sub(visible[t as usize] as u32))
        .sum();
    live >= LIVE_TILES_TO_WAIT
}

/// Heuristic verdict on a chii.
///
/// Applies the same rules as `judge_pon` minus the value-honour
/// encouragement: avoid the bare pair (#166), no yakuless calls (#162,
/// with strict #157/#164 prospects from normal up), suppress cheap distant
/// calls (#165, normal+), and no call far from tenpai (normal+, but not
/// speedy CPUs).
///
/// The caller has already verified the call lowers the shanten.
pub fn judge_chi(ctx: &CallContext, called_tile: Tile, hand_tiles: [Tile; 2]) -> CallJudgement {
    if !ctx.config.heuristics_enabled {
        return CallJudgement::Neutral;
    }

    if ctx.state.my_melds().len() >= 3 && ctx.config.applies(HeuristicGroup::AvoidBareTanki) {
        return CallJudgement::Forbid;
    }

    if ctx.config.uses(HeuristicGroup::LiveTileCalls)
        && chi_waits_for_the_draw(ctx.state, called_tile, hand_tiles)
        && ctx.config.applies(HeuristicGroup::LiveTileCalls)
    {
        return CallJudgement::Forbid;
    }

    if let Some((hand_after, melds_after)) = hand_after_chi(ctx.state, called_tile, hand_tiles) {
        // #401: no call that rules out the aim; one that keeps a yaku aim
        // has its yaku prospect.
        let keeps_aim = call_keeps_aim(ctx, &hand_after, &melds_after);
        if keeps_aim == Some(false) {
            return CallJudgement::Forbid;
        }

        if !has_yaku_prospect_with_rules(
            &hand_after,
            &melds_after,
            ctx.state.my_seat_wind,
            ctx.state.round_wind,
            ctx.config.applies(HeuristicGroup::StrictProspect),
            ctx.state.opened_all_inside,
        ) && !(ctx.config.yaku_calls == Some(YakuCallStyle::Broad)
            && straight_route(ctx.state, &hand_after, &melds_after).is_some())
            && keeps_aim != Some(true)
            && ctx.config.applies(HeuristicGroup::NoYakuCall)
        {
            return CallJudgement::Forbid;
        }

        if !yaku_call_allowed(ctx, &hand_after, &melds_after) {
            return CallJudgement::Forbid;
        }

        // The search is costly, so it runs only with the group on.
        if ctx.config.uses(HeuristicGroup::LiveTileCalls)
            && is_dead_call(ctx, &hand_after, &melds_after)
            && ctx.config.applies(HeuristicGroup::LiveTileCalls)
        {
            return CallJudgement::Forbid;
        }

        if ctx.config.uses(HeuristicGroup::CheapDistantCall)
            && is_cheap_distant_call(ctx.state, &hand_after, &melds_after, ctx.config)
            && ctx.config.applies(HeuristicGroup::CheapDistantCall)
        {
            return CallJudgement::Forbid;
        }

        if ctx.config.uses(HeuristicGroup::FarBehindValue)
            && is_cheap_far_behind_call(ctx.state, &hand_after, &melds_after)
            && ctx.config.applies(HeuristicGroup::FarBehindValue)
        {
            return CallJudgement::Forbid;
        }

        if ctx.config.uses(HeuristicGroup::DistantCall)
            && is_distant_call(ctx, false)
            && ctx.config.applies(HeuristicGroup::DistantCall)
        {
            return CallJudgement::Forbid;
        }

        // The search is costly, so it runs last and only with the group on.
        if ctx.config.uses(HeuristicGroup::WorthwhileCall)
            && is_losing_call(ctx.state, &hand_after, &melds_after)
            && ctx.config.applies(HeuristicGroup::WorthwhileCall)
        {
            return CallJudgement::Forbid;
        }
    }

    CallJudgement::Neutral
}

/// Smallest safety of the discard after a formal-tenpai call while an
/// opponent shows a threat (#409).
const KEISHIKI_CALL_MIN_SAFETY: f64 = 0.8;

/// #409 (normal+): whether a call near the exhaustive draw takes a formal
/// tenpai.
///
/// A tenpai earns the draw payment even without a yaku, so the yakuless
/// and personality call rules give way when the call turns a hand that is
/// not tenpai into one, and, with a threat shown, a discard that keeps the
/// tenpai is safe. A fourth meld stays forbidden (#166).
pub(crate) fn is_keishiki_call(
    ctx: &CallContext,
    hand_after: &[Tile],
    melds_after: &[Meld],
) -> bool {
    let state = ctx.state;
    if !ctx.config.uses(HeuristicGroup::KeishikiCall)
        || state.remaining_tiles > KEISHIKI_TILES
        || (state.my_melds().len() >= 3 && ctx.config.applies(HeuristicGroup::AvoidBareTanki))
    {
        return false;
    }
    let before = Hand::new_with_melds(state.my_hand.clone(), state.my_melds_for_analysis(), None);
    if calc_shanten_number(&before).is_ready_or_won() {
        return false;
    }
    // #401: not even a formal tenpai takes a call that rules out the aim.
    if call_keeps_aim(ctx, hand_after, melds_after) == Some(false) {
        return false;
    }

    let threat = defense::any_threat(state, ctx.config);
    let forbidden = melds_after
        .last()
        .map(Meld::forbidden_swap_tiles)
        .unwrap_or_default();
    (0..hand_after.len()).any(|i| {
        let tile = hand_after[i];
        if forbidden.contains(&tile.get()) {
            return false;
        }
        let mut rest = hand_after.to_vec();
        rest.remove(i);
        calc_shanten_number(&Hand::new_with_melds(rest, melds_after.to_vec(), None)).is_ready()
            && (!threat
                || defense::evaluate_safety(tile, state, ctx.config) >= KEISHIKI_CALL_MIN_SAFETY)
    }) && ctx.config.applies(HeuristicGroup::KeishikiCall)
}

/// Heuristic verdict on a concealed kan (#167, normal+).
///
/// - Never kan when it worsens the shanten (breaks the hand).
/// - Under an opponent's riichi, kan only when still tenpai afterwards:
///   the new dora indicator could inflate their hand.
pub fn judge_ankan(ctx: &CallContext, tile_type: TileType) -> CallJudgement {
    if !ctx.config.uses(HeuristicGroup::KanControl) {
        return CallJudgement::Neutral;
    }

    let mut all_tiles = ctx.state.my_hand.clone();
    if let Some(drawn) = ctx.state.my_drawn {
        all_tiles.push(drawn);
    }

    let melds = ctx.state.my_melds_for_analysis();

    let before_hand = Hand::new_with_melds(all_tiles.clone(), melds.clone(), None);
    let before = calc_shanten_number(&before_hand);

    let remaining: Vec<Tile> = all_tiles
        .iter()
        .filter(|t| t.get() != tile_type)
        .copied()
        .collect();
    let mut melds_after = melds;
    melds_after.push(Meld {
        tiles: vec![Tile::new(tile_type); 3],
        category: MeldType::Kan,
        from: MeldFrom::Myself,
        called_tile: None,
    });
    let after_hand = Hand::new_with_melds(remaining, melds_after, None);
    let after = calc_shanten_number(&after_hand);

    if after > before && ctx.config.applies(HeuristicGroup::KanControl) {
        return CallJudgement::Forbid;
    }

    let my_idx = CpuGameState::wind_to_index(ctx.state.my_seat_wind);
    let opponent_riichi = ctx
        .state
        .player_riichi
        .iter()
        .enumerate()
        .any(|(i, &r)| i != my_idx && r);
    if opponent_riichi && !after.is_ready_or_won() && ctx.config.applies(HeuristicGroup::KanControl)
    {
        return CallJudgement::Forbid;
    }

    CallJudgement::Neutral
}

// ============================================================================
// Push/fold heuristics (#178).
// ============================================================================

/// Heuristic verdict on pushing vs folding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushJudgement {
    /// Keep attacking
    Push,
    /// Fold
    Fold,
    /// Undecided; the legacy judgement applies
    Neutral,
}

/// Smallest lead over second place at which a second-half leader turns
/// defensive (#188, #431). Below it, an ordinary 3,900-point win by second
/// place overtakes us anyway, so folding protects little. Of the 4,000,
/// 8,000 and 12,000 measured, only 4,000 cost no placement.
const TOP_FOLD_MIN_LEAD: i32 = 4000;

/// Hand value ([`estimate_hand_value`]) at which a hand one step from
/// tenpai keeps pushing against a single threat: one dora, or a
/// value-honour pair and more (#411). Of 2, 4 and 6 measured, all gained
/// alike; 2 alone kept the win rate.
const ONE_SHANTEN_PUSH_VALUE: f64 = 2.0;

/// The same against two or more threats (#411).
const ONE_SHANTEN_PUSH_VALUE_MULTI: f64 = 6.0;

/// Tenpai-making tiles left at which the dealer's hand one step from
/// tenpai keeps pushing against a single threat whatever its value (#411).
const ONE_SHANTEN_WIDE_ACCEPTANCE: u32 = 16;

/// #411: whether a hand one step from tenpai is worth pushing against
/// `threat_count` threats: a valuable hand, or, against a single threat,
/// the dealer's wide shape.
fn one_shanten_worth_pushing(
    state: &CpuGameState,
    all_tiles: &[Tile],
    melds: &[Meld],
    threat_count: usize,
) -> bool {
    let value = estimate_hand_value(all_tiles, state.my_melds(), state);
    if threat_count >= 2 {
        return value >= ONE_SHANTEN_PUSH_VALUE_MULTI;
    }
    if value >= ONE_SHANTEN_PUSH_VALUE {
        return true;
    }
    state.my_seat_wind == Wind::East
        && best_acceptance(state, all_tiles, melds) >= ONE_SHANTEN_WIDE_ACCEPTANCE
}

/// Tiles left that would advance the hand, after its best discard when it
/// holds a drawn tile.
pub(crate) fn best_acceptance(state: &CpuGameState, all_tiles: &[Tile], melds: &[Meld]) -> u32 {
    let visible = state.visible_tile_counts();
    let shanten_of = |tiles: &[Tile]| {
        calc_shanten_number(&Hand::new_with_melds(tiles.to_vec(), melds.to_vec(), None))
    };
    if all_tiles.len() % 3 != 2 {
        return count_acceptance(all_tiles, melds, &visible, shanten_of(all_tiles));
    }
    let shanten = shanten_of(all_tiles);
    (0..all_tiles.len())
        .filter_map(|i| {
            let mut rest = all_tiles.to_vec();
            rest.remove(i);
            let after = shanten_of(&rest);
            (after <= shanten).then(|| count_acceptance(&rest, melds, &visible, after))
        })
        .max()
        .unwrap_or(0)
}

/// The live tiles the hand's widest tenpai can win on after a discard, and
/// the most han it wins with. No tiles when no tenpai can win.
fn widest_winning_wait(state: &CpuGameState, all_tiles: &[Tile], melds: &[Meld]) -> (u32, u32) {
    let visible = state.visible_tile_counts();
    let open = melds.iter().any(|m| m.from != MeldFrom::Myself);
    let mut best_waits = 0u32;
    let mut best_han = 0u32;
    for i in 0..all_tiles.len() {
        let mut remaining = all_tiles.to_vec();
        remaining.remove(i);
        let h = Hand::new_with_melds(remaining.clone(), melds.to_vec(), None);
        if !calc_shanten_number(&h).is_ready() {
            continue;
        }
        // #426: an open hand cannot win on a wait without a yaku, so
        // such waits neither widen the shape nor add value. A closed
        // hand can still add riichi.
        // A wait with no copy left adds neither shape nor value.
        let mut count = 0u32;
        let mut han = 0u32;
        for wait in waiting_tiles(&remaining, melds) {
            let live = 4u32.saturating_sub(visible[wait as usize] as u32);
            if live == 0 {
                continue;
            }
            let wait_han = estimate_ron_han(state, &remaining, melds, wait);
            if open && wait_han.is_none() {
                continue;
            }
            count += live;
            han = han.max(wait_han.unwrap_or(0));
        }
        if count > best_waits {
            best_waits = count;
            best_han = han;
        }
    }
    (best_waits, best_han)
}

/// Push-or-fold verdict when threats exist (#178, normal+).
///
/// - Tenpai: push a good shape with any of high value / dealer / a single
///   threat; fold a bad-shape cheap hand (tenpai used to push
///   unconditionally). The dealer defers to the legacy judgement against
///   a single threat because continuation has value (#190); big table
///   stakes raise the value of a cheap tenpai (#191, strong), as two
///   riichis always do; strong also keeps one against a single riichi.
/// - A leader in the second half folds everything but a mangan-class
///   good-shape tenpai (#188).
/// - 1-shanten: fold unless the hand is valuable, or the dealer's wide
///   shape against a single threat (#411).
/// - 2-shanten: keep pushing a high-value hand against a single threat;
///   when far behind the value bar drops (#189).
/// - Everything else defers to the personality/threshold judgement.
pub fn judge_push(ctx: &CallContext, threat_count: usize) -> PushJudgement {
    if !ctx.config.heuristics_enabled || ctx.config.level < CpuLevel::Normal || threat_count == 0 {
        return PushJudgement::Neutral;
    }
    if !ctx.config.uses(HeuristicGroup::PushFold)
        && !ctx.config.uses(HeuristicGroup::TopFold)
        && !ctx.config.uses(HeuristicGroup::OneShantenFold)
    {
        return PushJudgement::Neutral;
    }

    let mut all_tiles = ctx.state.my_hand.clone();
    if let Some(drawn) = ctx.state.my_drawn {
        all_tiles.push(drawn);
    }
    let melds = ctx.state.my_melds_for_analysis();
    let hand = Hand::new_with_melds(all_tiles.clone(), melds.clone(), None);
    let shanten = calc_shanten_number(&hand);

    // #188, #431: a second-half leader turns defensive, unless the lead
    // is small enough that being overtaken costs as much as a deal-in.
    let leader_defends = ctx.state.is_top()
        && ctx.state.is_second_half()
        && ctx.state.lead_over_next() >= TOP_FOLD_MIN_LEAD
        && ctx.config.applies(HeuristicGroup::TopFold);

    if shanten.is_ready_or_won() {
        // At tenpai, judge on the widest tenpai's wait shape and value.
        let (best_waits, best_han) = widest_winning_wait(ctx.state, &all_tiles, &melds);
        let good_shape = best_waits >= 6;
        // A closed hand can add riichi and ura dora.
        let value_han = best_han + u32::from(ctx.state.my_melds().is_empty());
        let high_value = value_han >= 4;
        let dealer = ctx.state.my_seat_wind == Wind::East;

        // #188: a second-half leader avoids deal-ins above all,
        // pushing only a mangan-class good shape.
        if leader_defends {
            return if good_shape && high_value {
                PushJudgement::Push
            } else {
                PushJudgement::Fold
            };
        }

        if good_shape
            && (high_value || dealer || threat_count == 1)
            && ctx.config.applies(HeuristicGroup::PushFold)
        {
            return PushJudgement::Push;
        }
        if !good_shape && !high_value && ctx.config.applies(HeuristicGroup::PushFold) {
            // #190: the dealer defers against a single threat
            // (the legacy judgement pushes at tenpai).
            if dealer && threat_count == 1 && ctx.config.applies(HeuristicGroup::ScoreSituation) {
                return PushJudgement::Neutral;
            }
            // #191 (strong): big stakes remove the fold recommendation.
            let stakes = ctx.state.riichi_sticks as i32 * 1000 + ctx.state.honba as i32 * 300;
            if ctx.config.level >= CpuLevel::Strong
                && stakes >= 2000
                && ctx.config.applies(HeuristicGroup::ScoreSituation)
            {
                return PushJudgement::Neutral;
            }
            // Against one riichi and no other threat, a tenpai that can still
            // win is worth more than the danger of keeping it. Folding it all
            // the same is a defensive CPU's style.
            if threat_count == 1
                && ctx.state.opponent_in_riichi()
                && best_waits > 0
                && ctx.config.personality != CpuPersonality::Defensive
                && ctx.config.applies(HeuristicGroup::CheapTenpaiPush)
            {
                return PushJudgement::Neutral;
            }
            return PushJudgement::Fold;
        }
        return PushJudgement::Neutral;
    }

    // #188: a second-half leader never pushes below tenpai.
    if leader_defends {
        return PushJudgement::Fold;
    }

    // #411: one step from tenpai, push only a hand worth the risk. The
    // fold keeps the shape where it can: at one step, Strong plays mawashi
    // (#179).
    if shanten.as_i32() == 1
        && !one_shanten_worth_pushing(ctx.state, &all_tiles, &melds, threat_count)
        && ctx.config.applies(HeuristicGroup::OneShantenFold)
    {
        return PushJudgement::Fold;
    }

    // 2-shanten: keep pushing a mangan-class hand against one threat;
    // when far behind the bar drops (#189).
    if shanten.as_i32() == 2 && threat_count == 1 {
        let value_threshold =
            if is_far_behind(ctx.state) && ctx.config.applies(HeuristicGroup::ScoreSituation) {
                4.0
            } else {
                6.0
            };
        if estimate_hand_value(&all_tiles, ctx.state.my_melds(), ctx.state) >= value_threshold
            && ctx.config.applies(HeuristicGroup::PushFold)
        {
            return PushJudgement::Push;
        }
    }

    PushJudgement::Neutral
}

// ============================================================================
// Riichi vs damaten heuristics (#168-#171, #419).
// ============================================================================

/// Heuristic verdict on declaring riichi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiichiJudgement {
    /// Declare riichi
    Declare,
    /// Stay damaten (do not declare)
    Damaten,
    /// Undecided; the aggressiveness judgement applies
    Neutral,
}

/// Whether the tenpai on `waits` that discarding `discard` leaves cannot win
/// by ron, as we have discarded one of them.
fn is_furiten_after(state: &CpuGameState, waits: &[TileType], discard: Tile) -> bool {
    waits.iter().any(|&wait| {
        wait == discard.get() || state.my_discards().iter().any(|tile| tile.get() == wait)
    })
}

/// How fast a riichi wins on each unseen copy of a wait, by its kind, in 17,061
/// riichis of 1,400 East-South self-play games. See [`riichi_worth`].
fn copy_weight(wait: TileType) -> f64 {
    if wait >= Tile::Z1 {
        return 0.298;
    }
    match wait % 9 {
        0 | 8 => 0.246,
        1 | 7 => 0.164,
        2 | 6 => 0.130,
        _ => 0.117,
    }
}

/// The part of [`copy_weight`] that is our own draws, the same for every kind:
/// all that a furiten tenpai has.
const DRAWN_COPY_WEIGHT: f64 = 0.058;

/// What a win is worth besides its points: it also saves what the hand would
/// lose otherwise, about as much on average in the games of [`copy_weight`].
const WIN_BONUS_POINTS: f64 = 3000.0;

/// What a deal-in costs on average in such games.
const DEAL_IN_POINTS: f64 = 5700.0;

/// What a riichi that discards `discard`, of the given `safety`, and leaves
/// `remaining` can expect: its chance to win, times the points and
/// [`WIN_BONUS_POINTS`], less what the discard may deal in.
///
/// The chance is `1 - exp(-rate)`, with the rate fitted to the games of
/// [`copy_weight`]: the weighted copies to the power 0.75, times
/// `(tiles left / 40)` to the power 0.65, less against another riichi. Each
/// wait's own draws count for the points of a self-draw, the rest for those of
/// a ron. A tenpai that can ron never scores below its self-draws alone.
pub(crate) fn riichi_worth(
    state: &CpuGameState,
    remaining: &[Tile],
    melds: &[Meld],
    visible: &[u8; 34],
    discard: Tile,
    safety: f64,
) -> f64 {
    let waits = waiting_tiles(remaining, melds);
    let chased = if state.opponent_in_riichi() {
        0.734
    } else {
        1.0
    };
    let pace = ((state.remaining_tiles as f64 + 1.0) / 40.0).powf(0.652) * chased;
    // From the weighted copies, and the same times the points of each.
    let expected = |copies: f64, points: f64| {
        if copies == 0.0 {
            return 0.0;
        }
        let chance = 1.0 - (-copies.powf(0.75) * pace).exp();
        chance * (points / copies + WIN_BONUS_POINTS)
    };

    let (mut drawn, mut drawn_points) = (0.0, 0.0);
    let (mut called, mut called_points) = (0.0, 0.0);
    for &wait in &waits {
        let live = f64::from(4u8.saturating_sub(visible[wait as usize]));
        let now = RiichiTiming::Now;
        let tsumo = estimate_tsumo_points(state, remaining, melds, wait, now).unwrap_or(0);
        let ron = estimate_ron_points(state, remaining, melds, wait, now).unwrap_or(0);
        let copies = live * DRAWN_COPY_WEIGHT;
        drawn += copies;
        drawn_points += copies * f64::from(tsumo);
        let copies = live * (copy_weight(wait) - DRAWN_COPY_WEIGHT);
        called += copies;
        called_points += copies * f64::from(ron);
    }
    let by_draw = expected(drawn, drawn_points);
    let win = if is_furiten_after(state, &waits, discard) {
        by_draw
    } else {
        // Not an estimate but an adjustment, so that furiten is never a bonus:
        // a cheap ron can come before a self-draw worth several times as much.
        // This CPU always takes that ron, so the floor can overrate the hand.
        expected(drawn + called, drawn_points + called_points).max(by_draw)
    };
    win - (1.0 - safety) / defense::RISK_PER_RATE * DEAL_IN_POINTS
}

/// Heuristic verdict on declaring riichi.
///
/// `riichi_discard` is the declaration discard (`None` = tsumogiri).
///
/// Applies:
/// - #419 (weak+): with no winning tile left, or no draw of our own after
///   the declaration, stay damaten;
/// - #168 (weak+): a yakuless closed tenpai declares — without riichi it
///   cannot win at all;
/// - #453: after an opponent's riichi, a [`ChaseRiichiStyle`], when set,
///   decides alone; a tenpai with no yaku on its live waits still
///   declares (#168);
/// - #170 (normal+): when every wait is mangan-class even damaten,
///   stay damaten; with [`HeuristicGroup::DamaTier`], only when riichi
///   would not raise the tier either (#399);
/// - #169 (weak+): an uncontested good-shape tenpai (6+ waits left)
///   declares;
/// - #171 (normal+): a cheap bad-shape riichi goes in early uncontested
///   turns but not mid-to-late game.
///
/// An early bad-shape tenpai with many good-shape upgrades used to wait a
/// turn (#172). Counted correctly, such hands are rare, and no threshold
/// measured gained any placement, so the rule was removed (#420).
pub fn judge_riichi(ctx: &CallContext, riichi_discard: Option<Tile>) -> RiichiJudgement {
    if !ctx.config.heuristics_enabled {
        return RiichiJudgement::Neutral;
    }

    let mut remaining = ctx.state.my_hand.clone();
    if let Some(drawn) = ctx.state.my_drawn {
        remaining.push(drawn);
    }
    let Some(target) = riichi_discard.or(ctx.state.my_drawn) else {
        return RiichiJudgement::Neutral;
    };
    let Some(pos) = remaining.iter().position(|t| *t == target) else {
        return RiichiJudgement::Neutral;
    };
    remaining.remove(pos);

    let melds = ctx.state.my_melds_for_analysis();
    let waits = waiting_tiles(&remaining, &melds);
    if waits.is_empty() {
        return RiichiJudgement::Neutral; // Not tenpai (unexpected).
    }

    let visible = ctx.state.visible_tile_counts();
    let wait_count: u32 = waits
        .iter()
        .map(|&t| 4u32.saturating_sub(visible[t as usize] as u32))
        .sum();

    let estimates: Vec<Option<WinEstimate>> = waits
        .iter()
        .map(|&w| estimate_ron(ctx.state, &remaining, &melds, w, RiichiTiming::Never))
        .collect();
    let values: Vec<Option<u32>> = estimates
        .iter()
        .map(|ron| ron.as_ref().map(|ron| ron.han))
        .collect();

    // #419: riichi would only pay the deposit and lock the hand.
    if (wait_count == 0 || !ctx.state.has_draw_after_this())
        && ctx.config.applies(HeuristicGroup::RiichiOuts)
    {
        return RiichiJudgement::Damaten;
    }

    // #168: no wait carries a yaku, so riichi is the only path to a win.
    if values.iter().all(Option::is_none) && ctx.config.applies(HeuristicGroup::YakulessRiichi) {
        return RiichiJudgement::Declare;
    }

    let opponent_riichi = ctx.state.opponent_in_riichi();

    // #453: after an opponent's riichi, a chasing-riichi style alone
    // decides. A wait with every copy in sight cannot be won on, so only
    // the live ones count.
    if opponent_riichi && let Some(style) = ctx.config.chase_riichi {
        let live: Vec<usize> = (0..waits.len())
            .filter(|&i| visible[waits[i] as usize] < 4)
            .collect();
        // #168 on the live waits: when none carries a yaku, riichi is the
        // only way to win.
        if !live.is_empty()
            && live.iter().all(|&i| values[i].is_none())
            && ctx.config.applies(HeuristicGroup::YakulessRiichi)
        {
            return RiichiJudgement::Declare;
        }
        let live_waits: Vec<TileType> = live.iter().map(|&i| waits[i]).collect();
        let mangan = || mangan_with_riichi(ctx.state, &remaining, &melds, &live_waits);
        return chase_riichi(ctx.state, style, wait_count >= 6, mangan);
    }

    // #428: in the final hand, the placement a win reaches decides. `uses`
    // comes first, as the estimate scores every wait twice.
    if ctx.state.is_final_round()
        && ctx.config.uses(HeuristicGroup::FinalRoundRiichi)
        && let Some(judgement) = final_round_riichi(ctx.state, &remaining, &melds, &waits, &values)
        && ctx.config.applies(HeuristicGroup::FinalRoundRiichi)
    {
        return judgement;
    }

    // #170: mangan-class on every wait even damaten - skip the deposit
    // and deal-in risk and stay easy to win off discards. When far
    // behind, growing the hand matters more, so declare instead (#189).
    if ctx.config.uses(HeuristicGroup::DamaMangan)
        && damaten_for_value(ctx, &estimates)
        && !(is_far_behind(ctx.state) && ctx.config.applies(HeuristicGroup::ScoreSituation))
        && ctx.config.applies(HeuristicGroup::DamaMangan)
    {
        return RiichiJudgement::Damaten;
    }

    // #169: an uncontested good shape declares for value.
    if wait_count >= 6 && !opponent_riichi && ctx.config.applies(HeuristicGroup::GoodShapeRiichi) {
        return RiichiJudgement::Declare;
    }

    // Bad shapes (4 or fewer waits left).
    if wait_count <= 4 {
        let turn = ctx.state.turn();

        // `uses` comes first, as the count tries every draw.
        if turn <= 6
            && ctx.config.uses(HeuristicGroup::Tegawari)
            && good_shape_upgrade_draws(&remaining, &melds, &visible) >= TEGAWARI_MIN_UPGRADES
            && ctx.config.applies(HeuristicGroup::Tegawari)
        {
            return RiichiJudgement::Damaten;
        }

        if ctx.config.uses(HeuristicGroup::CheapBadShapeRiichi) {
            let max_han = values.iter().flatten().max().copied().unwrap_or(0);
            // A cheap bad shape holds back mid-to-late game. Riichi is still
            // worth more when it can win by ron on enough tiles, so Strong
            // leaves that to the personality, which looks at the riichis and
            // the draws left...
            if max_han <= 2 && turn >= 10 {
                let can_win = wait_count >= LATE_RIICHI_MIN_WAITS
                    && !is_furiten_after(ctx.state, &waits, target);
                if can_win && ctx.config.applies(HeuristicGroup::LateCheapRiichi) {
                    return RiichiJudgement::Neutral;
                }
                if ctx.config.applies(HeuristicGroup::CheapBadShapeRiichi) {
                    return RiichiJudgement::Damaten;
                }
            }
            // ...but declares in early uncontested turns (#171).
            if !opponent_riichi
                && turn <= 8
                && ctx.config.applies(HeuristicGroup::CheapBadShapeRiichi)
            {
                return RiichiJudgement::Declare;
            }
        }
    }

    RiichiJudgement::Neutral
}

/// Winning tiles left from which [`HeuristicGroup::LateCheapRiichi`] declares.
const LATE_RIICHI_MIN_WAITS: u32 = 3;

/// #170's value condition: every wait is worth five han or more without
/// riichi. With [`HeuristicGroup::DamaTier`] it is instead every wait
/// mangan or better that riichi's extra han would leave in its tier
/// (#399): riichi then gains only through ura dora, ippatsu and the like,
/// while five han would give up a sure haneman.
fn damaten_for_value(ctx: &CallContext, estimates: &[Option<WinEstimate>]) -> bool {
    let five_han = estimates
        .iter()
        .all(|ron| ron.as_ref().is_some_and(|ron| ron.han >= 5));
    if !ctx.config.uses(HeuristicGroup::DamaTier) {
        return five_han;
    }
    let by_tier = estimates.iter().all(|ron| {
        ron.as_ref()
            .is_some_and(|ron| riichi_adds_no_tier(ctx.state, ron))
    });
    // For heuristic_probe, the tier line has a say wherever either line
    // keeps the hand closed: it decides there, or vetoes five han. Where
    // #170 cannot act, without its group or when #189 declares far behind,
    // it has none (review of #452).
    if (by_tier || five_han)
        && ctx.config.uses(HeuristicGroup::DamaMangan)
        && !(is_far_behind(ctx.state) && ctx.config.uses(HeuristicGroup::ScoreSituation))
    {
        ctx.config.applies(HeuristicGroup::DamaTier);
    }
    by_tier
}

/// Base points of a mangan, the least a hand counts as mangan or better at.
const MANGAN_BASE_POINTS: u32 = 2000;

/// Whether a damaten ron is worth mangan or more and riichi's one han
/// would not raise its base points (#399). Riichi adds no fu to a closed
/// ron, so the fu stay. Base points rather than [`ScoreRank`] decide,
/// since without mangan rounding up 4 han 40 fu is still a capped mangan.
fn riichi_adds_no_tier(state: &CpuGameState, ron: &WinEstimate) -> bool {
    let damaten = ron_base_points(state, ron, ron.han);
    damaten >= MANGAN_BASE_POINTS && ron_base_points(state, ron, ron.han + 1) == damaten
}

/// Base points of `ron` counted at `han`, under the table's rules.
fn ron_base_points(state: &CpuGameState, ron: &WinEstimate, han: u32) -> u32 {
    let rank = determine_rank_with_rules(
        han,
        ron.fu,
        ron.yakuman.is_some(),
        state.counted_yakuman,
        state.kiriage_mangan,
    );
    calculate_base_points(han, ron.fu, rank)
}

/// Whether, with riichi, a ron on every wait in `waits` is mangan or
/// better; false with no wait.
fn mangan_with_riichi(
    state: &CpuGameState,
    remaining: &[Tile],
    melds: &[Meld],
    waits: &[TileType],
) -> bool {
    !waits.is_empty()
        && waits.iter().all(|&wait| {
            estimate_ron(state, remaining, melds, wait, RiichiTiming::Now)
                .is_some_and(|ron| ron_base_points(state, &ron, ron.han) >= MANGAN_BASE_POINTS)
        })
}

/// The chasing-riichi verdict of `style` for a closed tenpai with a yaku.
/// First and last place count only when held alone, so that equal scores
/// at the start are neither.
fn chase_riichi(
    state: &CpuGameState,
    style: ChaseRiichiStyle,
    good_shape: bool,
    mangan: impl Fn() -> bool,
) -> RiichiJudgement {
    let declare = match style {
        ChaseRiichiStyle::Always => true,
        ChaseRiichiStyle::Damaten => false,
        ChaseRiichiStyle::Mangan => mangan(),
        ChaseRiichiStyle::NotTop => state.lead_over_next() <= 0,
        ChaseRiichiStyle::Last => state.is_sole_last(),
        ChaseRiichiStyle::GoodShape => good_shape,
        ChaseRiichiStyle::GoodShapeOrMangan => good_shape || mangan(),
    };
    if declare {
        RiichiJudgement::Declare
    } else {
        RiichiJudgement::Damaten
    }
}

/// Live upgrade draws at or above which an early bad-shape tenpai waits a
/// turn instead of declaring (#172). Set when the count was wrong (#420);
/// with the right count no threshold measured better.
const TEGAWARI_MIN_UPGRADES: u32 = 12;

/// Live copies of the draws that upgrade a bad-shape tenpai (#172): after
/// the draw, some discard leaves a tenpai with 6+ live waits. Winning
/// tiles are wins, not upgrades. Used to count every neighbour of a suit
/// tile, completed sets included (#420).
fn good_shape_upgrade_draws(remaining: &[Tile], melds: &[Meld], visible: &[u8; 34]) -> u32 {
    let waits = waiting_tiles(remaining, melds);
    let mut held = [false; 34];
    for t in remaining {
        held[t.get() as usize] = true;
    }
    // A draw that changes the wait touches a held tile: a far tile can only
    // become a tanki, never six waits.
    let near_held = |t: usize| {
        if t >= 27 {
            return held[t];
        }
        let suit_start = t - t % 9;
        (t.saturating_sub(2).max(suit_start)..=(t + 2).min(suit_start + 8)).any(|n| held[n])
    };

    (0..Tile::LEN as TileType)
        .filter(|&t| visible[t as usize] < 4 && !waits.contains(&t) && near_held(t as usize))
        .filter(|&t| {
            let mut seen = *visible;
            seen[t as usize] += 1;
            let mut hand = remaining.to_vec();
            hand.push(Tile::new(t));
            let mut tried = [false; 34];
            (0..hand.len()).any(|i| {
                let discard = hand[i].get() as usize;
                if std::mem::replace(&mut tried[discard], true) {
                    return false;
                }
                let mut after = hand.clone();
                after.remove(i);
                let tenpai = Hand::new_with_melds(after.clone(), melds.to_vec(), None);
                calc_shanten_number(&tenpai).is_ready()
                    && remaining_wait_count(&after, melds, &seen) >= 6
            })
        })
        .map(|t| 4 - u32::from(visible[t as usize]))
        .sum()
}

/// #428: final-hand riichi verdict from the placement a win reaches.
///
/// A ron off a third party is assumed: it is the smallest swing, and any
/// opponent may deal in. When leading, any win keeps first place, so a
/// yaku on every wait makes riichi pointless. Otherwise damaten wins when
/// it already climbs a place on every wait, and riichi when only it does.
/// `None` defers to the other judgements.
fn final_round_riichi(
    state: &CpuGameState,
    remaining: &[Tile],
    melds: &[Meld],
    waits: &[TileType],
    values: &[Option<u32>],
) -> Option<RiichiJudgement> {
    let Some(gap) = state.gap_to_next_rank() else {
        return values
            .iter()
            .all(Option::is_some)
            .then_some(RiichiJudgement::Damaten);
    };
    let stakes = state.riichi_sticks as i32 * 1000 + state.honba as i32 * 300;
    let climbs = |riichi: RiichiTiming| {
        waits.iter().all(|&wait| {
            estimate_ron_points(state, remaining, melds, wait, riichi)
                .is_some_and(|points| points + stakes > gap)
        })
    };
    if climbs(RiichiTiming::Never) {
        Some(RiichiJudgement::Damaten)
    } else if climbs(RiichiTiming::Now) {
        Some(RiichiJudgement::Declare)
    } else {
        None
    }
}

/// Total remaining copies of a 13-tile hand's waits; used to pick the
/// widest tenpai when choosing the riichi declaration discard.
pub(crate) fn remaining_wait_count(remaining: &[Tile], melds: &[Meld], visible: &[u8; 34]) -> u32 {
    waiting_tiles(remaining, melds)
        .iter()
        .map(|&t| 4u32.saturating_sub(visible[t as usize] as u32))
        .sum()
}

/// Enumerates the waits of a 13-tile hand (melds included).
pub(crate) fn waiting_tiles(remaining: &[Tile], melds: &[Meld]) -> Vec<TileType> {
    (0..Tile::LEN as TileType)
        .filter(|&t| {
            let hand = Hand::new_with_melds(remaining.to_vec(), melds.to_vec(), Some(Tile::new(t)));
            calc_shanten_number(&hand).has_won()
        })
        .collect()
}

/// Estimated han (dora included) of a hypothetical no-riichi ron win;
/// `None` when the hand has no yaku and cannot ron. Ura dora and ippatsu
/// are uncertain and excluded.
pub(crate) fn estimate_ron_han(
    state: &CpuGameState,
    remaining: &[Tile],
    melds: &[Meld],
    wait: TileType,
) -> Option<u32> {
    estimate_ron(state, remaining, melds, wait, RiichiTiming::Never).map(|ron| ron.han)
}

/// Estimated points of a hypothetical ron win, with or without a riichi
/// (see [`RiichiTiming`]); `None` when the hand cannot ron
/// (#428). Honba and riichi sticks are not included; ura dora and ippatsu
/// are excluded.
pub(crate) fn estimate_ron_points(
    state: &CpuGameState,
    remaining: &[Tile],
    melds: &[Meld],
    wait: TileType,
    riichi: RiichiTiming,
) -> Option<i32> {
    let ron = estimate_ron(state, remaining, melds, wait, riichi)?;
    if let Some(yakuman) = ron.yakuman {
        return Some(yakuman.ron as i32);
    }
    let multiplier = if state.my_seat_wind == Wind::East {
        6
    } else {
        4
    };
    Some(round_up_to_100(ron.base_points(state) * multiplier) as i32)
}

/// The same for drawing `wait` ourselves: what all the others pay together,
/// each their usual share in a three-player game too.
pub(crate) fn estimate_tsumo_points(
    state: &CpuGameState,
    remaining: &[Tile],
    melds: &[Meld],
    wait: TileType,
    riichi: RiichiTiming,
) -> Option<i32> {
    let tsumo = estimate_win(state, remaining, melds, wait, riichi, true)?;
    let payment = |yakuman: fn(&YakumanPayments) -> u32, multiplier: u32| match &tsumo.yakuman {
        Some(payments) => yakuman(payments),
        None => round_up_to_100(tsumo.base_points(state) * multiplier),
    };
    let others = state.player_count() as u32 - 1;
    let points = if state.my_seat_wind == Wind::East {
        payment(|yakuman| yakuman.tsumo_double, 2) * others
    } else {
        payment(|yakuman| yakuman.tsumo_double, 2)
            + payment(|yakuman| yakuman.tsumo_single, 1) * (others - 1)
    };
    Some(points as i32)
}

/// Han (dora included) and fu of a hypothetical win.
struct WinEstimate {
    han: u32,
    fu: u32,
    yakuman: Option<YakumanPayments>,
}

/// Core scoring's payments for a yakuman, which count every yakuman of a
/// double or stacked one; the rank alone counts one.
struct YakumanPayments {
    ron: u32,
    /// Paid on a tsumo by the dealer, or by everyone to the dealer.
    tsumo_double: u32,
    /// Paid on a tsumo by each other player, to a non-dealer.
    tsumo_single: u32,
}

impl WinEstimate {
    fn base_points(&self, state: &CpuGameState) -> u32 {
        let rank = determine_rank_with_rules(
            self.han,
            self.fu,
            false,
            state.counted_yakuman,
            state.kiriage_mangan,
        );
        calculate_base_points(self.han, self.fu, rank)
    }
}

/// When a hypothetical win declared its riichi.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RiichiTiming {
    Never,
    /// With this discard: on our first uninterrupted turn, a double riichi
    /// (#453).
    Now,
    /// With a later discard, so never a double riichi.
    Later,
}

/// A hypothetical ron on `wait`.
fn estimate_ron(
    state: &CpuGameState,
    remaining: &[Tile],
    melds: &[Meld],
    wait: TileType,
    riichi: RiichiTiming,
) -> Option<WinEstimate> {
    estimate_win(state, remaining, melds, wait, riichi, false)
}

/// A hypothetical win on `wait`, by ron or, if `self_drawn`, by tsumo.
fn estimate_win(
    state: &CpuGameState,
    remaining: &[Tile],
    melds: &[Meld],
    wait: TileType,
    riichi: RiichiTiming,
    self_drawn: bool,
) -> Option<WinEstimate> {
    let win_tile = Tile::new(wait);
    let hand = Hand::new_with_melds(remaining.to_vec(), melds.to_vec(), Some(win_tile));

    let mut status = Status::new();
    status.is_self_drawn = self_drawn;
    status.has_claimed_riichi = riichi != RiichiTiming::Never;
    status.is_double_riichi = riichi == RiichiTiming::Now && state.riichi_would_be_double();
    status.seat_wind = state.my_seat_wind;
    status.round_wind = state.round_wind;
    status.has_claimed_open = melds.iter().any(|m| m.from != MeldFrom::Myself);
    status.is_dealer = state.my_seat_wind == Wind::East;
    status.kan_count = melds
        .iter()
        .filter(|m| matches!(m.category, MeldType::Kan | MeldType::Kakan))
        .count() as u32;

    let settings = Settings {
        opened_all_inside: state.opened_all_inside,
        three_player: state.three_player,
        nuki_dora: state.nuki_dora,
        double_yakuman: state.double_yakuman,
        kiriage_mangan: state.kiriage_mangan,
        counted_yakuman: state.counted_yakuman,
        ..Settings::new()
    };
    let result = calculate_complete_hand_score(&hand, &status, &settings)
        .ok()
        .flatten()?;

    let meld_tiles: Vec<Tile> = melds.iter().flat_map(Meld::expanded_tiles).collect();
    let dora = count_dora(
        remaining
            .iter()
            .chain(&meld_tiles)
            .chain(std::iter::once(&win_tile)),
        state,
    ) + pei_dora_count(state);

    let yakuman = if status.is_dealer {
        YakumanPayments {
            ron: result.dealer_ron,
            tsumo_double: result.dealer_tsumo_all,
            tsumo_single: 0,
        }
    } else {
        YakumanPayments {
            ron: result.non_dealer_ron,
            tsumo_double: result.non_dealer_tsumo_dealer,
            tsumo_single: result.non_dealer_tsumo_non_dealer,
        }
    };
    Some(WinEstimate {
        han: result.han + dora,
        fu: result.fu,
        yakuman: (result.rank == ScoreRank::Yakuman).then_some(yakuman),
    })
}

/// Largest lead over second place at which a final-hand leader still
/// makes cheap calls to end the game (#429). With more, it stays closed
/// and can defend (#188); measured, the cap did slightly better than none.
const FINAL_LEADER_CALL_MAX_LEAD: i32 = 8000;

/// #187, #429: in the final hand, whether a win that climbs a place, or any
/// win while leading by a mangan or less, is all that counts.
fn any_win_will_do(state: &CpuGameState) -> bool {
    state.is_final_round()
        && match state.gap_to_next_rank() {
            Some(gap) => gap <= 3900,
            None => state.lead_over_next() <= FINAL_LEADER_CALL_MAX_LEAD,
        }
}

/// #165 (normal+): whether the call is cheap and distant.
///
/// A call that still leaves 2+ shanten with no value element (dora, red
/// five, value honour, flush) loses more in defense than it gains, so it
/// is suppressed. The dealer is exempt: continuation has value.
///
/// Score-situation adjustments (#187/#191):
/// - final hand where even a cheap win climbs a place, or keeps first
///   place by a lead of a mangan or less (#429): speed wins (exemption);
/// - big table stakes raise cheap wins' value (strong, exemption);
/// - final hand needing a mangan-class win: suppress cheap calls even
///   when close (tightening).
fn is_cheap_distant_call(
    state: &CpuGameState,
    hand_after: &[Tile],
    melds_after: &[Meld],
    config: &CpuConfig,
) -> bool {
    if state.my_seat_wind == Wind::East {
        return false;
    }

    if any_win_will_do(state) && config.applies(HeuristicGroup::ScoreSituation) {
        return false;
    }

    let stakes = state.riichi_sticks as i32 * 1000 + state.honba as i32 * 300;
    if config.level >= CpuLevel::Strong
        && stakes >= 2000
        && config.applies(HeuristicGroup::ScoreSituation)
    {
        return false;
    }

    let needs_big_win = state.is_final_round()
        && state.gap_to_next_rank().is_some_and(|gap| gap >= 8000)
        && config.applies(HeuristicGroup::ScoreSituation);

    let hand = Hand::new_with_melds(hand_after.to_vec(), melds_after.to_vec(), None);
    if !needs_big_win && calc_shanten_number(&hand).as_i32() < 2 {
        return false;
    }

    !has_value_element(state, hand_after, melds_after)
}

/// #430 (normal+): far behind in the second half, a call without a value
/// element cannot win back enough, however close it brings the hand. Early
/// on, the two-step rule of [`is_cheap_distant_call`] is enough. The dealer
/// is exempt: continuation has value.
fn is_cheap_far_behind_call(
    state: &CpuGameState,
    hand_after: &[Tile],
    melds_after: &[Meld],
) -> bool {
    state.my_seat_wind != Wind::East
        && state.is_second_half()
        && is_far_behind(state)
        && !has_value_element(state, hand_after, melds_after)
}

/// Whether the hand after a call holds dora, a value-honour pair or
/// better, or a flush.
fn has_value_element(state: &CpuGameState, hand_after: &[Tile], melds_after: &[Meld]) -> bool {
    // Value elements: dora, red fives and extracted North tiles.
    let meld_tiles: Vec<Tile> = melds_after.iter().flat_map(Meld::expanded_tiles).collect();
    if count_dora(hand_after.iter().chain(&meld_tiles), state) + pei_dora_count(state) > 0 {
        return true;
    }
    let mut counts = [0u8; 34];
    for t in hand_after.iter().chain(&meld_tiles) {
        counts[t.get() as usize] += 1;
    }

    // Value element: a value-honour pair or better.
    for yh in get_yakuhai_types(state.my_seat_wind, state.round_wind) {
        if counts[yh as usize] >= 2 {
            return true;
        }
    }

    // Value element: a flush (all suit tiles in one suit).
    let mut suits_used = [false; 3];
    for (tile_type, &count) in counts.iter().enumerate().take(27) {
        if count > 0 {
            suits_used[tile_type / 9] = true;
        }
    }
    suits_used.iter().filter(|&&u| u).count() <= 1
}

/// Builds the hand and melds after a pon; `None` when the hand lacks
/// two matching tiles.
pub(crate) fn hand_after_pon(
    state: &CpuGameState,
    called_tile: Tile,
) -> Option<(Vec<Tile>, Vec<Meld>)> {
    let tt = called_tile.get();
    let mut remaining = state.my_hand.clone();
    let mut matching: Vec<Tile> = remaining
        .iter()
        .copied()
        .filter(|tile| tile.get() == tt)
        .collect();
    if matching.len() < 2 {
        return None;
    }
    // The real caller prefers an option that spends a red five. Preserve
    // those exact tile identities in the hypothetical meld as well.
    matching.sort_by_key(|tile| !tile.is_red_dora());
    let hand_tiles = [matching[0], matching[1]];
    for tile in hand_tiles {
        let position = remaining.iter().position(|candidate| *candidate == tile)?;
        remaining.remove(position);
    }

    let mut melds = state.my_melds_for_analysis();
    melds.push(Meld {
        tiles: vec![called_tile, hand_tiles[0], hand_tiles[1]],
        category: MeldType::Pon,
        from: MeldFrom::Unknown,
        called_tile: Some(called_tile),
    });
    Some((remaining, melds))
}

/// Builds the hand and melds after a chii; `None` when the hand lacks
/// the two tiles.
pub(crate) fn hand_after_chi(
    state: &CpuGameState,
    called_tile: Tile,
    hand_tiles: [Tile; 2],
) -> Option<(Vec<Tile>, Vec<Meld>)> {
    let mut remaining = state.my_hand.clone();
    let mut chi_tiles = Vec::new();
    for &target in &hand_tiles {
        let pos = remaining.iter().position(|t| *t == target)?;
        chi_tiles.push(remaining.remove(pos));
    }

    // Sorted like a real meld: the swap-calling rule reads its ends.
    let mut tiles = vec![called_tile, chi_tiles[0], chi_tiles[1]];
    tiles.sort();

    let mut melds = state.my_melds_for_analysis();
    melds.push(Meld {
        tiles,
        category: MeldType::Chi,
        from: MeldFrom::Previous,
        called_tile: Some(called_tile),
    });
    Some((remaining, melds))
}

/// Rough check that an open hand still has a yaku prospect (#162).
///
/// Considers the representative open-hand yaku:
/// - value honours: two or more in hand + melds;
/// - All Inside: melds all inside tiles with few orphans in hand;
/// - Common/Perfect Flush: all suit tiles in one suit;
/// - All Triplets: melds all triplet-like with enough triplet blocks.
///
/// With `strict` (normal+) the toitoi and kuitan conditions tighten:
/// - All Triplets (#157): melds + hand pairs/triplets total 4+ blocks;
/// - All Inside (#164): at most two orphans in hand and multiple blocks
///   already inside the tanyao range.
///
/// Rare yaku (chanta family etc.) are ignored: a false "no prospect"
/// only errs on the side of not calling, which is safe.
pub fn has_yaku_prospect(
    hand_tiles: &[Tile],
    melds: &[Meld],
    seat_wind: Wind,
    round_wind: Wind,
    strict: bool,
) -> bool {
    has_yaku_prospect_with_rules(hand_tiles, melds, seat_wind, round_wind, strict, true)
}

fn has_yaku_prospect_with_rules(
    hand_tiles: &[Tile],
    melds: &[Meld],
    seat_wind: Wind,
    round_wind: Wind,
    strict: bool,
    opened_all_inside: bool,
) -> bool {
    has_yaku_prospect_seeing(
        hand_tiles,
        melds,
        seat_wind,
        round_wind,
        strict,
        opened_all_inside,
        None,
    )
}

/// [`has_yaku_prospect_with_rules`]; with `visible`
/// ([`CpuGameState::visible_tile_counts`]), a value-honour pair whose
/// other two copies are visible gives no prospect (#402).
fn has_yaku_prospect_seeing(
    hand_tiles: &[Tile],
    melds: &[Meld],
    seat_wind: Wind,
    round_wind: Wind,
    strict: bool,
    opened_all_inside: bool,
    visible: Option<&[u8; 34]>,
) -> bool {
    let mut counts = [0u8; 34];
    for t in hand_tiles {
        counts[t.get() as usize] += 1;
    }
    for meld in melds {
        for t in &meld.tiles {
            counts[t.get() as usize] += 1;
        }
    }

    for yh in get_yakuhai_types(seat_wind, round_wind) {
        let dead_pair = counts[yh as usize] == 2 && visible.is_some_and(|v| v[yh as usize] >= 4);
        if counts[yh as usize] >= 2 && !dead_pair {
            return true;
        }
    }

    let melds_all_simple = melds
        .iter()
        .all(|m| m.tiles.iter().all(|t| !t.is_1_9_honour()));
    if opened_all_inside && melds_all_simple {
        let terminal_honour_count = hand_tiles.iter().filter(|t| t.is_1_9_honour()).count();
        if strict {
            // #164: never force kuitan from an orphan-heavy hand.
            if terminal_honour_count <= 2 {
                let mut simple_counts = [0u8; 34];
                for t in hand_tiles {
                    if !t.is_1_9_honour() {
                        simple_counts[t.get() as usize] += 1;
                    }
                }
                if greedy_block_count(simple_counts) >= 2 {
                    return true;
                }
            }
        } else if terminal_honour_count <= 3 {
            return true;
        }
    }

    let mut suits_used = [false; 3];
    for (tile_type, &count) in counts.iter().enumerate().take(27) {
        if count > 0 {
            suits_used[tile_type / 9] = true;
        }
    }
    if suits_used.iter().filter(|&&u| u).count() <= 1 {
        return true;
    }

    let melds_all_triplets = melds
        .iter()
        .all(|m| matches!(m.category, MeldType::Pon | MeldType::Kan | MeldType::Kakan));
    if melds_all_triplets && !melds.is_empty() {
        let mut hand_counts = [0u8; 34];
        for t in hand_tiles {
            hand_counts[t.get() as usize] += 1;
        }
        if strict {
            // #157: only chase toitoi with 4+ triplet-family blocks.
            let pair_or_triplet_types = hand_counts.iter().filter(|&&c| c >= 2).count();
            if melds.len() + pair_or_triplet_types >= 4 {
                return true;
            }
        } else {
            let hand_singles = hand_counts.iter().filter(|&&c| c == 1).count();
            if hand_singles <= 2 {
                return true;
            }
        }
    }

    false
}

#[cfg(test)]
#[path = "heuristics_tests.rs"]
mod tests;
