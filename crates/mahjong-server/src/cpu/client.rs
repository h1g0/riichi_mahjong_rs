//! CPU client: receives ServerEvents and returns ClientActions, speaking
//! exactly the same protocol as a human player.

use std::cell::Cell;

use mahjong_core::hand::Hand;
use mahjong_core::hand_info::hand_analyzer::{calc_shanten_number, calc_shanten_number_by_form};
use mahjong_core::hand_info::meld::{Meld, MeldFrom, MeldType};
use mahjong_core::settings::Settings;
use mahjong_core::tile::Tile;
use mahjong_core::winning_hand::name::Form;
use serde::{Deserialize, Serialize};

use crate::protocol::{AvailableCall, ClientAction, ServerEvent};

use super::aim;
use super::evaluator;
use super::heuristics::{self, HeuristicGroup};
use super::state::CpuGameState;
use super::yaku_route;

/// CPU skill level.
///
/// Ordered `Weak < Normal < Strong`. Each level plays the heuristics of its
/// own [`HeuristicTier`](heuristics::HeuristicTier) and of the tiers below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CpuLevel {
    /// Beginner: shanten and basic heuristics, makes mistakes
    Weak,
    /// Intermediate: also tile acceptance and common heuristics
    Normal,
    /// Advanced: also hand value and advanced heuristics
    Strong,
}

impl CpuLevel {
    pub fn display_name(&self) -> &'static str {
        match self {
            CpuLevel::Weak => "Weak",
            CpuLevel::Normal => "Normal",
            CpuLevel::Strong => "Strong",
        }
    }

    /// Whether tile acceptance is considered.
    pub fn uses_acceptance_count(&self) -> bool {
        matches!(self, CpuLevel::Normal | CpuLevel::Strong)
    }

    /// Whether hand value estimation is used.
    pub fn uses_value_estimation(&self) -> bool {
        matches!(self, CpuLevel::Strong)
    }

    /// Whether defensive play is used.
    pub fn uses_defense(&self) -> bool {
        matches!(self, CpuLevel::Normal | CpuLevel::Strong)
    }

    /// Whether deliberate mistakes (non-best discards) may occur.
    pub fn should_make_mistake(&self) -> bool {
        matches!(self, CpuLevel::Weak)
    }
}

/// CPU personality (playing style).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CpuPersonality {
    Balanced,
    /// Rushes cheap fast wins (tanyao, pinfu, ...)
    Speedy,
    /// Chases value: closed riichi, value honours, dora
    HighValue,
    /// Prioritizes safe tiles and avoiding deal-ins
    Defensive,
}

impl CpuPersonality {
    pub fn display_name(&self) -> &'static str {
        match self {
            CpuPersonality::Balanced => "Balanced",
            CpuPersonality::Speedy => "Speedy",
            CpuPersonality::HighValue => "HighValue",
            CpuPersonality::Defensive => "Defensive",
        }
    }
}

/// Per-personality tuning parameters.
#[derive(Debug, Clone)]
pub struct PersonalityParams {
    /// Call eagerness, 0.0 (never calls) to 1.0 (calls eagerly)
    pub call_aggressiveness: f64,
    /// Weight on hand value
    pub value_weight: f64,
    /// Weight on winning fast
    pub speed_weight: f64,
    /// Fold threshold; higher folds earlier
    pub retreat_threshold: f64,
    /// Riichi eagerness, 0.0 (never) to 1.0 (eager)
    pub riichi_aggressiveness: f64,
}

/// How a CPU calls, set apart from its personality so that calling can be
/// measured on its own (#403).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallStyle {
    /// No pon or chi at all.
    Closed,
    /// Pon value honours only.
    ValueHonours,
    /// Every call that brings the hand closer to tenpai, and no other.
    Closer,
    /// Also calls that keep the distance to tenpai but leave more tiles to
    /// draw.
    Wider,
}

/// Which yaku a call may rely on, for comparing ways of playing (#404).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YakuCallStyle {
    /// Only calls whose yaku is settled when made: a value-honour triplet,
    /// a hand of simples only, or a flush.
    Settled,
    /// As `Settled`, and also All Simples with up to two terminals or
    /// honours still to discard (#164).
    SettledOrKuitan,
    /// Any call with a yaku prospect (#162), as without a style.
    Prospect,
    /// Also Mixed Triple Sequence and Pure Straight prospects, whose tiles
    /// the open hand then keeps.
    Broad,
}

/// How a closed tenpai answers an opponent's riichi: declare a chasing
/// riichi or stay damaten. Each style decides only hands with a yaku; a
/// yakuless hand still declares (#168), and one with no winning tile or
/// draw left stays damaten (#419). For comparing ways of playing (#453).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChaseRiichiStyle {
    /// Always declare.
    Always,
    /// Never declare.
    Damaten,
    /// Declare when riichi makes every wait mangan or better.
    Mangan,
    /// Declare unless in first place alone.
    NotTop,
    /// Declare only in last place alone.
    Last,
    /// Declare with six or more live waits.
    GoodShape,
    /// Declare with six or more live waits, or when riichi makes every
    /// wait mangan or better.
    GoodShapeOrMangan,
}

