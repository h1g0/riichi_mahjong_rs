//! Defensive logic.
//!
//! Evaluates tile safety: genbutsu, suji, walls, honours, and terminals,
//! combined with opponent threat models (riichi, melds, flush signs,
//! yakuman signs).

use mahjong_core::hand_info::meld::Meld;
use mahjong_core::tile::{Tile, TileType, Wind, dora_indicator_to_dora_in};

use super::client::{CpuConfig, is_yakuhai};
use super::heuristics::HeuristicGroup;
use super::state::CpuGameState;

/// The 13 Thirteen Orphans tile kinds (terminals and honours).
pub(crate) const ORPHAN_TYPES: [TileType; 13] = [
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
];

/// Safety of a half-suji 4, 5 or 6 (#406): one of its two two-sided
/// waits is gone, which puts it about level with a 2 or 8 with no suji.
const HALF_SUJI_SAFETY: f64 = 0.3;

/// Share of a flush suspect's threat left on suits outside the flush
/// (#416). Not zero: the reading can be wrong.
const FLUSH_OFF_SUIT_WEIGHT: f64 = 0.3;

/// Risk per chance of dealing in. A 4, 5 or 6 with no suji keeps the safety
/// of 0.15 that [`safety_by_kind`] gives it with ten two-sided waits left, as
/// is usual when folding.
pub(crate) const RISK_PER_RATE: f64 = 6.8;

/// Largest share of the waits on a tile behind a wall.
const KABE_SHARE: f64 = 0.10;

/// What is left of a tile's share of the waits on a one-chance tile.
const ONE_CHANCE_FACTOR: f64 = 0.6;

/// How much more a dora, its neighbour or a red five costs than another
/// tile of its kind, in chance and points together.
const DORA_FACTOR: f64 = 1.35;

/// The same for a dora honour.
const DORA_HONOUR_FACTOR: f64 = 4.0;

/// Two-sided waits counted at least, since the last few are too rare to
/// measure.
const MIN_OPEN_WAITS: usize = 4;

/// Threat assessment of one opponent.
#[derive(Debug, Clone, Default)]
pub struct Threat {
    /// Alarm strength: riichi = 1.0; meld-based tenpai signs are weaker
    pub weight: f64,
    /// Suspected flush suit (0 = characters, 1 = circles, 2 = bamboos);
    /// that suit and honours become dangerous
    pub flush_suit: Option<usize>,
    /// Big Dragons signs: two or more dragon kinds melded
    pub dragon_alert: bool,
    /// Big/Little Winds signs: two or more wind kinds melded
    pub wind_alert: bool,
    /// Thirteen Orphans signs: closed hand discarding mostly inside tiles
    /// from the start
    pub kokushi_alert: bool,
}

/// Wall size at or below which the hand counts as late: #183 folds hands
/// two or more steps from tenpai, and opponents showing no sign may still
/// be tenpai (#408).
pub(crate) const LATE_HAND_TILES: usize = 12;

/// Threat weight of an opponent showing no tenpai sign late in the hand
/// (#408): a quiet tenpai is possible but far from certain.
const LATENT_THREAT_WEIGHT: f64 = 0.3;

/// Fewest discards before a closed hand can show Thirteen Orphans signs.
const KOKUSHI_SIGN_DISCARDS: usize = 8;

/// Opening discards that must all be inside tiles for those signs.
const KOKUSHI_SIGN_OPENING: usize = 6;

/// Evaluates a tile's safety, 1.0 being the safest and 0.0 very dangerous.
///
/// With [`HeuristicGroup::DealInRates`] (strong), adds up the risk of
/// dealing in to each opponent threat, which can take it below 0.0.
/// Otherwise takes the minimum safety against every threat. With
/// heuristics off, only riichi players count as threats (the legacy
/// behaviour). Late in the hand, with [`HeuristicGroup::LatentThreat`]
/// and no threat shown, every opponent counts as a weak one (#408).
pub fn evaluate_safety(tile: Tile, state: &CpuGameState, config: &CpuConfig) -> f64 {
    let my_idx = CpuGameState::wind_to_index(state.my_seat_wind);
    let strict = || config.applies(HeuristicGroup::ReadingDetail);
    let rates = config.applies(HeuristicGroup::DealInRates);
    let opponents = (0..state.player_count()).filter(|&i| i != my_idx);

    let mut min_safety = 1.0f64;
    let mut total_risk = 0.0;
    let mut any_threat = false;

    for i in opponents.clone() {
        let Some(threat) = assess_threat(state, i, config) else {
            continue;
        };
        any_threat = true;

        // A riichi player is also furiten on every tile that passed them.
        let mut safe_tiles = state.all_discards[i].clone();
        safe_tiles.extend(&state.passed_after_riichi[i]);

        let safety = evaluate_safety_against_threat(
            tile,
            &safe_tiles,
            state,
            Wind::from_index(i),
            &threat,
            strict(),
            rates,
        );
        min_safety = min_safety.min(safety);
        total_risk += 1.0 - safety;
    }
    if any_threat && rates {
        return 1.0 - total_risk;
    }

    if !any_threat
        && state.remaining_tiles <= LATE_HAND_TILES
        && config.applies(HeuristicGroup::LatentThreat)
    {
        let latent = Threat {
            weight: LATENT_THREAT_WEIGHT,
            ..Threat::default()
        };
        for i in opponents {
            let safety = evaluate_safety_against_threat(
                tile,
                &state.all_discards[i],
                state,
                Wind::from_index(i),
                &latent,
                strict(),
                rates,
            );
            min_safety = min_safety.min(safety);
        }
    }

    min_safety
}

/// Assesses one opponent's threat; `None` when they pose none.
///
/// A riichi player is always a full threat (weight 1.0). The other signs
/// need [`HeuristicGroup::ThreatMelds`]:
///
/// - #180: three or more melds means likely tenpai.
/// - #181: two or more melds in a single suit plus honours suggests a
///   flush.
/// - #182: two dragon kinds / two wind kinds melded suggests a yakuman.
/// - #182: a closed hand discarding only inside tiles through the opening
///   suggests Thirteen Orphans (or a chanta-family hand).
pub(crate) fn assess_threat(
    state: &CpuGameState,
    idx: usize,
    config: &CpuConfig,
) -> Option<Threat> {
    if state.player_riichi[idx] {
        return Some(Threat {
            weight: 1.0,
            ..Threat::default()
        });
    }

    let melds = &state.player_melds[idx];
    let mut threat = Threat::default();

    // #180: three or more melds means likely tenpai.
    if melds.len() >= 3 {
        threat.weight = 0.7;
    }

    // #182: yakuman signs.
    let dragon_kinds = melds
        .iter()
        .filter(|m| {
            m.tiles
                .first()
                .is_some_and(|t| (Tile::Z5..=Tile::Z7).contains(&t.get()))
        })
        .count();
    if dragon_kinds >= 2 {
        threat.dragon_alert = true;
        threat.weight = threat.weight.max(0.6);
    }
    let wind_kinds = melds
        .iter()
        .filter(|m| {
            m.tiles
                .first()
                .is_some_and(|t| (Tile::Z1..=Tile::Z4).contains(&t.get()))
        })
        .count();
    if wind_kinds >= 2 {
        threat.wind_alert = true;
        threat.weight = threat.weight.max(0.6);
    }

    // #182 extension: Thirteen Orphans signs.
    // The hand is closed-only and produces a discard pool of unneeded
    // inside tiles. Surplus orphan copies may still be discarded, so the
    // orphan count in the pool cannot prove the chase abandoned; the alarm
    // is lifted only when some orphan kind is publicly dead (4 visible in
    // pools, melds, and indicators). Our own concealed tiles do not count:
    // the opponent cannot see them, and any orphans we hold are exactly
    // their winning candidates. The same pool could also be a
    // chanta-family hand, but the conclusion - orphans and honours are
    // dangerous - is the same.
    //
    // Ordinary hands often keep one orphan or none out of the first few
    // discards, so the sign waits for eight discards and allows no orphan
    // among the first six. In 240 self-play hanchan, five discards and one
    // orphan raised the alarm 1,683 times with 23 real Thirteen Orphans
    // tenpais behind it; this raises it 518 times and keeps all 23.
    // Over 2,000 duplicate hanchan pairs it placed 0.021 ± 0.009 better and
    // scored 255 ± 113 points a game more than the looser sign.
    if melds.is_empty() {
        let discards = &state.all_discards[idx];
        if discards.len() >= KOKUSHI_SIGN_DISCARDS {
            let early_orphan = discards
                .iter()
                .take(KOKUSHI_SIGN_OPENING)
                .any(|t| t.is_1_9_honour());
            let some_orphan_dead = ORPHAN_TYPES
                .iter()
                .any(|&t| publicly_visible(state, t) >= 4);
            if !early_orphan && !some_orphan_dead {
                threat.kokushi_alert = true;
                threat.weight = threat.weight.max(0.5);
            }
        }
    }

    // #181: flush signs, read from melds and discards (#416).
    if let Some(suit) = flush_suit_sign(melds, &state.all_discards[idx]) {
        threat.flush_suit = Some(suit);
        threat.weight = threat.weight.max(0.6);
    }

    if threat.weight > 0.0 && config.applies(HeuristicGroup::ThreatMelds) {
        Some(threat)
    } else {
        None
    }
}