/// CPU configuration: level plus personality.
#[derive(Debug, Clone)]
pub struct CpuConfig {
    pub level: CpuLevel,
    pub personality: CpuPersonality,
    pub params: PersonalityParams,
    /// Whether heuristics apply.
    ///
    /// Normally true; false restores the pre-heuristics behaviour for
    /// A/B comparison in simulations.
    pub heuristics_enabled: bool,
    /// Bit mask of [`HeuristicGroup`]s switched off on their own: those in
    /// [`HeuristicGroup::OFF_BY_DEFAULT`] and those switched off with
    /// [`CpuConfig::without_group`].
    disabled_groups: u128,
    /// How the CPU calls; `None` follows the personality (#403). The call
    /// restrictions of the heuristics apply either way.
    pub call_style: Option<CallStyle>,
    /// Which yaku a call may rely on; `None` is
    /// [`YakuCallStyle::Prospect`] (#404).
    pub yaku_calls: Option<YakuCallStyle>,
    /// How a closed tenpai answers an opponent's riichi; `None` leaves it
    /// to the other riichi judgements and the personality.
    pub chase_riichi: Option<ChaseRiichiStyle>,
}

impl CpuConfig {
    pub fn new(level: CpuLevel, personality: CpuPersonality) -> Self {
        let params = PersonalityParams::from_personality(personality);
        CpuConfig {
            level,
            personality,
            params,
            heuristics_enabled: true,
            disabled_groups: HeuristicGroup::OFF_BY_DEFAULT
                .iter()
                .fold(0, |mask, &group| mask | group_bit(group)),
            call_style: None,
            yaku_calls: None,
            chase_riichi: None,
        }
    }

    /// Returns a copy that answers an opponent's riichi in `style`.
    pub fn with_chase_riichi(mut self, style: ChaseRiichiStyle) -> Self {
        self.chase_riichi = Some(style);
        self
    }

    /// Returns a copy whose calls rely on yaku as `style` says (#404).
    pub fn with_yaku_calls(mut self, style: YakuCallStyle) -> Self {
        self.yaku_calls = Some(style);
        self
    }

    /// Returns a copy that calls in `style` whatever its personality
    /// (#403).
    pub fn with_call_style(mut self, style: CallStyle) -> Self {
        self.call_style = Some(style);
        self
    }

    /// Returns a copy with heuristics disabled, for A/B simulations.
    pub fn without_heuristics(mut self) -> Self {
        self.heuristics_enabled = false;
        self
    }

    /// Returns a copy with one heuristic group switched off, for measuring
    /// what that group contributes. The other groups stay as they were.
    pub fn without_group(mut self, group: HeuristicGroup) -> Self {
        self.disabled_groups |= group_bit(group);
        self
    }

    /// Returns a copy with one heuristic group switched on, including a
    /// group in [`HeuristicGroup::OFF_BY_DEFAULT`], to measure or test it.
    /// It has no effect while heuristics are disabled.
    pub fn with_group(mut self, group: HeuristicGroup) -> Self {
        self.disabled_groups &= !group_bit(group);
        self
    }

    /// Whether `group` applies: heuristics are enabled, the level reaches
    /// the group's [tier](HeuristicGroup::tier), and the group is on.
    /// A group is on unless it is in [`HeuristicGroup::OFF_BY_DEFAULT`] or
    /// switched off with [`CpuConfig::without_group`], and
    /// [`CpuConfig::with_group`] switches it back on.
    pub fn uses(&self, group: HeuristicGroup) -> bool {
        self.heuristics_enabled
            && self.level >= group.tier().min_level()
            && self.disabled_groups & group_bit(group) == 0
    }

    /// The same answer as [`CpuConfig::uses`], for a rule whose own
    /// condition already holds. When the group is on, it also records on
    /// this thread that the group had a say, so that `heuristic_probe` can
    /// tell a group that never gets a chance from one that other logic
    /// overlaps (#410). See [`take_applied_groups`].
    pub fn applies(&self, group: HeuristicGroup) -> bool {
        let applies = self.uses(group);
        if applies {
            record_applied(group);
        }
        applies
    }

    /// Whether base logic that makes the same play as `group` may run, for
    /// base logic whose own condition already holds.
    ///
    /// It stops only when the group is switched off on its own with
    /// [`CpuConfig::without_group`], so that a measurement without the
    /// group lacks the play itself (#410). A group off by default never
    /// gates base logic this way. A CPU made with
    /// [`CpuConfig::without_heuristics`] keeps the base logic, whatever
    /// groups are switched off. Like [`CpuConfig::applies`], it records
    /// that a group that is on had a say.
    pub fn allows_base_play(&self, group: HeuristicGroup) -> bool {
        let uses = self.uses(group);
        if uses {
            record_applied(group);
        }
        uses || !self.heuristics_enabled
    }
}