/// The suit an opponent seems to be collecting for a flush (#181, #416).
///
/// Every melded suit tile must be in that one suit. Two such melds make a
/// flush likely unless the discards show the suit: two or more of it
/// making up a quarter of the pool, or four or more in all. One meld is
/// enough once the opponent has discarded six tiles with none of the suit
/// and at most one honour among them.
fn flush_suit_sign(melds: &[Meld], discards: &[Tile]) -> Option<usize> {
    let mut suits = melds
        .iter()
        .flat_map(|m| &m.tiles)
        .filter(|t| t.get() < 27)
        .map(|t| (t.get() / 9) as usize);
    let suit = suits.next()?;
    if !suits.all(|s| s == suit) {
        return None;
    }

    let in_suit = discards
        .iter()
        .filter(|t| t.get() < 27 && (t.get() / 9) as usize == suit)
        .count();
    let honours = discards.iter().filter(|t| t.get() >= 27).count();
    let suspected = if melds.len() >= 2 {
        !(in_suit >= 4 || (in_suit >= 2 && in_suit * 4 >= discards.len()))
    } else {
        discards.len() >= 6 && in_suit == 0 && honours <= 1
    };
    suspected.then_some(suit)
}

/// Whether any opponent shows a threat (#427): a riichi, or with
/// [`HeuristicGroup::ThreatMelds`] melds that suggest tenpai, a flush or a
/// yakuman.
pub(crate) fn any_threat(state: &CpuGameState, config: &CpuConfig) -> bool {
    let my_idx = CpuGameState::wind_to_index(state.my_seat_wind);
    (0..state.player_count())
        .filter(|&i| i != my_idx)
        .any(|i| assess_threat(state, i, config).is_some())
}

/// Whether the tile is a live honour that an opponent showing Big Dragons
/// or Big/Little Winds signs may be waiting on (#182, #415).
pub(crate) fn feeds_yakuman(tile: Tile, state: &CpuGameState, config: &CpuConfig) -> bool {
    let tt = tile.get();
    if tt < 27 || publicly_visible(state, tt) > 0 {
        return false;
    }
    let my_idx = CpuGameState::wind_to_index(state.my_seat_wind);
    (0..state.player_count())
        .filter(|&i| i != my_idx)
        .filter_map(|i| assess_threat(state, i, config))
        .any(|threat| {
            (threat.dragon_alert && (Tile::Z5..=Tile::Z7).contains(&tt))
                || (threat.wind_alert && (Tile::Z1..=Tile::Z4).contains(&tt))
        })
}

/// Whether the tile may complete a yakuman for an opponent showing signs of
/// one: what [`feeds_yakuman`] says, and under Thirteen Orphans signs any
/// orphan they have not discarded.
pub(crate) fn risks_yakuman(tile: Tile, state: &CpuGameState, config: &CpuConfig) -> bool {
    if feeds_yakuman(tile, state, config) {
        return true;
    }
    let my_idx = CpuGameState::wind_to_index(state.my_seat_wind);
    tile.is_1_9_honour()
        && (0..state.player_count())
            .filter(|&i| i != my_idx)
            .filter(|&i| !state.all_discards[i].iter().any(|d| d.get() == tile.get()))
            .filter_map(|i| assess_threat(state, i, config))
            .any(|threat| threat.kokushi_alert)
}

/// Counts publicly visible copies, excluding our own hand and drawn tile.
///
/// Used to detect live tiles (ones opponents have seen nothing of).
fn publicly_visible(state: &CpuGameState, tile_type: TileType) -> u8 {
    let total = state.visible_tile_counts()[tile_type as usize];
    let mut own = 0u8;
    for t in &state.my_hand {
        if t.get() == tile_type {
            own += 1;
        }
    }
    if state.my_drawn.is_some_and(|t| t.get() == tile_type) {
        own += 1;
    }
    total.saturating_sub(own)
}

/// Safety against a single riichi-weight threat; compatibility wrapper
/// for the older tests.
#[cfg(test)]
fn evaluate_safety_against_player(
    tile: Tile,
    opponent_discards: &[Tile],
    state: &CpuGameState,
) -> f64 {
    let threat = Threat {
        weight: 1.0,
        ..Threat::default()
    };
    evaluate_safety_against_threat(
        tile,
        opponent_discards,
        state,
        state.my_seat_wind,
        &threat,
        false,
        false,
    )
}

/// Evaluates a tile's safety against one threat.
///
/// `strict` enables the normal-and-up extras: one-chance (#175) and
/// live value honours / dora neighbours (#177). `rates` judges the tile by
/// how often such tiles deal in instead.
fn evaluate_safety_against_threat(
    tile: Tile,
    opponent_discards: &[Tile],
    state: &CpuGameState,
    opponent_seat_wind: Wind,
    threat: &Threat,
    strict: bool,
    rates: bool,
) -> f64 {
    let tt = tile.get();

    // Genbutsu: a tile in the opponent's own discards can never deal in,
    // whatever the threat.
    if opponent_discards.iter().any(|d| d.get() == tt) {
        return 1.0;
    }

    // Live honours against yakuman signs (#182) are treated as deadly
    // regardless of the threat weight.
    if tt >= 27 && publicly_visible(state, tt) == 0 {
        if threat.dragon_alert && (Tile::Z5..=Tile::Z7).contains(&tt) {
            return 0.05;
        }
        if threat.wind_alert && (Tile::Z1..=Tile::Z4).contains(&tt) {
            return 0.05;
        }
    }

    // Against Thirteen Orphans signs every orphan kind is a potential
    // wait, so orphans stay dangerous regardless of weight; live ones
    // especially.
    if threat.kokushi_alert && tile.is_1_9_honour() {
        return if publicly_visible(state, tt) == 0 {
            0.08
        } else {
            0.2
        };
    }

    let visible_counts = state.visible_tile_counts();
    let mut base = if rates {
        1.0 - deal_in_risk(tile, opponent_discards, state, &visible_counts)
    } else {
        safety_by_kind(
            tile,
            opponent_discards,
            state,
            &visible_counts,
            opponent_seat_wind,
            strict,
        )
    };

    // #181: the flush suit and honours get more dangerous, and the other
    // suits, which a flush cannot use, much less so (#416).
    let mut weight = threat.weight;
    if let Some(suit) = threat.flush_suit {
        if tt >= 27 || (tt / 9) as usize == suit {
            base = base.max(0.0) * 0.5;
        } else {
            weight *= FLUSH_OFF_SUIT_WEIGHT;
        }
    }

    // Scale by threat weight: weaker threats discount the danger.
    if weight >= 1.0 {
        base
    } else {
        1.0 - (1.0 - base) * weight
    }
}