pub(crate) fn group_bit(group: HeuristicGroup) -> u128 {
    1 << group as u32
}

thread_local! {
    /// Bit mask of the groups recorded by [`CpuConfig::applies`] on this
    /// thread since the last [`take_applied_groups`].
    static APPLIED_GROUPS: Cell<u128> = const { Cell::new(0) };
}

fn record_applied(group: HeuristicGroup) {
    APPLIED_GROUPS.with(|applied| applied.set(applied.get() | group_bit(group)));
}

/// Returns and clears the groups that had a say on this thread (#410), as
/// a bit mask of [`group_bit`]s.
pub(crate) fn take_applied_groups() -> u128 {
    APPLIED_GROUPS.with(|applied| applied.replace(0))
}

/// Shuffles CPU configs (i.e. their seat order) in place.
///
/// Pass only the configs that actually play (e.g. the first two in a
/// three-player game).
pub fn shuffle_cpu_configs(configs: &mut [CpuConfig]) {
    use rand::seq::SliceRandom;
    configs.shuffle(&mut rand::rng());
}

/// CPU client: consumes ServerEvents and produces ClientActions.
pub struct CpuClient {
    pub config: CpuConfig,
    /// Game state, reconstructed purely from events
    pub state: CpuGameState,
}

impl CpuClient {
    /// Creates a CPU in seat 0 under the default rules.
    pub fn new(config: CpuConfig) -> Self {
        Self::new_with_rules(config, &Settings::new(), 0)
    }

    /// Creates a CPU with what it must know about the table that gameplay
    /// events do not repeat: the immutable rules and its own seat number.
    ///
    /// A wrong `seat` makes the CPU read another player's score as its own
    /// (#412), since events list scores by seat.
    pub fn new_with_rules(config: CpuConfig, rules: &Settings, seat: usize) -> Self {
        let mut state = CpuGameState::new();
        state.my_seat = seat;
        state.three_player = rules.three_player;
        state.nuki_dora = rules.three_player && rules.nuki_dora;
        state.opened_all_inside = rules.opened_all_inside;
        state.double_yakuman = rules.double_yakuman;
        state.kiriage_mangan = rules.kiriage_mangan;
        state.counted_yakuman = rules.counted_yakuman;
        CpuClient { config, state }
    }

    /// Handles a ServerEvent, returning a ClientAction when one is due.
    ///
    /// This is the CPU's gameplay interface to the server: like a human
    /// watching the screen, it learns changing state only from events.
    pub fn handle_event(&mut self, event: &ServerEvent) -> Option<ClientAction> {
        self.state.update(event);

        match event {
            ServerEvent::TileDrawn { .. } => {
                self.update_aim();
                Some(self.decide_on_draw())
            }
            ServerEvent::CallAvailable { .. } => Some(self.decide_call()),
            ServerEvent::HandUpdated { .. } => {
                if self.state.need_discard_after_call {
                    self.state.need_discard_after_call = false;
                    self.update_aim();
                    Some(self.decide_discard_after_call())
                } else {
                    None
                }
            }
            ServerEvent::NineTerminalsAvailable => Some(self.decide_nine_terminals()),
            _ => None,
        }
    }

    /// Chooses the hand's aim on its first decision, then keeps or drops it
    /// (#401, strong+, off by default).
    fn update_aim(&mut self) {
        if aim::aims(&self.config) {
            self.state.aim = Some(aim::next_aim(&self.state, &self.config));
        }
    }

    /// Post-draw decision: tsumo / riichi / pei / kan / discard.
    fn decide_on_draw(&self) -> ClientAction {
        if self.state.can_tsumo {
            return ClientAction::Tsumo;
        }

        if let Some(pei_action) = self.consider_pei() {
            return pei_action;
        }

        // Under riichi the hand is locked; only tsumogiri remains.
        if self.state.is_riichi {
            return ClientAction::Discard { tile: None };
        }

        // Only declare riichi with a tenpai-preserving discard in hand:
        // an invalid declaration is rejected by the server and would
        // stall the hand.
        if self.state.can_riichi
            && let Some(tile) = self.select_riichi_tile()
        {
            // Heuristic judgement (#168-#171); Neutral falls back to the
            // aggressiveness-based decision.
            let declare = if self.config.heuristics_enabled {
                let ctx = heuristics::CallContext {
                    state: &self.state,
                    config: &self.config,
                };
                match heuristics::judge_riichi(&ctx, tile) {
                    heuristics::RiichiJudgement::Declare => true,
                    heuristics::RiichiJudgement::Damaten => false,
                    heuristics::RiichiJudgement::Neutral => self.should_riichi(),
                }
            } else {
                self.should_riichi()
            };
            if declare {
                return ClientAction::Riichi { tile };
            }
        }

        if let Some(kan_action) = self.consider_ankan() {
            return kan_action;
        }

        self.decide_discard()
    }