/// Safety of a tile that is not genbutsu, as a rough order of the kinds.
/// [`deal_in_risk`] takes its place for the strong level.
fn safety_by_kind(
    tile: Tile,
    opponent_discards: &[Tile],
    state: &CpuGameState,
    visible_counts: &[u8; 34],
    opponent_seat_wind: Wind,
    strict: bool,
) -> f64 {
    let tt = tile.get();
    let mut base: f64;

    if tt >= 27 {
        // Honour safety scales with how many copies are visible.
        let visible = visible_counts[tt as usize];
        base = match visible {
            4 => 1.0,  // All visible (cannot deal in).
            3 => 0.95, // One copy left: nearly safe.
            2 => 0.6,
            1 => 0.4,
            _ => 0.3, // Fully live.
        };

        // #177 (normal+): live value honours are extra dangerous.
        if strict
            && is_yakuhai(tt, opponent_seat_wind, state.round_wind)
            && publicly_visible(state, tt) == 0
        {
            base = base.min(0.22);
        }
    } else if is_suji(tt, opponent_discards) {
        base = 0.75;
    } else if is_kabe(tt, visible_counts) {
        base = 0.7;
    } else {
        // Terminals are safer than inside tiles.
        let num = tt % 9;
        base = match num {
            0 | 8 => 0.4, // 1, 9
            1 | 7 => 0.3, // 2, 8
            2 | 6 => 0.2, // 3, 7
            _ if is_half_suji(tt, opponent_discards) => HALF_SUJI_SAFETY,
            _ => 0.15, // 4, 5, 6
        };

        // #175 (normal+): one-chance tiles lean safe.
        if strict && is_one_chance(tt, visible_counts) {
            base = base.max(0.5);
        }
    }

    // #177 (normal+): dora and its neighbours cluster in opponents'
    // hands, so they are extra dangerous. A dora honour too, waited on as a
    // pair or a single tile, unless at most one copy is left (#417).
    if strict && is_dora_or_neighbor(tt, state) && (tt < 27 || visible_counts[tt as usize] < 3) {
        base = (base - 0.08).max(0.05);
    }
    base
}

/// Risk of a tile that is not genbutsu, where 0.0 is none and 1.0 a chance
/// of about 15% of dealing in for an average hand.
///
/// `share` is what the tile's kind has of the riichi hands' waits. They
/// spread over the two-sided waits not yet ruled out, so the fewer of those
/// are left, the more dangerous every tile is: a 4, 5 or 6 with no suji
/// dealt in on 8% of discards with 16 left and on 22% with four or five.
///
/// The shares are the measured rates times the waits left, from every tile
/// that a strong CPU could discard against one riichi in 600 East-South
/// self-play games (521,000 tiles).
fn deal_in_risk(
    tile: Tile,
    safe_tiles: &[Tile],
    state: &CpuGameState,
    visible_counts: &[u8; 34],
) -> f64 {
    let tt = tile.get();
    let passed = |t: TileType| safe_tiles.iter().any(|d| d.get() == t);

    let mut share = if tt >= 27 {
        match visible_counts[tt as usize] {
            4 => 0.0,
            3 => 0.04,
            2 => 0.10,
            _ => 0.22,
        }
    } else {
        let open_sides = suji_partners(tt).filter(|&t| !passed(t)).count();
        let share: f64 = match (tt % 9, open_sides) {
            (0 | 8, 0) => 0.06, // 1, 9
            (0 | 8, _) => 0.65,
            (1 | 7, 0) => 0.27, // 2, 8
            (1 | 7, _) => 0.88,
            (2 | 6, 0) => 0.46, // 3, 7
            (2 | 6, _) => 1.02,
            (_, 0) => 0.32, // 4, 5, 6
            (_, 1) => 0.75,
            _ => 1.27,
        };
        if is_kabe(tt, visible_counts) {
            share.min(KABE_SHARE)
        } else if is_one_chance(tt, visible_counts) {
            share * ONE_CHANCE_FACTOR
        } else {
            share
        }
    };

    // Dora are waited on more often, and cost more.
    if tile.is_red_dora() || is_dora_or_neighbor(tt, state) {
        share *= if tt >= 27 {
            DORA_HONOUR_FACTOR
        } else {
            DORA_FACTOR
        };
    }

    // Three-player games have no two-sided waits in characters.
    let first = if state.three_player {
        Tile::P1
    } else {
        Tile::M1
    };
    let open_waits = (first..Tile::Z1)
        .filter(|&t| t % 9 <= 5 && !passed(t) && !passed(t + 3))
        .count()
        .max(MIN_OPEN_WAITS);
    RISK_PER_RATE * share / open_waits as f64
}

/// Whether the tile is the dora or adjacent to it in the same suit.
fn is_dora_or_neighbor(tile_type: TileType, state: &CpuGameState) -> bool {
    for indicator in &state.dora_indicators {
        let dora = dora_indicator_to_dora_in(indicator.get(), state.three_player);
        if dora >= 27 {
            if tile_type == dora {
                return true;
            }
            continue;
        }
        if tile_type / 9 == dora / 9 {
            let diff = (tile_type % 9) as i32 - (dora % 9) as i32;
            if diff.abs() <= 1 {
                return true;
            }
        }
    }
    false
}

/// The tiles three steps away in the same suit: the other end of each
/// two-sided wait that could hit `tile_type`. Ends and honours have fewer.
fn suji_partners(tile_type: TileType) -> impl Iterator<Item = TileType> {
    let num = tile_type % 9;
    let suited = tile_type < 27;
    [
        (suited && num >= 3).then(|| tile_type - 3),
        (suited && num <= 5).then(|| tile_type + 3),
    ]
    .into_iter()
    .flatten()
}

/// Whether the tile is suji-safe against the opponent's discards: every
/// two-sided wait through it is ruled out (#406).
///
/// A 1 needs the 4; a 4 needs both the 1 and the 7, since the 1 alone
/// leaves the 4-7 wait open.
fn is_suji(tile_type: TileType, opponent_discards: &[Tile]) -> bool {
    let discarded = |t: TileType| opponent_discards.iter().any(|d| d.get() == t);
    let mut partners = suji_partners(tile_type).peekable();
    partners.peek().is_some() && partners.all(discarded)
}

/// Half suji (#406): a 4, 5 or 6 with one of its two two-sided waits
/// ruled out. Safer than no suji, far less safe than full suji.
fn is_half_suji(tile_type: TileType, opponent_discards: &[Tile]) -> bool {
    let discarded = |t: TileType| opponent_discards.iter().any(|d| d.get() == t);
    suji_partners(tile_type).filter(|&t| discarded(t)).count() == 1
        && suji_partners(tile_type).count() == 2
}

/// Whether the tile is wall-safe (no-chance): when every copy of a
/// connecting tile is visible, no sequence through it can exist, making
/// the neighbours safer.
fn is_kabe(tile_type: TileType, visible_counts: &[u8; 34]) -> bool {
    is_blocked(tile_type, visible_counts, 4)
}

/// One-chance (#175): at most one copy of the sequence material remains.
/// Weaker than a wall, but a two-sided wait is unlikely to hit.
fn is_one_chance(tile_type: TileType, visible_counts: &[u8; 34]) -> bool {
    is_blocked(tile_type, visible_counts, 3)
}

/// Generalized wall check: whether every sequence through the tile needs
/// a material tile with `min_visible`+ copies visible.
/// 4 = no-chance (wall), 3 = one-chance.
fn is_blocked(tile_type: TileType, visible_counts: &[u8; 34], min_visible: u8) -> bool {
    if tile_type >= 27 {
        return false; // Honours have no walls.
    }

    let suit_start = (tile_type / 9) * 9;
    let num = tile_type - suit_start; // 0-8

    // Check the material of every sequence containing this tile,
    // e.g. 5m needs 3/4/6/7m for 345m, 456m, 567m.
    let mut blocked_patterns = 0;
    let total_patterns;

    match num {
        0 => {
            // A 1 only fits 123.
            total_patterns = 1;
            if visible_counts[(suit_start + 1) as usize] >= min_visible
                || visible_counts[(suit_start + 2) as usize] >= min_visible
            {
                blocked_patterns = 1;
            }
        }
        1 => {
            // A 2 fits 123 and 234.
            total_patterns = 2;
            if visible_counts[suit_start as usize] >= min_visible
                || visible_counts[(suit_start + 2) as usize] >= min_visible
            {
                blocked_patterns += 1;
            }
            if visible_counts[(suit_start + 2) as usize] >= min_visible
                || visible_counts[(suit_start + 3) as usize] >= min_visible
            {
                blocked_patterns += 1;
            }
        }
        7 => {
            // An 8 fits 789 and 678.
            total_patterns = 2;
            if visible_counts[(suit_start + 8) as usize] >= min_visible
                || visible_counts[(suit_start + 6) as usize] >= min_visible
            {
                blocked_patterns += 1;
            }
            if visible_counts[(suit_start + 6) as usize] >= min_visible
                || visible_counts[(suit_start + 5) as usize] >= min_visible
            {
                blocked_patterns += 1;
            }
        }
        8 => {
            // A 9 only fits 789.
            total_patterns = 1;
            if visible_counts[(suit_start + 6) as usize] >= min_visible
                || visible_counts[(suit_start + 7) as usize] >= min_visible
            {
                blocked_patterns = 1;
            }
        }
        _ => {
            // 3-7 fit three sequence patterns.
            total_patterns = 3;
            if num >= 2
                && (visible_counts[(suit_start + num - 2) as usize] >= min_visible
                    || visible_counts[(suit_start + num - 1) as usize] >= min_visible)
            {
                blocked_patterns += 1;
            }
            if (1..=7).contains(&num)
                && (visible_counts[(suit_start + num - 1) as usize] >= min_visible
                    || visible_counts[(suit_start + num + 1) as usize] >= min_visible)
            {
                blocked_patterns += 1;
            }
            if num <= 6
                && (visible_counts[(suit_start + num + 1) as usize] >= min_visible
                    || visible_counts[(suit_start + num + 2) as usize] >= min_visible)
            {
                blocked_patterns += 1;
            }
        }
    }

    blocked_patterns > 0 && blocked_patterns >= total_patterns
}

#[cfg(test)]
mod tests {
    use super::*;
    use mahjong_core::hand_info::meld::{Meld, MeldFrom, MeldType};
    use mahjong_core::tile::{Tile, Wind};

    use crate::cpu::client::{CpuLevel, CpuPersonality};
    use crate::protocol::ServerEvent;

    fn test_config() -> CpuConfig {
        CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
    }

    /// Strong, which rates tiles by how often they deal in.
    fn rated_config() -> CpuConfig {
        CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
    }