    /// Picks a discard.
    fn decide_discard(&self) -> ClientAction {
        let candidates = evaluator::evaluate_discards(&self.state, &self.config);

        let attacking = self.should_attack();
        if let Some(tile) =
            evaluator::select_best_discard(&candidates, &self.config, attacking, &self.state)
        {
            if self.state.my_drawn == Some(tile) {
                ClientAction::Discard { tile: None }
            } else {
                ClientAction::Discard { tile: Some(tile) }
            }
        } else {
            ClientAction::Discard { tile: None }
        }
    }

    /// Picks the discard right after a call.
    fn decide_discard_after_call(&self) -> ClientAction {
        // Exclude swap-calling-forbidden tiles: the server would reject
        // them.
        let forbidden = self
            .state
            .my_melds()
            .last()
            .map(|meld| meld.forbidden_swap_tiles())
            .unwrap_or_default();

        let candidates: Vec<_> = evaluator::evaluate_discards(&self.state, &self.config)
            .into_iter()
            .filter(|c| !forbidden.contains(&c.tile.get()))
            .collect();
        let attacking = self.should_attack();

        if let Some(tile) =
            evaluator::select_best_discard(&candidates, &self.config, attacking, &self.state)
        {
            ClientAction::Discard { tile: Some(tile) }
        } else if let Some(&tile) = self
            .state
            .my_hand
            .iter()
            .rev()
            .find(|t| !forbidden.contains(&t.get()))
        {
            ClientAction::Discard { tile: Some(tile) }
        } else {
            ClientAction::Discard { tile: None }
        }
    }

    /// Call decision: ron / pon / chii / pass.
    fn decide_call(&self) -> ClientAction {
        let calls = &self.state.pending_calls;

        if calls.iter().any(|c| matches!(c, AvailableCall::Ron)) {
            return ClientAction::Ron;
        }

        for call in calls {
            if let AvailableCall::Pon { options } = call {
                if self.should_pon() {
                    // Prefer the option that spends the red five.
                    let tiles = options
                        .iter()
                        .find(|o| o[0].is_red_dora() || o[1].is_red_dora())
                        .copied()
                        .unwrap_or(options[0]);
                    return ClientAction::Pon { tiles };
                }
                break;
            }
        }

        // Called quads are always passed: they risk revealing new dora
        // for little value gain.
        for call in calls {
            if let AvailableCall::Chi { options } = call
                && let Some(tiles) = self.select_chi_option(options)
            {
                return ClientAction::Chi { tiles };
            }
        }

        ClientAction::Pass
    }

    /// Baseline riichi decision from the aggressiveness parameter,
    /// hedged when opponents have already declared.
    fn should_riichi(&self) -> bool {
        let params = &self.config.params;

        let riichi_count = self.state.player_riichi.iter().filter(|&&r| r).count();

        if riichi_count >= 2 && params.riichi_aggressiveness < 0.8 {
            return false;
        }

        if riichi_count >= 1 && params.riichi_aggressiveness < 0.4 {
            return false;
        }

        if self.state.remaining_tiles < 10 && params.riichi_aggressiveness < 0.9 {
            return false;
        }

        params.riichi_aggressiveness >= 0.4
    }

    /// Picks the riichi declaration discard.
    ///
    /// With [`HeuristicGroup::WaitKinds`] active, maximizes what the riichi
    /// can expect ([`heuristics::riichi_worth`]), or else, with
    /// [`HeuristicGroup::RiichiTileWaits`], the wait count, and breaks ties on
    /// safety; without either, safety alone decides.
    ///
    /// Returns `Some(Some(tile))` for a hand discard, `Some(None)` for
    /// tsumogiri, and `None` when no discard preserves tenpai.
    fn select_riichi_tile(&self) -> Option<Option<Tile>> {
        let mut all_tiles = self.state.my_hand.clone();
        if let Some(drawn) = self.state.my_drawn {
            all_tiles.push(drawn);
        }

        // Include melds so hands with a concealed kan are judged correctly.
        let melds = self.state.my_melds_for_analysis();
        let visible = self.state.visible_tile_counts();
        let mut best: Option<(Tile, f64, f64)> = None;

        for (i, &tile) in all_tiles.iter().enumerate() {
            let mut remaining: Vec<Tile> = all_tiles.clone();
            remaining.remove(i);

            let hand = Hand::new_with_melds(remaining.clone(), melds.clone(), None);
            let shanten = calc_shanten_number(&hand);

            if shanten.is_ready() {
                let safety = super::defense::evaluate_safety(tile, &self.state, &self.config);
                let waits = if self.config.applies(HeuristicGroup::WaitKinds) {
                    heuristics::riichi_worth(
                        &self.state,
                        &remaining,
                        &melds,
                        &visible,
                        tile,
                        safety,
                    )
                } else if self.config.applies(HeuristicGroup::RiichiTileWaits) {
                    f64::from(heuristics::remaining_wait_count(
                        &remaining, &melds, &visible,
                    ))
                } else {
                    0.0
                };
                let is_better = match best {
                    Some((_, best_waits, best_safety)) => {
                        waits > best_waits || (waits == best_waits && safety > best_safety)
                    }
                    None => true,
                };
                if is_better {
                    best = Some((tile, waits, safety));
                }
            }
        }

        best.map(|(tile, _, _)| {
            if self.state.my_drawn == Some(tile) {
                None
            } else {
                Some(tile)
            }
        })
    }

    /// Considers extracting a North tile (three-player with pei dora only).
    ///
    /// A North is almost always extracted: each is a guaranteed han plus a
    /// replacement draw. Exception: a hand chasing Thirteen Orphans (best
    /// form, within 3 shanten, and with enough kinds under
    /// [`HeuristicGroup::TenOrphanKinds`]) keeps its Norths. Under riichi
    /// only a drawn North may be extracted.
    fn consider_pei(&self) -> Option<ClientAction> {
        if !(self.state.three_player && self.state.nuki_dora) {
            return None;
        }

        // With the live wall empty (post-haitei) no replacement draw
        // exists, so the server rejects pei - and a rejected CPU is never
        // re-consulted, stalling the hand (#296).
        if self.state.remaining_tiles == 0 {
            return None;
        }

        let drawn_is_north = self.state.my_drawn.is_some_and(|t| t.get() == Tile::Z4);

        if self.state.is_riichi {
            return drawn_is_north.then_some(ClientAction::Pei);
        }

        let hand_has_north = self.state.my_hand.iter().any(|t| t.get() == Tile::Z4);
        if !drawn_is_north && !hand_has_north {
            return None;
        }

        // Keep Norths for a Thirteen Orphans chase (closed hands only).
        let melds = self.state.my_melds_for_analysis();
        if melds.is_empty() {
            let hand = Hand::new_with_melds(self.state.my_hand.clone(), melds, self.state.my_drawn);
            let overall = calc_shanten_number(&hand);
            let kokushi = calc_shanten_number_by_form(&hand, Form::ThirteenOrphans);
            if kokushi <= overall
                && kokushi.as_i32() <= 3
                && !heuristics::too_few_orphans(&self.state, &self.config)
            {
                return None;
            }
        }

        Some(ClientAction::Pei)
    }

    /// Considers a concealed kan.
    fn consider_ankan(&self) -> Option<ClientAction> {
        if self.state.remaining_tiles == 0 {
            return None;
        }

        let mut all_tiles = self.state.my_hand.clone();
        if let Some(drawn) = self.state.my_drawn {
            all_tiles.push(drawn);
        }

        let mut counts = [0u8; 34];
        for tile in &all_tiles {
            counts[tile.get() as usize] += 1;
        }

        let ctx = heuristics::CallContext {
            state: &self.state,
            config: &self.config,
        };

        for (tile_type, &count) in counts.iter().enumerate() {
            if count == 4 {
                // Heuristics (normal and up) veto kans that break the hand
                // or follow an opponent's riichi.
                if heuristics::judge_ankan(&ctx, tile_type as u32)
                    == heuristics::CallJudgement::Forbid
                {
                    continue;
                }

                // Legacy behaviour with heuristics off: only Strong checks
                // that the kan preserves tenpai.
                if !self.config.uses(HeuristicGroup::KanControl)
                    && self.config.level == CpuLevel::Strong
                {
                    let remaining: Vec<Tile> = all_tiles
                        .iter()
                        .filter(|t| t.get() != tile_type as u32)
                        .copied()
                        .collect();
                    // Post-kan shape: existing melds plus the new quad
                    // (stored as three tiles for analysis).
                    let mut melds = self.state.my_melds_for_analysis();
                    melds.push(Meld {
                        tiles: vec![Tile::new(tile_type as u32); 3],
                        category: MeldType::Kan,
                        from: MeldFrom::Myself,
                        called_tile: None,
                    });
                    let hand = Hand::new_with_melds(remaining, melds, None);
                    if !calc_shanten_number(&hand).is_ready_or_won() {
                        continue; // The kan would break tenpai.
                    }
                }

                return Some(ClientAction::Kan {
                    tile_index: tile_type,
                });
            }
        }

        None
    }