    fn tiles(types: &[TileType]) -> Vec<Tile> {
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

    #[test]
    fn test_genbutsu() {
        let discards = vec![Tile::new(Tile::M5)];
        let state = CpuGameState::new();
        let safety = evaluate_safety_against_player(Tile::new(Tile::M5), &discards, &state);
        assert_eq!(safety, 1.0);
    }

    #[test]
    fn test_suji_basic() {
        let discards = vec![Tile::new(Tile::M4)];
        assert!(is_suji(Tile::M1, &discards));
        assert!(is_suji(Tile::M7, &discards));
        assert!(!is_suji(Tile::M5, &discards));
    }

    #[test]
    fn test_suji_middle() {
        let discards = vec![Tile::new(Tile::M5)];
        assert!(is_suji(Tile::M2, &discards));
        assert!(is_suji(Tile::M8, &discards));
    }

    #[test]
    fn test_honour_tile_safety() {
        let state = CpuGameState::new();
        let discards: Vec<Tile> = Vec::new();
        let safety = evaluate_safety_against_player(Tile::new(Tile::Z1), &discards, &state);
        assert!(safety < 0.5);
    }

    // --- Threat model (#175 #177 #180 #181 #182) ---

    #[test]
    fn test_assess_threat_riichi_is_full_weight() {
        let mut state = CpuGameState::new();
        state.player_riichi[1] = true;
        let threat = assess_threat(&state, 1, &test_config()).expect("riichi is a threat");
        assert_eq!(threat.weight, 1.0);
    }

    #[test]
    fn test_assess_threat_three_melds() {
        let mut state = CpuGameState::new();
        state.player_melds[1] = vec![pon_meld(Tile::M2), pon_meld(Tile::P5), pon_meld(Tile::S7)];

        let threat = assess_threat(&state, 1, &test_config()).expect("3 melds is a threat");
        assert!(threat.weight > 0.0 && threat.weight < 1.0);

        // Without heuristics only riichi players are threats.
        let config = test_config().without_heuristics();
        assert!(assess_threat(&state, 1, &config).is_none());

        // Two melds in different suits are not yet a threat.
        let mut state = CpuGameState::new();
        state.player_melds[1] = vec![pon_meld(Tile::M2), pon_meld(Tile::P5)];
        assert!(assess_threat(&state, 1, &test_config()).is_none());
    }

    #[test]
    fn test_assess_threat_flush_signs() {
        let mut state = CpuGameState::new();
        state.player_melds[1] = vec![pon_meld(Tile::P2), pon_meld(Tile::P7)];

        let threat = assess_threat(&state, 1, &test_config()).expect("flush signs");
        assert_eq!(threat.flush_suit, Some(1)); // circles

        // The weak level reads no signs.
        let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
        assert!(assess_threat(&state, 1, &config).is_none());
    }

    #[test]
    fn test_assess_threat_yakuman_signs() {
        let mut state = CpuGameState::new();
        state.player_melds[1] = vec![pon_meld(Tile::Z5), pon_meld(Tile::Z6)];

        let config = test_config();
        let threat = assess_threat(&state, 1, &config).expect("dragon signs");
        assert!(threat.dragon_alert);
        let weak = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
        assert!(assess_threat(&state, 1, &weak).is_none());

        let mut state = CpuGameState::new();
        state.player_melds[2] = vec![pon_meld(Tile::Z1), pon_meld(Tile::Z2)];
        let threat = assess_threat(&state, 2, &config).expect("wind signs");
        assert!(threat.wind_alert);
    }

    #[test]
    fn test_assess_threat_kokushi_signs() {
        let middle_discards = |n: usize| -> Vec<Tile> {
            [Tile::M5, Tile::P4, Tile::S6, Tile::M3, Tile::P7, Tile::S5]
                .iter()
                .cycle()
                .take(n)
                .map(|&t| Tile::new(t))
                .collect()
        };

        let mut state = CpuGameState::new();
        state.all_discards[1] = middle_discards(8);
        let threat = assess_threat(&state, 1, &test_config()).expect("kokushi signs");
        assert!(threat.kokushi_alert);

        // Surplus orphan discards after the opening do not lift the
        // alarm: the chase stays alive until some orphan is 4-dead.
        let mut state = CpuGameState::new();
        let mut discards = middle_discards(6);
        discards.push(Tile::new(Tile::M1));
        discards.extend(middle_discards(3));
        discards.extend([
            Tile::new(Tile::Z2),
            Tile::new(Tile::P9),
            Tile::new(Tile::Z3),
        ]); // several surplus orphans, none 4-dead
        state.all_discards[1] = discards;
        let threat = assess_threat(&state, 1, &test_config()).expect("kokushi signs");
        assert!(threat.kokushi_alert);

        // A single orphan among the first six discards reads as a normal
        // hand, and so do too few discards, however many are inside tiles.
        for position in 0..6 {
            let mut state = CpuGameState::new();
            let mut discards = middle_discards(8);
            discards[position] = Tile::new(Tile::Z3);
            state.all_discards[1] = discards;
            assert!(assess_threat(&state, 1, &test_config()).is_none());
        }
        let mut state = CpuGameState::new();
        state.all_discards[1] = middle_discards(7);
        assert!(assess_threat(&state, 1, &test_config()).is_none());

        // A publicly 4-dead orphan means the opponent must abandon the
        // chase, lifting the alarm.
        let mut state = CpuGameState::new();
        state.all_discards[1] = middle_discards(8);
        state.all_discards[2] = vec![Tile::new(Tile::M1); 4];
        assert!(assess_threat(&state, 1, &test_config()).is_none());

        // Our own hand must not count: the opponent cannot see it and
        // keeps chasing - and our held orphans are exactly their waits.
        let mut state = CpuGameState::new();
        state.all_discards[1] = middle_discards(8);
        state.all_discards[2] = vec![Tile::new(Tile::Z7); 2];
        state.my_hand = vec![Tile::new(Tile::Z7); 2]; // publicly only 2 visible
        let threat = assess_threat(&state, 1, &test_config()).expect("kokushi signs");
        assert!(
            threat.kokushi_alert,
            "the CPU's own hand should not count toward the tile-visibility check"
        );

        // Fewer than five discards is too early to judge.
        let mut state = CpuGameState::new();
        state.all_discards[1] = middle_discards(4);
        assert!(assess_threat(&state, 1, &test_config()).is_none());

        // Any meld rules out Thirteen Orphans.
        let mut state = CpuGameState::new();
        state.all_discards[1] = middle_discards(8);
        state.player_melds[1] = vec![pon_meld(Tile::P5)];
        let threat = assess_threat(&state, 1, &test_config());
        assert!(threat.is_none_or(|t| !t.kokushi_alert));

        // The weak level ignores these signs.
        let mut state = CpuGameState::new();
        state.all_discards[1] = middle_discards(8);
        let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
        assert!(assess_threat(&state, 1, &config).is_none());
    }

    #[test]
    fn test_orphans_dangerous_against_kokushi_suspect() {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.all_discards[1] = vec![
            Tile::new(Tile::M5),
            Tile::new(Tile::P4),
            Tile::new(Tile::S6),
            Tile::new(Tile::M3),
            Tile::new(Tile::P7),
            Tile::new(Tile::S5),
            Tile::new(Tile::M4),
            Tile::new(Tile::P6),
        ];
        let config = test_config();

        let terminal = evaluate_safety(Tile::new(Tile::M1), &state, &config);
        let honour = evaluate_safety(Tile::new(Tile::Z1), &state, &config);
        let middle = evaluate_safety(Tile::new(Tile::S2), &state, &config);

        assert!(
            terminal <= 0.1,
            "an unseen terminal should be in the highest-risk tier: {terminal}"
        );
        assert!(
            honour <= 0.1,
            "an unseen honour should be in the highest-risk tier: {honour}"
        );
        assert!(
            middle > terminal && middle > honour,
            "a simple tile should be safer than a terminal or honour: {middle}"
        );

        let genbutsu = evaluate_safety(Tile::new(Tile::M5), &state, &config);
        assert_eq!(genbutsu, 1.0);
    }

    #[test]
    fn test_live_dragon_is_deadly_against_dragon_alert() {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.player_melds[1] = vec![pon_meld(Tile::Z5), pon_meld(Tile::Z6)];

        let safety = evaluate_safety(Tile::new(Tile::Z7), &state, &test_config());
        assert!(
            safety <= 0.05,
            "live third dragon should be deadly: {safety}"
        );

        state.all_discards[1].push(Tile::new(Tile::Z7));
        let safety = evaluate_safety(Tile::new(Tile::Z7), &state, &test_config());
        assert_eq!(safety, 1.0);
    }

    #[test]
    fn test_flush_suit_and_honours_are_dangerous() {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.player_melds[1] = vec![pon_meld(Tile::P2), pon_meld(Tile::P7)];
        let config = test_config();

        let in_suit = evaluate_safety(Tile::new(Tile::P5), &state, &config);
        let off_suit = evaluate_safety(Tile::new(Tile::S5), &state, &config);
        let honour = evaluate_safety(Tile::new(Tile::Z3), &state, &config);

        assert!(
            in_suit < off_suit,
            "the flush suit should be riskier than an off-suit tile: {in_suit} vs {off_suit}"
        );
        assert!(
            honour < 1.0,
            "honours should also be treated cautiously against a flush hand"
        );
    }

    fn chi_meld(start: TileType) -> Meld {
        Meld {
            tiles: tiles(&[start, start + 1, start + 2]),
            category: MeldType::Chi,
            from: MeldFrom::Previous,
            called_tile: Some(Tile::new(start)),
        }
    }

    #[test]
    fn test_flush_read_from_discards() {
        // #416: two character chiis, but five characters discarded.
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.player_melds[1] = vec![chi_meld(Tile::M1), chi_meld(Tile::M2)];
        let config = test_config();

        state.all_discards[1] = tiles(&[Tile::P1, Tile::S9, Tile::P8, Tile::S2, Tile::P4]);
        let threat = assess_threat(&state, 1, &config).expect("flush signs");
        assert_eq!(threat.flush_suit, Some(0));

        state.all_discards[1] = tiles(&[Tile::M1, Tile::M3, Tile::M6, Tile::M7, Tile::M9]);
        assert!(assess_threat(&state, 1, &config).is_none());
    }

    #[test]
    fn test_flush_read_from_one_meld() {
        // #416: one bamboo pon and six discards without a bamboo or an
        // honour beyond one.
        let mut state = CpuGameState::new();
        state.player_melds[1] = vec![pon_meld(Tile::S7)];
        let config = test_config();
        state.all_discards[1] =
            tiles(&[Tile::M1, Tile::P9, Tile::Z1, Tile::M5, Tile::P3, Tile::M8]);
        let threat = assess_threat(&state, 1, &config).expect("flush signs");
        assert_eq!(threat.flush_suit, Some(2));

        // Five discards are too few to tell.
        state.all_discards[1].pop();
        assert!(assess_threat(&state, 1, &config).is_none());
        // A bamboo in the discards rules it out.
        state.all_discards[1].push(Tile::new(Tile::S2));
        assert!(assess_threat(&state, 1, &config).is_none());
    }

    #[test]
    fn test_flush_suit_far_riskier_than_other_suits() {
        // #416: against a character flush, 5p is much safer than 5m or
        // a live North.
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.player_melds[1] = vec![chi_meld(Tile::M1), chi_meld(Tile::M2)];
        let config = test_config();
        let safety = |t: TileType| evaluate_safety(Tile::new(t), &state, &config);

        let (in_suit, honour, off_suit) = (safety(Tile::M5), safety(Tile::Z4), safety(Tile::P5));
        assert!(in_suit < off_suit && honour < off_suit);
        assert!(off_suit - honour > 0.2, "{honour} vs {off_suit}");
    }

    #[test]
    fn test_tile_passed_after_riichi_is_safe() {
        // #405: South declares riichi; the 5p West discards afterwards
        // passes South, who is now furiten on it.
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        let discard = |state: &mut CpuGameState, player: Wind, tile: TileType| {
            state.update(&ServerEvent::TileDiscarded {
                player,
                tile: Tile::new(tile),
                is_tsumogiri: false,
                hand_index: None,
            });
        };
        let config = test_config();

        // Discarded before the riichi: no help.
        discard(&mut state, Wind::West, Tile::M5);
        state.update(&ServerEvent::PlayerRiichi {
            player: Wind::South,
            scores: [25000, 24000, 25000, 25000],
            riichi_sticks: 1,
        });
        assert!(evaluate_safety(Tile::new(Tile::M5), &state, &config) < 0.5);

        let before = evaluate_safety(Tile::new(Tile::P5), &state, &config);
        discard(&mut state, Wind::West, Tile::P5);
        assert!(before < 0.5);
        assert_eq!(evaluate_safety(Tile::new(Tile::P5), &state, &config), 1.0);
    }

    #[test]
    fn test_passed_tile_counts_only_against_riichi_players() {
        // #405: West has three melds but no riichi; a 5p East discarded
        // after South's riichi is safe against South, not West.
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::North;
        state.player_riichi[1] = true;
        state.player_melds[2] = vec![pon_meld(Tile::M2), pon_meld(Tile::S7), pon_meld(Tile::Z5)];
        state.update(&ServerEvent::TileDiscarded {
            player: Wind::East,
            tile: Tile::new(Tile::P5),
            is_tsumogiri: false,
            hand_index: None,
        });
        assert_eq!(state.passed_after_riichi[1], tiles(&[Tile::P5]));
        assert!(state.passed_after_riichi[2].is_empty());
        assert!(evaluate_safety(Tile::new(Tile::P5), &state, &test_config()) < 1.0);
    }

    #[test]
    fn test_melded_threat_weaker_than_riichi() {
        let melds = vec![pon_meld(Tile::M2), pon_meld(Tile::P5), pon_meld(Tile::S7)];

        let mut melded = CpuGameState::new();
        melded.my_seat_wind = Wind::East;
        melded.player_melds[1] = melds;

        let mut riichi = CpuGameState::new();
        riichi.my_seat_wind = Wind::East;
        riichi.player_riichi[1] = true;

        let config = test_config();
        let vs_melded = evaluate_safety(Tile::new(Tile::S5), &melded, &config);
        let vs_riichi = evaluate_safety(Tile::new(Tile::S5), &riichi, &config);
        assert!(vs_melded > vs_riichi);
        assert!(vs_melded < 1.0);
    }

    #[test]
    fn test_live_yakuhai_more_dangerous_when_strict() {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.round_wind = Wind::East;
        state.player_riichi[1] = true;

        let config = test_config(); // Normal enables strict checks.
        let yakuhai = evaluate_safety(Tile::new(Tile::Z5), &state, &config);
        let guest = evaluate_safety(Tile::new(Tile::Z3), &state, &config);
        assert!(
            yakuhai < guest,
            "an unseen value honour ({yakuhai}) should be riskier than a guest wind ({guest})"
        );

        // The weak level keeps the visibility-only estimate.
        let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
        let yakuhai = evaluate_safety(Tile::new(Tile::Z5), &state, &config);
        let guest = evaluate_safety(Tile::new(Tile::Z3), &state, &config);
        assert_eq!(yakuhai, guest);
    }

    #[test]
    fn test_dora_neighbor_more_dangerous_when_strict() {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.player_riichi[1] = true;
        state.dora_indicators = vec![Tile::new(Tile::M4)]; // dora is 5m

        let config = test_config();
        let near_dora = evaluate_safety(Tile::new(Tile::M5), &state, &config);
        let plain = evaluate_safety(Tile::new(Tile::S5), &state, &config);
        assert!(near_dora < plain);
    }

    /// East facing a South riichi with `river` discarded.
    fn against_riichi(river: &[TileType]) -> CpuGameState {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.player_riichi[1] = true;
        state.all_discards[1] = tiles(river);
        state
    }

    fn safety_of(state: &CpuGameState, tile: TileType) -> f64 {
        evaluate_safety(Tile::new(tile), state, &rated_config())
    }

    #[test]
    fn test_a_suji_terminal_is_safer_than_other_suji() {
        // Against one riichi a suji 1 or 9 dealt in on 0.6% of discards, a
        // suji 3 or 7 on 6.6%. The rough order rates them alike.
        let state = against_riichi(&[Tile::M4, Tile::P1, Tile::P7]);
        let (one, seven, four) = (Tile::M1, Tile::M7, Tile::P4);
        assert!(safety_of(&state, one) > safety_of(&state, four));
        assert!(safety_of(&state, four) > safety_of(&state, seven));
        let rough = |t| evaluate_safety(Tile::new(t), &state, &test_config());
        assert_eq!(rough(one), rough(seven));
    }

    #[test]
    fn test_honours_are_safer_than_the_rough_order_rates_them() {
        // An honour with one copy seen, our own, dealt in on 2.4% of
        // discards, and on 1.1% with two; a 9 with no suji on 6.5%.
        let mut state = against_riichi(&[Tile::M4]);
        state.my_hand = tiles(&[Tile::Z2, Tile::Z3]);
        let live = safety_of(&state, Tile::Z2);
        assert!(live > safety_of(&state, Tile::P9));
        assert!(live > safety_of(&state, Tile::M7));
        state.all_discards[2] = tiles(&[Tile::Z2]);
        assert!(safety_of(&state, Tile::Z2) > live);
        // The last copy of a kind cannot deal in.
        state.all_discards[2] = tiles(&[Tile::Z2; 3]);
        assert_eq!(safety_of(&state, Tile::Z2), 1.0);
    }

    #[test]
    fn test_danger_rises_as_two_sided_waits_are_ruled_out() {
        // Neither river gives 5p a suji, but the later one leaves fewer
        // two-sided waits.
        let early = against_riichi(&[Tile::Z1]);
        let late = against_riichi(&[Tile::M4, Tile::M5, Tile::M6, Tile::S4, Tile::S5]);
        assert!(safety_of(&late, Tile::P5) < safety_of(&early, Tile::P5) - 0.3);

        // Eight waits left: 1.27 / 8 is a 16% chance.
        let risk = 1.0 - safety_of(&late, Tile::P5);
        assert!((risk - RISK_PER_RATE * 1.27 / 8.0).abs() < 1e-9, "{risk}");
    }

    #[test]
    fn test_three_player_games_have_no_two_sided_waits_in_characters() {
        let four_players = against_riichi(&[]);
        let mut three_players = four_players.clone();
        three_players.three_player = true;
        let risk = |state: &CpuGameState| 1.0 - safety_of(state, Tile::P5);
        assert!((risk(&three_players) - risk(&four_players) * 1.5).abs() < 1e-9);
    }

    #[test]
    fn test_risks_of_several_riichis_add_up() {
        let mut state = against_riichi(&[Tile::P5]);
        state.all_discards[2] = tiles(&[Tile::P5]);
        let one = 1.0 - safety_of(&state, Tile::M5);
        state.player_riichi[2] = true;
        let two = 1.0 - safety_of(&state, Tile::M5);
        assert!((two - 2.0 * one).abs() < 1e-9, "{one} {two}");
        assert_eq!(safety_of(&state, Tile::P5), 1.0);
    }

    #[test]
    fn test_deal_in_rates_count_dora_honours() {
        let mut state = against_riichi(&[Tile::M4]);
        let plain = safety_of(&state, Tile::Z2);
        state.dora_indicators = tiles(&[Tile::Z1]);
        assert!(safety_of(&state, Tile::Z2) < plain);
    }

    #[test]
    fn test_only_strong_uses_deal_in_rates() {
        let state = against_riichi(&[Tile::M4]);
        for (level, rated) in [
            (CpuLevel::Weak, false),
            (CpuLevel::Normal, false),
            (CpuLevel::Strong, true),
        ] {
            let config = CpuConfig::new(level, CpuPersonality::Balanced);
            let safety = |t| evaluate_safety(Tile::new(t), &state, &config);
            assert_eq!(safety(Tile::M1) > safety(Tile::M7), rated, "{level:?}");
        }
    }

    #[test]
    fn test_dora_honour_more_dangerous() {
        // #417: South against a West riichi, one copy visible.
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.player_riichi[2] = true;
        state.all_discards[1] = tiles(&[Tile::Z2]);
        let config = test_config();
        let south = |state: &CpuGameState| evaluate_safety(Tile::new(Tile::Z2), state, &config);

        state.dora_indicators = tiles(&[Tile::Z3]); // dora: North
        let plain = south(&state);
        state.dora_indicators = tiles(&[Tile::Z1]); // dora: South
        let dora = south(&state);
        assert!(dora < plain, "dora {dora} vs plain {plain}");

        // With three copies visible the last one is nearly safe either way.
        state.all_discards[1] = tiles(&[Tile::Z2; 3]);
        let dora = south(&state);
        state.dora_indicators = tiles(&[Tile::Z3]);
        assert_eq!(dora, south(&state));
    }

    #[test]
    fn test_one_chance_safer_when_strict() {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.player_riichi[1] = true;
        // Three visible 4s alone is not enough; show three 4s and three
        // 6s so every sequence through 5s is one-chance.
        state.all_discards[2] = vec![
            Tile::new(Tile::S4),
            Tile::new(Tile::S4),
            Tile::new(Tile::S4),
            Tile::new(Tile::S6),
            Tile::new(Tile::S6),
            Tile::new(Tile::S6),
        ];

        let config = test_config();
        let one_chance = evaluate_safety(Tile::new(Tile::S5), &state, &config);
        let plain = evaluate_safety(Tile::new(Tile::M5), &state, &config);
        assert!(one_chance > plain);
    }

    // --- evaluate_safety (public) ---

    #[test]
    fn test_evaluate_safety_no_riichi_returns_1() {
        let mut state = CpuGameState::new();
        state.remaining_tiles = 40;
        let safety = evaluate_safety(Tile::new(Tile::M5), &state, &test_config());
        assert_eq!(safety, 1.0);
    }

    #[test]
    fn test_latent_threat_late_in_the_hand() {
        // #408: with no threat shown, late tiles are rated against all
        // three opponents at a low weight.
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        for discards in state.all_discards.iter_mut().skip(1) {
            *discards = tiles(&[Tile::S5]);
        }
        let config = test_config();
        let safety = |state: &CpuGameState, t: TileType, config: &CpuConfig| {
            evaluate_safety(Tile::new(t), state, config)
        };

        state.remaining_tiles = LATE_HAND_TILES + 1;
        assert_eq!(safety(&state, Tile::P5, &config), 1.0);

        state.remaining_tiles = LATE_HAND_TILES;
        assert_eq!(safety(&state, Tile::S5, &config), 1.0);
        let musuji = safety(&state, Tile::P5, &config);
        assert!(musuji < 0.8, "{musuji}");
        let mut riichi = state.clone();
        riichi.player_riichi[1] = true;
        assert!(
            musuji > safety(&riichi, Tile::P5, &config),
            "weaker than a riichi"
        );

        let without = config.clone().without_group(HeuristicGroup::LatentThreat);
        assert_eq!(safety(&state, Tile::P5, &without), 1.0);
    }

    #[test]
    fn test_evaluate_safety_skips_self() {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.player_riichi[0] = true; // our own riichi
        state.remaining_tiles = 40;
        let safety = evaluate_safety(Tile::new(Tile::M5), &state, &test_config());
        assert_eq!(safety, 1.0);
    }

    #[test]
    fn test_evaluate_safety_genbutsu_riichi_opponent() {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.player_riichi[1] = true;
        state.all_discards[1] = vec![Tile::new(Tile::M5)];
        let safety = evaluate_safety(Tile::new(Tile::M5), &state, &test_config());
        assert_eq!(safety, 1.0);
    }

    #[test]
    fn test_evaluate_safety_uses_opponent_seat_wind_for_yakuhai() {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        state.round_wind = Wind::West;
        state.player_riichi[1] = true;

        let opponent_seat_wind = evaluate_safety(Tile::new(Tile::Z2), &state, &test_config());
        let my_seat_wind = evaluate_safety(Tile::new(Tile::Z1), &state, &test_config());

        assert!(opponent_seat_wind < my_seat_wind);
    }

    #[test]
    fn test_evaluate_safety_multiple_riichi_takes_min() {
        let mut state = CpuGameState::new();
        state.my_seat_wind = Wind::East;
        // 5m is genbutsu against South but live against West,
        // so the minimum must win.
        state.player_riichi[1] = true;
        state.player_riichi[2] = true;
        state.all_discards[1] = vec![Tile::new(Tile::M5)];
        let safety = evaluate_safety(Tile::new(Tile::M5), &state, &test_config());
        assert!(safety < 1.0);
    }

    // --- is_suji: remaining num patterns ---

    #[test]
    fn test_suji_3m_when_6m_discarded() {
        let discards = vec![Tile::new(Tile::M6)];
        assert!(is_suji(Tile::M3, &discards));
        assert!(is_suji(Tile::M9, &discards));
    }

    #[test]
    fn test_suji_4m_needs_1m_and_7m() {
        // #406: one side alone leaves the other two-sided wait open.
        assert!(!is_suji(Tile::M4, &[Tile::new(Tile::M1)]));
        assert!(!is_suji(Tile::M4, &[Tile::new(Tile::M7)]));
        assert!(is_suji(Tile::M4, &tiles(&[Tile::M1, Tile::M7])));
        assert!(!is_suji(Tile::M4, &[Tile::new(Tile::M2)]));
    }

    #[test]
    fn test_suji_5m_needs_2m_and_8m() {
        assert!(!is_suji(Tile::M5, &[Tile::new(Tile::M2)]));
        assert!(!is_suji(Tile::M5, &[Tile::new(Tile::M8)]));
        assert!(is_suji(Tile::M5, &tiles(&[Tile::M2, Tile::M8])));
    }

    #[test]
    fn test_suji_6m_needs_3m_and_9m() {
        assert!(!is_suji(Tile::M6, &[Tile::new(Tile::M3)]));
        assert!(!is_suji(Tile::M6, &[Tile::new(Tile::M9)]));
        assert!(is_suji(Tile::M6, &tiles(&[Tile::M3, Tile::M9])));
    }

    #[test]
    fn test_half_suji() {
        // #406: half suji applies only to 4, 5 and 6 with one side covered.
        assert!(is_half_suji(Tile::P4, &[Tile::new(Tile::P1)]));
        assert!(is_half_suji(Tile::P4, &[Tile::new(Tile::P7)]));
        assert!(!is_half_suji(Tile::P4, &tiles(&[Tile::P1, Tile::P7])));
        assert!(!is_half_suji(Tile::P4, &[]));
        assert!(!is_half_suji(Tile::P1, &[Tile::new(Tile::P4)]));
        assert!(!is_half_suji(Tile::Z1, &[Tile::new(Tile::Z1)]));
    }

    #[test]
    fn test_half_suji_safety_between_no_suji_and_suji() {
        // #406: the repro from the issue, a riichi against a 4p.
        let state = CpuGameState::new();
        let safety = |discards: &[Tile]| {
            evaluate_safety_against_player(Tile::new(Tile::P4), discards, &state)
        };
        let none = safety(&[]);
        let half = safety(&[Tile::new(Tile::P1)]);
        let full = safety(&tiles(&[Tile::P1, Tile::P7]));
        assert!(none < half && half < full, "{none} < {half} < {full}");
    }

    #[test]
    fn test_suji_pin_suit() {
        let discards = vec![Tile::new(Tile::P4)];
        assert!(is_suji(Tile::P1, &discards));
        assert!(is_suji(Tile::P7, &discards));
        assert!(!is_suji(Tile::M1, &discards)); // other suits unaffected
    }

    #[test]
    fn test_suji_sou_suit() {
        let discards = vec![Tile::new(Tile::S5)];
        assert!(is_suji(Tile::S2, &discards));
        assert!(is_suji(Tile::S8, &discards));
    }

    #[test]
    fn test_suji_honour_tile_returns_false() {
        let discards = vec![Tile::new(Tile::M4)];
        assert!(!is_suji(Tile::Z1, &discards));
        assert!(!is_suji(Tile::Z7, &discards));
    }

    #[test]
    fn test_suji_no_partner_in_discards() {
        let discards = vec![Tile::new(Tile::M3)];
        assert!(!is_suji(Tile::M1, &discards)); // 1m's partner is 4m
    }

    // --- evaluate_safety_against_player: base safety values ---

    #[test]
    fn test_suji_safety_value() {
        let discards = vec![Tile::new(Tile::M4)];
        let state = CpuGameState::new();
        let safety = evaluate_safety_against_player(Tile::new(Tile::M1), &discards, &state);
        assert_eq!(safety, 0.75);
    }

    #[test]
    fn test_kabe_safety_value() {
        // With all 2m visible, the only sequence through 1m is blocked.
        let mut state = CpuGameState::new();
        state.all_discards[0] = vec![Tile::new(Tile::M2); 4];
        let discards: Vec<Tile> = vec![];
        let safety = evaluate_safety_against_player(Tile::new(Tile::M1), &discards, &state);
        assert_eq!(safety, 0.7);
    }

    #[test]
    fn test_end_tile_safety() {
        let state = CpuGameState::new();
        let discards: Vec<Tile> = vec![];
        assert_eq!(
            evaluate_safety_against_player(Tile::new(Tile::M1), &discards, &state),
            0.4
        );
        assert_eq!(
            evaluate_safety_against_player(Tile::new(Tile::M9), &discards, &state),
            0.4
        );
    }

    #[test]
    fn test_near_end_tile_safety() {
        let state = CpuGameState::new();
        let discards: Vec<Tile> = vec![];
        assert_eq!(
            evaluate_safety_against_player(Tile::new(Tile::M2), &discards, &state),
            0.3
        );
        assert_eq!(
            evaluate_safety_against_player(Tile::new(Tile::M8), &discards, &state),
            0.3
        );
    }

    #[test]
    fn test_3_7_tile_safety() {
        let state = CpuGameState::new();
        let discards: Vec<Tile> = vec![];
        assert_eq!(
            evaluate_safety_against_player(Tile::new(Tile::M3), &discards, &state),
            0.2
        );
        assert_eq!(
            evaluate_safety_against_player(Tile::new(Tile::M7), &discards, &state),
            0.2
        );
    }

    #[test]
    fn test_middle_tile_safety() {
        let state = CpuGameState::new();
        let discards: Vec<Tile> = vec![];
        assert_eq!(
            evaluate_safety_against_player(Tile::new(Tile::M4), &discards, &state),
            0.15
        );
        assert_eq!(
            evaluate_safety_against_player(Tile::new(Tile::M5), &discards, &state),
            0.15
        );
        assert_eq!(
            evaluate_safety_against_player(Tile::new(Tile::M6), &discards, &state),
            0.15
        );
    }

    #[test]
    fn test_honour_tile_visible_counts() {
        let discards: Vec<Tile> = vec![];
        {
            let state = CpuGameState::new();
            assert_eq!(
                evaluate_safety_against_player(Tile::new(Tile::Z1), &discards, &state),
                0.3
            );
        }
        {
            let mut state = CpuGameState::new();
            state.my_hand = vec![Tile::new(Tile::Z1)];
            assert_eq!(
                evaluate_safety_against_player(Tile::new(Tile::Z1), &discards, &state),
                0.4
            );
        }
        {
            let mut state = CpuGameState::new();
            state.my_hand = vec![Tile::new(Tile::Z1); 2];
            assert_eq!(
                evaluate_safety_against_player(Tile::new(Tile::Z1), &discards, &state),
                0.6
            );
        }
        {
            let mut state = CpuGameState::new();
            state.my_hand = vec![Tile::new(Tile::Z1); 3];
            assert_eq!(
                evaluate_safety_against_player(Tile::new(Tile::Z1), &discards, &state),
                0.95
            );
        }
        {
            let mut state = CpuGameState::new();
            state.my_hand = vec![Tile::new(Tile::Z1); 4];
            assert_eq!(
                evaluate_safety_against_player(Tile::new(Tile::Z1), &discards, &state),
                1.0
            );
        }
    }

    // --- is_kabe ---

    #[test]
    fn test_kabe_1m_when_2m_exhausted() {
        let mut counts = [0u8; 34];
        counts[Tile::M2 as usize] = 4;
        assert!(is_kabe(Tile::M1, &counts));
    }

    #[test]
    fn test_kabe_1m_not_blocked() {
        let counts = [0u8; 34];
        assert!(!is_kabe(Tile::M1, &counts));
    }

    #[test]
    fn test_kabe_9m_when_8m_exhausted() {
        let mut counts = [0u8; 34];
        counts[Tile::M8 as usize] = 4;
        assert!(is_kabe(Tile::M9, &counts));
    }

    #[test]
    fn test_kabe_2m_fully_blocked() {
        let mut counts = [0u8; 34];
        counts[Tile::M3 as usize] = 4;
        assert!(is_kabe(Tile::M2, &counts));
    }

    #[test]
    fn test_kabe_2m_partially_blocked() {
        // Only one of 2m's two sequences is blocked, so no wall.
        let mut counts = [0u8; 34];
        counts[Tile::M1 as usize] = 4;
        assert!(!is_kabe(Tile::M2, &counts));
    }

    #[test]
    fn test_kabe_8m_fully_blocked() {
        let mut counts = [0u8; 34];
        counts[Tile::M7 as usize] = 4;
        assert!(is_kabe(Tile::M8, &counts));
    }

    #[test]
    fn test_kabe_middle_5m_fully_blocked() {
        let mut counts = [0u8; 34];
        counts[Tile::M4 as usize] = 4;
        counts[Tile::M6 as usize] = 4;
        assert!(is_kabe(Tile::M5, &counts));
    }

    #[test]
    fn test_kabe_middle_5m_partially_blocked() {
        // 567m stays open, so no wall.
        let mut counts = [0u8; 34];
        counts[Tile::M4 as usize] = 4;
        assert!(!is_kabe(Tile::M5, &counts));
    }

    #[test]
    fn test_kabe_pin_suit() {
        let mut counts = [0u8; 34];
        counts[Tile::P2 as usize] = 4;
        assert!(is_kabe(Tile::P1, &counts));
    }

    #[test]
    fn test_kabe_honour_tile_returns_false() {
        let mut counts = [0u8; 34];
        counts[Tile::Z1 as usize] = 4;
        assert!(!is_kabe(Tile::Z1, &counts));
    }
}