    /// Push or fold decision.
    fn should_attack(&self) -> bool {
        let params = &self.config.params;

        let mut all_tiles = self.state.my_hand.clone();
        if let Some(drawn) = self.state.my_drawn {
            all_tiles.push(drawn);
        }
        let hand = Hand::new_with_melds(all_tiles, self.state.my_melds_for_analysis(), None);
        let shanten = calc_shanten_number(&hand);

        // Threats: riichi players, plus (with heuristics) opponents with
        // three or more melds, who are very likely tenpai (#180).
        let riichi_count = self.state.player_riichi.iter().filter(|&&r| r).count();
        let my_idx = CpuGameState::wind_to_index(self.state.my_seat_wind);
        let melded_threats = (0..4)
            .filter(|&i| {
                i != my_idx && !self.state.player_riichi[i] && self.state.player_melds[i].len() >= 3
            })
            .count();
        let threat_count = if melded_threats > 0 && self.config.applies(HeuristicGroup::ThreatMelds)
        {
            riichi_count + melded_threats
        } else {
            riichi_count
        };

        // Fold far-from-tenpai hands late in the round (#183, weak and
        // up): with few draws left, a 2+ shanten hand never pushes,
        // regardless of threats or value.
        if self.state.remaining_tiles <= super::defense::LATE_HAND_TILES
            && shanten >= 2
            && self.config.applies(HeuristicGroup::EndgameFold)
        {
            return false;
        }

        // Push/fold heuristics (#178, normal and up): push good-shape,
        // high-value, or dealer tenpai; fold bad-shape cheap tenpai.
        let ctx = heuristics::CallContext {
            state: &self.state,
            config: &self.config,
        };
        match heuristics::judge_push(&ctx, threat_count) {
            heuristics::PushJudgement::Push => return true,
            heuristics::PushJudgement::Fold => return false,
            heuristics::PushJudgement::Neutral => {}
        }

        if shanten.is_ready_or_won() {
            return true;
        }

        // Levels without defense always push - except that heuristics
        // give even the weak level a fold decision (#173).
        if !self.config.level.uses_defense() && !self.config.heuristics_enabled {
            return true;
        }

        // #425: two or more steps from tenpai against a threat, fold
        // whatever the personality. judge_push has already pushed the
        // valuable hands (#178, #189).
        if threat_count >= 1 && shanten >= 2 && self.config.applies(HeuristicGroup::PushFold) {
            return false;
        }

        if threat_count >= 2 && shanten >= 2 {
            return params.retreat_threshold < 0.3;
        }

        if threat_count >= 1 && shanten >= 2 {
            return params.retreat_threshold < 0.5;
        }

        // The same play as #183, so it stops when that group is switched
        // off (#410).
        if self.state.remaining_tiles < 15
            && shanten >= 2
            && self.config.allows_base_play(HeuristicGroup::EndgameFold)
        {
            return params.retreat_threshold < 0.4;
        }

        true
    }

    /// Whether to declare a nine-terminals abortive draw.
    ///
    /// With heuristics, judged by Thirteen Orphans potential
    /// (#158/#159/#160): 10+ orphan kinds always continue; 9 kinds
    /// continue for the HighValue personality or, without
    /// [`HeuristicGroup::TenOrphanKinds`], when far behind; otherwise
    /// declare the draw. Without heuristics only HighValue continues.
    fn decide_nine_terminals(&self) -> ClientAction {
        if self.config.applies(HeuristicGroup::Kokushi) {
            let kinds = heuristics::orphan_kinds(&self.state);
            let continue_kokushi = kinds >= 10
                || (kinds >= 9
                    && (self.config.personality == CpuPersonality::HighValue
                        || (heuristics::is_far_behind(&self.state)
                            && !heuristics::too_few_orphans(&self.state, &self.config))));
            return ClientAction::NineTerminals {
                declare: !continue_kokushi,
            };
        }

        let declare = self.config.personality != CpuPersonality::HighValue;
        ClientAction::NineTerminals { declare }
    }

    fn should_pon(&self) -> bool {
        let called_tile = match self.state.pending_call_tile {
            Some(t) => t,
            None => return false,
        };
        let yakuhai = is_yakuhai(
            called_tile.get(),
            self.state.my_seat_wind,
            self.state.round_wind,
        );

        // #403: a closed style makes no pon; a value-honour style no other.
        match self.config.call_style {
            Some(CallStyle::Closed) => return false,
            Some(CallStyle::ValueHonours) if !yakuhai => return false,
            _ => {}
        }

        let ctx = heuristics::CallContext {
            state: &self.state,
            config: &self.config,
        };

        // #410: a CPU with YakuhaiPon switched off makes no value-honour pon
        // at all, formal-tenpai and base rules below included, so a
        // measurement without the group lacks the play itself.
        if yakuhai && !self.config.allows_base_play(HeuristicGroup::YakuhaiPon) {
            return false;
        }

        // #409: near the exhaustive draw, take a formal tenpai.
        if heuristics::hand_after_pon(&self.state, called_tile)
            .is_some_and(|(hand, melds)| heuristics::is_keishiki_call(&ctx, &hand, &melds))
        {
            return true;
        }

        // Never pon without lowering the shanten (all levels), unless the
        // wider style takes it for more tiles to draw (#403), or a CPU without
        // a set style secures a value honour that is worth it.
        if self.call_reduces_shanten_pon(called_tile)
            || (self.config.call_style == Some(CallStyle::Wider)
                && heuristics::hand_after_pon(&self.state, called_tile)
                    .is_some_and(|(hand, melds)| self.call_widens(&hand, &melds)))
        {
            return self.wants_pon(&ctx, called_tile);
        }
        // The search is costly, so it runs only with the group on.
        yakuhai
            && self.config.call_style.is_none()
            && self.config.uses(HeuristicGroup::WorthwhilePon)
            && heuristics::is_worthwhile_honour_pon(&ctx, called_tile)
            && self.wants_pon(&ctx, called_tile)
            && self.config.applies(HeuristicGroup::WorthwhilePon)
    }

    /// Whether a pon worth considering is allowed and suits the CPU.
    fn wants_pon(&self, ctx: &heuristics::CallContext, called_tile: Tile) -> bool {
        let params = &self.config.params;
        // Heuristics: no yakuless calls, avoid going down to a bare pair,
        // pon value honours early. (Neutral with heuristics off.)
        match heuristics::judge_pon(ctx, called_tile) {
            heuristics::CallJudgement::Forbid => return false,
            heuristics::CallJudgement::Encourage => return true,
            heuristics::CallJudgement::Neutral => {}
        }

        // #403: a set style takes what the restrictions above allow.
        if self.config.call_style.is_some() {
            return true;
        }

        if self.config.level == CpuLevel::Weak {
            return true;
        }

        if params.call_aggressiveness < 0.3 {
            return false;
        }

        let tt = called_tile.get();

        // A value-honour pon secures a yaku, so take it.
        if is_yakuhai(tt, self.state.my_seat_wind, self.state.round_wind) {
            return true;
        }

        if self.config.personality == CpuPersonality::Speedy && is_tanyao_tile(tt) {
            return params.call_aggressiveness >= 0.5;
        }

        // HighValue protects the closed hand, so it declines pons.
        if self.config.personality == CpuPersonality::HighValue {
            return false;
        }

        params.call_aggressiveness >= 0.5
    }

    /// Picks the best chii option, or None to pass.
    fn select_chi_option(&self, options: &[[Tile; 2]]) -> Option<[Tile; 2]> {
        let params = &self.config.params;
        let called_tile = self.state.pending_call_tile?;
        let style = self.config.call_style;
        // #403: closed and value-honour styles make no chi.
        if matches!(style, Some(CallStyle::Closed | CallStyle::ValueHonours)) {
            return None;
        }
        let ctx = heuristics::CallContext {
            state: &self.state,
            config: &self.config,
        };

        // #409: near the exhaustive draw, take a formal tenpai.
        if let Some(&opt) = options.iter().find(|&&opt| {
            heuristics::hand_after_chi(&self.state, called_tile, opt)
                .is_some_and(|(hand, melds)| heuristics::is_keishiki_call(&ctx, &hand, &melds))
        }) {
            return Some(opt);
        }

        if style.is_none() && self.config.personality == CpuPersonality::HighValue {
            return None;
        }

        if style.is_none() && params.call_aggressiveness < 0.4 {
            return None;
        }

        let mut taken = Vec::new();
        for &opt in options {
            let widens = || {
                style == Some(CallStyle::Wider)
                    && heuristics::hand_after_chi(&self.state, called_tile, opt)
                        .is_some_and(|(hand, melds)| self.call_widens(&hand, &melds))
            };
            if self.call_reduces_shanten_chi(called_tile, opt) || widens() {
                // Heuristics: no yakuless calls, avoid a bare pair.
                match heuristics::judge_chi(&ctx, called_tile, opt) {
                    heuristics::CallJudgement::Forbid => continue,
                    heuristics::CallJudgement::Encourage => return Some(opt),
                    heuristics::CallJudgement::Neutral => {}
                }

                if style.is_some()
                    || self.config.personality == CpuPersonality::Speedy
                    || params.call_aggressiveness >= 0.5
                {
                    if !self.config.uses(HeuristicGroup::LiveTileCalls) {
                        return Some(opt);
                    }
                    taken.push(opt);
                }
            }
        }

        // #402: of several chis, take the one that leaves the most tiles
        // to draw; otherwise the first.
        if taken.len() >= 2 && self.config.applies(HeuristicGroup::LiveTileCalls) {
            // Reversed, so that a tie goes to the earlier option.
            return taken.into_iter().rev().max_by_key(|&opt| {
                heuristics::hand_after_chi(&self.state, called_tile, opt)
                    .map_or(0, |(hand, melds)| {
                        heuristics::acceptance_after_call(&self.state, &hand, &melds)
                    })
            });
        }
        taken.first().copied()
    }

    /// Whether a pon would bring the hand closer to tenpai.
    fn call_reduces_shanten_pon(&self, called_tile: Tile) -> bool {
        heuristics::hand_after_pon(&self.state, called_tile)
            .is_some_and(|(hand, melds)| self.call_reduces_shanten(&hand, &melds))
    }

    /// Whether a chii would bring the hand closer to tenpai.
    fn call_reduces_shanten_chi(&self, called_tile: Tile, hand_tiles: [Tile; 2]) -> bool {
        heuristics::hand_after_chi(&self.state, called_tile, hand_tiles)
            .is_some_and(|(hand, melds)| self.call_reduces_shanten(&hand, &melds))
    }

    /// #403: whether a call keeps the distance to tenpai but leaves more
    /// tiles to draw, for [`CallStyle::Wider`].
    fn call_widens(&self, hand_after: &[Tile], melds_after: &[Meld]) -> bool {
        let melds = self.state.my_melds_for_analysis();
        let shanten = |hand: &[Tile], melds: &[Meld]| {
            calc_shanten_number(&Hand::new_with_melds(hand.to_vec(), melds.to_vec(), None))
        };
        let before = shanten(&self.state.my_hand, &melds);
        let after = (0..hand_after.len())
            .map(|i| {
                let mut rest = hand_after.to_vec();
                rest.remove(i);
                shanten(&rest, melds_after)
            })
            .min();
        if after != Some(before) {
            return false;
        }
        let visible = self.state.visible_tile_counts();
        let acceptance = evaluator::count_acceptance(&self.state.my_hand, &melds, &visible, before);
        heuristics::best_acceptance(&self.state, hand_after, melds_after) > acceptance
    }

    /// Compares the shanten before a call with the best one left after the
    /// discard that has to follow it.
    ///
    /// Judging the hand before that discard makes calling the CPU's own
    /// winning tile look like progress: it completes the hand for a moment,
    /// then falls back to tenpai (#424).
    ///
    /// With [`HeuristicGroup::OpenHandYaku`] active, the hand after the call
    /// is measured by the distance to a tenpai that carries a yaku, and so is
    /// the hand before it once it is open (#414). A closed hand can still win
    /// with riichi, so its plain shanten stands. With
    /// [`YakuCallStyle::Broad`], the distance to a Mixed Triple Sequence or
    /// Pure Straight counts as a route to a yaku too (#404).
    fn call_reduces_shanten(&self, hand_after: &[Tile], melds_after: &[Meld]) -> bool {
        let yaku_aware = self.config.applies(HeuristicGroup::OpenHandYaku);
        let broad = self.config.yaku_calls == Some(YakuCallStyle::Broad);
        let shanten = |hand: &[Tile], melds: &[Meld], needs_yaku: bool| {
            if !needs_yaku {
                return calc_shanten_number(&Hand::new_with_melds(
                    hand.to_vec(),
                    melds.to_vec(),
                    None,
                ))
                .as_i32();
            }
            let yaku = yaku_route::yaku_aware_shanten(hand, melds, &self.state);
            if broad
                && let Some(straight) = heuristics::straight_route_shanten(&self.state, hand, melds)
            {
                return yaku.min(straight);
            }
            yaku
        };

        let melds = self.state.my_melds_for_analysis();
        let open = melds.iter().any(|m| m.from != MeldFrom::Myself);
        let before = shanten(&self.state.my_hand, &melds, yaku_aware && open);

        let forbidden = melds_after
            .last()
            .map(Meld::forbidden_swap_tiles)
            .unwrap_or_default();
        (0..hand_after.len())
            .filter(|&i| !forbidden.contains(&hand_after[i].get()))
            .any(|i| {
                let mut rest = hand_after.to_vec();
                rest.remove(i);
                shanten(&rest, melds_after, yaku_aware) < before
            })
    }
}

/// Whether the tile kind is a value honour (yakuhai).
pub(crate) fn is_yakuhai(
    tile_type: u32,
    seat_wind: mahjong_core::tile::Wind,
    round_wind: mahjong_core::tile::Wind,
) -> bool {
    use mahjong_core::tile::Tile as T;
    // Dragons, round wind, or seat wind; Wind discriminants equal the
    // corresponding tile kinds.
    matches!(tile_type, T::Z5..=T::Z7)
        || tile_type == round_wind as u32
        || tile_type == seat_wind as u32
}

/// Whether the tile kind is an inside tile (2-8), usable for tanyao.
fn is_tanyao_tile(tile_type: u32) -> bool {
    if tile_type >= 27 {
        return false;
    }
    let num = tile_type % 9;
    (1..=7).contains(&num)
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
