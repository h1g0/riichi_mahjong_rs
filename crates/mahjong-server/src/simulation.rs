//! Automated CPU-vs-CPU simulations.
//!
//! Seats four CPUs at a table, runs many games, and aggregates win rates,
//! deal-in rates, etc. Used as a regression check for the CPU heuristics
//! work (issue #142).
//!
//! - Walls are derived deterministically from the base seed, so the same
//!   seed always yields the same results and aggregates can be compared
//!   directly across branches.
//! - CPU configs rotate seats between games to cancel out seat advantage;
//!   stats are aggregated per config, not per seat.
//! - Mixing in a `CpuConfig::without_heuristics()` CPU enables A/B
//!   comparison of the heuristics at the same table, and a
//!   `CpuConfig::without_group()` CPU measures a single heuristic group.
//! - [`count_decision_changes`] replays every decision with each heuristic
//!   group switched off, to see how often a group actually decides anything.
//! - [`compare_decisions`] hands every event and every decision to a callback,
//!   next to what other CPU configs would have done, so that something outside
//!   this crate can judge the difference.
//!
//! Example:
//! ```sh
//! cargo run -p mahjong-server --release --example cpu_simulation -- 100 42
//! ```

use std::fmt;

use mahjong_core::hand_info::hand_analyzer::calc_shanten_number;

use crate::cpu::aim::Aim;
use crate::cpu::client::{
    CpuClient, CpuConfig, CpuLevel, CpuPersonality, group_bit, take_applied_groups,
};
use crate::cpu::heuristics::HeuristicGroup;
use crate::protocol::{ClientAction, ServerEvent};
use crate::round::{RoundResult, TurnPhase};
use crate::table::{self, GameSettings, Table};

/// Step budget per hand; exceeding it is treated as a stall.
const MAX_STEPS_PER_ROUND: usize = 5000;

/// Simulation configuration.
#[derive(Debug, Clone)]
pub struct SimulationConfig {
    /// Number of games to run
    pub games: usize,
    /// Base seed, combined with game/hand numbers to derive wall seeds
    pub base_seed: u64,
    /// The four competing CPU configs
    pub cpu_configs: [CpuConfig; 4],
    /// Game settings (length, starting scores, ...)
    pub game_settings: GameSettings,
}

impl Default for SimulationConfig {
    fn default() -> Self {
        SimulationConfig {
            games: 100,
            base_seed: 42,
            cpu_configs: default_simulation_configs(),
            game_settings: GameSettings::default(),
        }
    }
}

/// Default match-up: weak/normal/strong to gauge level differences, plus
/// a heuristics-disabled strong CPU for before/after comparison.
pub fn default_simulation_configs() -> [CpuConfig; 4] {
    [
        CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced),
        CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced),
        CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced),
        CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced).without_heuristics(),
    ]
}

/// Aggregated stats for one CPU config.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CpuStats {
    /// Config label (level/personality/heuristics)
    pub label: String,
    /// Wins by tsumo
    pub tsumo_wins: u32,
    /// Wins by ron
    pub ron_wins: u32,
    /// Deal-ins
    pub deal_ins: u32,
    /// Riichi declarations
    pub riichi_count: u32,
    /// Melds called (pon/chii/kan, summed across hands)
    pub meld_count: u32,
    /// Times tenpai at an exhaustive draw
    pub tenpai_at_draw: u32,
    /// Finishes per placement ([1st, 2nd, 3rd, 4th])
    pub placements: [u32; 4],
    /// Sum of final scores, for averaging
    pub total_final_score: i64,
    /// Points gained on tsumo and ron wins, honba and riichi deposits
    /// included
    pub win_points: i64,
    /// Points lost on deal-ins (zero or negative)
    pub deal_in_points: i64,
}

impl CpuStats {
    /// Total wins.
    pub fn total_wins(&self) -> u32 {
        self.tsumo_wins + self.ron_wins
    }

    /// Average placement.
    pub fn average_placement(&self, games: u32) -> f64 {
        if games == 0 {
            return 0.0;
        }
        let weighted: u32 = self
            .placements
            .iter()
            .enumerate()
            .map(|(rank, &count)| (rank as u32 + 1) * count)
            .sum();
        weighted as f64 / games as f64
    }
}

/// Aggregated stats for the whole simulation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulationStats {
    /// Per-config stats, in `SimulationConfig::cpu_configs` order
    pub per_cpu: [CpuStats; 4],
    /// Games played
    pub games: u32,
    /// Hands played
    pub rounds: u32,
    /// Exhaustive draws
    pub exhaustive_draws: u32,
    /// Abortive draws
    pub special_draws: u32,
}

impl fmt::Display for SimulationStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "games: {}, rounds: {}, exhaustive draws: {}, special draws: {}",
            self.games, self.rounds, self.exhaustive_draws, self.special_draws
        )?;
        writeln!(
            f,
            "{:<32} {:>6} {:>6} {:>6} {:>6} {:>6} {:>8} {:>8} {:>10}",
            "cpu",
            "win%",
            "deal%",
            "riichi",
            "melds",
            "tenpai",
            "avg rank",
            "rank dist",
            "avg score"
        )?;
        for stats in &self.per_cpu {
            let rounds = self.rounds.max(1) as f64;
            writeln!(
                f,
                "{:<32} {:>5.1}% {:>5.1}% {:>6} {:>6} {:>6} {:>8.2} {:>2}-{}-{}-{} {:>10.0}",
                stats.label,
                stats.total_wins() as f64 / rounds * 100.0,
                stats.deal_ins as f64 / rounds * 100.0,
                stats.riichi_count,
                stats.meld_count,
                stats.tenpai_at_draw,
                stats.average_placement(self.games),
                stats.placements[0],
                stats.placements[1],
                stats.placements[2],
                stats.placements[3],
                if self.games > 0 {
                    stats.total_final_score as f64 / self.games as f64
                } else {
                    0.0
                },
            )?;
        }
        Ok(())
    }
}

/// Builds the label for a CPU config.
fn config_label(config: &CpuConfig) -> String {
    let mut label = format!("{:?}/{:?}", config.level, config.personality);
    if !config.heuristics_enabled {
        label.push_str(" (no heuristics)");
    }
    label
}

/// Derives a wall seed from the base seed, game number, and hand serial.
///
/// Folding the game number into the base seed keeps this on the same
/// derivation as [`table::derive_wall_seed`], so simulation walls match
/// what a seeded [`Table`] produces for the same inputs.
fn derive_wall_seed(base_seed: u64, game: u64, round_serial: u64) -> u64 {
    table::derive_wall_seed(
        base_seed ^ game.wrapping_mul(0x9E37_79B9_7F4A_7C15),
        round_serial,
    )
}

/// Runs the simulation.
pub fn run_simulation(config: &SimulationConfig) -> Result<SimulationStats, String> {
    run_games(config, &mut ())
}

/// How often each heuristic group has a say in a CPU decision, and how
/// often switching it off changes that decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionChanges {
    /// Events the CPUs answered with an action
    pub decisions: u64,
    /// Per group, in the order requested, how many of those actions the CPU
    /// would not have taken with the group switched off
    pub changed: Vec<u64>,
    /// Per group, in the order requested, in how many of those decisions
    /// the group's own condition held (#410). A group that applies often
    /// but rarely changes anything overlaps other logic; one that never
    /// applies had no chance.
    pub applied: Vec<u64>,
}

/// Plays the simulation and, at every CPU decision, also asks a copy of
/// that CPU with one group switched off what it would do.
///
/// The game itself follows the real CPUs, so the copies never influence
/// it: the counts say how often a group decides something, not what it is
/// worth. A group already off in a CPU's config never changes anything.
/// The real CPU's decision also records which groups had a say (see
/// [`CpuConfig::applies`]).
pub fn count_decision_changes(
    config: &SimulationConfig,
    groups: &[HeuristicGroup],
) -> Result<DecisionChanges, String> {
    let mut probe = DecisionProbe {
        groups,
        alternatives: Vec::with_capacity(groups.len()),
        changes: DecisionChanges {
            decisions: 0,
            changed: vec![0; groups.len()],
            applied: vec![0; groups.len()],
        },
    };
    run_games(config, &mut probe)?;
    Ok(probe.changes)
}

/// One event a CPU handled during [`compare_decisions`].
#[derive(Debug, Clone, Copy)]
pub struct ComparedEvent<'a> {
    /// Seat of the CPU that received the event, fixed for the game
    pub seat: usize,
    /// The event as that seat saw it
    pub event: &'a ServerEvent,
    /// What the CPU answered, which is what the game follows
    pub action: Option<&'a ClientAction>,
    /// What each variant would have answered, in the order requested
    pub alternatives: &'a [Option<ClientAction>],
}

/// Plays the simulation and shows `visit` every event each CPU handles,
/// with the CPU's answer and the answer each of `variants` would have given
/// in its place.
///
/// As in [`count_decision_changes`], the game follows the real CPUs only. A
/// variant starts every decision from the real CPU's knowledge, so a
/// difference is always about that one decision. Only its aim (#401) is its
/// own, carried through the hand: it is a choice the variant made earlier,
/// not something it saw.
pub fn compare_decisions(
    config: &SimulationConfig,
    variants: &[CpuConfig],
    visit: &mut impl FnMut(ComparedEvent<'_>),
) -> Result<SimulationStats, String> {
    let mut observer = DecisionComparison {
        variants,
        aims: vec![[None; 4]; variants.len()],
        alternatives: Vec::with_capacity(variants.len()),
        visit,
    };
    run_games(config, &mut observer)
}

/// Observer behind [`compare_decisions`].
struct DecisionComparison<'a, F> {
    variants: &'a [CpuConfig],
    /// What each variant aims for at each seat. The real CPU's state cannot
    /// supply it: with YakuAim off it has none, and the variant would choose
    /// a starting aim again on every draw (#460). A new hand's first event
    /// clears it, as in any CPU.
    aims: Vec<[Option<Aim>; 4]>,
    /// What each variant answered the current event with
    alternatives: Vec<Option<ClientAction>>,
    visit: &'a mut F,
}

impl<F: FnMut(ComparedEvent<'_>)> EventObserver for DecisionComparison<'_, F> {
    fn before(&mut self, cpu: &CpuClient, event: &ServerEvent) {
        self.alternatives.clear();
        for (variant, aims) in self.variants.iter().zip(&mut self.aims) {
            let aim = &mut aims[cpu.state.my_seat];
            let mut copy = CpuClient {
                config: variant.clone(),
                state: cpu.state.clone(),
            };
            copy.state.aim = *aim;
            self.alternatives.push(copy.handle_event(event));
            *aim = copy.state.aim;
        }
    }

    fn after(&mut self, seat: usize, event: &ServerEvent, action: Option<&ClientAction>) {
        (self.visit)(ComparedEvent {
            seat,
            event,
            action,
            alternatives: &self.alternatives,
        });
    }
}

/// Watches each event a CPU handles during a simulated game.
trait EventObserver {
    /// Called before `cpu` handles `event`.
    fn before(&mut self, cpu: &CpuClient, event: &ServerEvent);
    /// Called with the action the CPU at `seat` answered `event` with.
    fn after(&mut self, seat: usize, event: &ServerEvent, action: Option<&ClientAction>);
}

/// Plain simulations watch nothing.
impl EventObserver for () {
    fn before(&mut self, _: &CpuClient, _: &ServerEvent) {}
    fn after(&mut self, _: usize, _: &ServerEvent, _: Option<&ClientAction>) {}
}

/// Observer behind [`count_decision_changes`].
struct DecisionProbe<'a> {
    groups: &'a [HeuristicGroup],
    /// What each group-less copy answered the current event with
    alternatives: Vec<Option<ClientAction>>,
    changes: DecisionChanges,
}

impl EventObserver for DecisionProbe<'_> {
    fn before(&mut self, cpu: &CpuClient, event: &ServerEvent) {
        self.alternatives.clear();
        for &group in self.groups {
            let mut copy = CpuClient {
                config: cpu.config.clone().without_group(group),
                state: cpu.state.clone(),
            };
            self.alternatives.push(copy.handle_event(event));
        }
        // Only the real CPU's own decision counts.
        take_applied_groups();
    }

    fn after(&mut self, _: usize, _: &ServerEvent, action: Option<&ClientAction>) {
        let applied_groups = take_applied_groups();
        let Some(action) = action else {
            return;
        };
        self.changes.decisions += 1;
        for (changed, alternative) in self.changes.changed.iter_mut().zip(&self.alternatives) {
            if alternative.as_ref() != Some(action) {
                *changed += 1;
            }
        }
        for (applied, &group) in self.changes.applied.iter_mut().zip(self.groups) {
            if applied_groups & group_bit(group) != 0 {
                *applied += 1;
            }
        }
    }
}

/// Plays every game of `config`, showing each CPU event to `observer`.
fn run_games<O: EventObserver>(
    config: &SimulationConfig,
    observer: &mut O,
) -> Result<SimulationStats, String> {
    let mut stats = SimulationStats {
        per_cpu: std::array::from_fn(|i| CpuStats {
            label: config_label(&config.cpu_configs[i]),
            ..CpuStats::default()
        }),
        games: 0,
        rounds: 0,
        exhaustive_draws: 0,
        special_draws: 0,
    };

    let player_count = config.game_settings.rules.player_count();

    for game in 0..config.games {
        // Seat rotation: in game g, config c sits at seat (c + g) % n.
        // In three-player games dummy seat 3 keeps config 3; it receives
        // no events, so it never actually acts.
        let config_for_seat: [usize; 4] = std::array::from_fn(|seat| {
            if seat < player_count {
                (seat + player_count - game % player_count) % player_count
            } else {
                seat
            }
        });

        let mut cpus: [CpuClient; 4] = std::array::from_fn(|seat| {
            CpuClient::new_with_rules(
                config.cpu_configs[config_for_seat[seat]].clone(),
                &config.game_settings.rules,
                seat,
            )
        });

        let mut table = Table::new(config.game_settings.clone());
        let mut round_serial = 0u64;

        while !table.is_game_over {
            let seed = derive_wall_seed(config.base_seed, game as u64, round_serial);
            round_serial += 1;

            table.start_round_with_seed(seed);
            play_round(&mut table, &mut cpus, observer)
                .map_err(|e| format!("game {game}, round {round_serial}: {e}"))?;

            collect_round_stats(&table, &config_for_seat, &mut stats)?;
            stats.rounds += 1;

            table.finish_round();
        }

        // Placements; ties go to the seat closer to the starting dealer.
        let mut order: Vec<usize> = (0..player_count).collect();
        order.sort_by_key(|&seat| (std::cmp::Reverse(table.scores[seat]), seat));
        for (rank, &seat) in order.iter().enumerate() {
            let cpu_stats = &mut stats.per_cpu[config_for_seat[seat]];
            cpu_stats.placements[rank] += 1;
            cpu_stats.total_final_score += table.scores[seat] as i64;
        }
        stats.games += 1;
    }

    Ok(stats)
}

/// Plays one hand to completion.
fn play_round<O: EventObserver>(
    table: &mut Table,
    cpus: &mut [CpuClient; 4],
    observer: &mut O,
) -> Result<(), String> {
    // Recent rejected actions, kept for stall diagnostics.
    let mut rejected_log: Vec<String> = Vec::new();

    process_events(table, cpus, &mut rejected_log, observer);

    for _ in 0..MAX_STEPS_PER_ROUND {
        let phase = {
            let round = table
                .current_round()
                .ok_or_else(|| "round disappeared during play".to_string())?;
            if round.is_over() {
                return Ok(());
            }
            round.phase.clone()
        };

        if phase == TurnPhase::Draw {
            table
                .current_round_mut()
                .ok_or_else(|| "round disappeared during draw".to_string())?
                .do_draw();
        }

        process_events(table, cpus, &mut rejected_log, observer);
    }

    let detail = table
        .current_round()
        .map(|r| {
            let cp = r.current_player;
            let player = &r.players[cp];
            format!(
                "phase={:?} current_player={cp} hand={:?} drawn={:?} melds={} is_riichi={}",
                r.phase,
                player.hand.tiles(),
                player.hand.drawn(),
                player.hand.melds().len(),
                player.is_riichi,
            )
        })
        .unwrap_or_else(|| "round missing".to_string());
    Err(format!(
        "round did not finish within {MAX_STEPS_PER_ROUND} steps (stalled: {detail}; recent rejected actions: {rejected_log:?})"
    ))
}

/// Delivers events to the CPUs and feeds their actions back to the server.
///
/// Actions can generate further events, so this loops until the queue is
/// empty. Rejected actions go into `rejected_log` for diagnostics only:
/// rejections can be legitimate (e.g. losing a call race), so they are
/// not errors.
fn process_events<O: EventObserver>(
    table: &mut Table,
    cpus: &mut [CpuClient; 4],
    rejected_log: &mut Vec<String>,
    observer: &mut O,
) {
    loop {
        let events = table.drain_events();
        if events.is_empty() {
            break;
        }

        let mut actions = Vec::new();
        for (player_idx, event) in &events {
            observer.before(&cpus[*player_idx], event);
            let action = cpus[*player_idx].handle_event(event);
            observer.after(*player_idx, event, action.as_ref());
            if let Some(action) = action {
                if let Some((_, queued)) = actions
                    .iter_mut()
                    .find(|(queued_player, _)| queued_player == player_idx)
                {
                    *queued = action;
                } else {
                    actions.push((*player_idx, action));
                }
            }
        }

        if actions.is_empty() {
            break;
        }

        for (player_idx, action) in actions {
            if !table.handle_action(player_idx, action.clone()) {
                if rejected_log.len() >= 8 {
                    rejected_log.remove(0);
                }
                rejected_log.push(format!("player {player_idx}: {action:?}"));
            }
        }
    }
}

/// Collects stats from a finished hand; must run before finish_round.
fn collect_round_stats(
    table: &Table,
    config_for_seat: &[usize; 4],
    stats: &mut SimulationStats,
) -> Result<(), String> {
    let round = table
        .current_round()
        .ok_or_else(|| "round missing during stats collection".to_string())?;

    // The table still holds the scores from the start of the hand.
    let scores = round.get_scores();
    let gained = |seat: usize| i64::from(scores[seat] - table.scores[seat]);

    match &round.result {
        Some(RoundResult::Tsumo { winner, .. }) => {
            let cpu_stats = &mut stats.per_cpu[config_for_seat[*winner]];
            cpu_stats.tsumo_wins += 1;
            cpu_stats.win_points += gained(*winner);
        }
        Some(RoundResult::Ron { winners, loser, .. }) => {
            for winner in winners {
                let cpu_stats = &mut stats.per_cpu[config_for_seat[*winner]];
                cpu_stats.ron_wins += 1;
                cpu_stats.win_points += gained(*winner);
            }
            let cpu_stats = &mut stats.per_cpu[config_for_seat[*loser]];
            cpu_stats.deal_ins += 1;
            cpu_stats.deal_in_points += gained(*loser);
        }
        Some(RoundResult::NagashiMangan { winners }) => {
            for winner in winners {
                stats.per_cpu[config_for_seat[*winner]].tsumo_wins += 1;
            }
        }
        Some(RoundResult::ExhaustiveDraw { .. }) => {
            stats.exhaustive_draws += 1;
            for (seat, player) in round.players.iter().enumerate().take(round.player_count) {
                if calc_shanten_number(&player.hand).is_ready_or_won() {
                    stats.per_cpu[config_for_seat[seat]].tenpai_at_draw += 1;
                }
            }
        }
        Some(RoundResult::SpecialDraw) => {
            stats.special_draws += 1;
        }
        None => {
            return Err("round over without result".to_string());
        }
    }

    for (seat, player) in round.players.iter().enumerate().take(round.player_count) {
        let cpu_stats = &mut stats.per_cpu[config_for_seat[seat]];
        if player.is_riichi {
            cpu_stats.riichi_count += 1;
        }
        cpu_stats.meld_count += player.hand.melds().len() as u32;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fast smoke-test config: weak CPUs skip tile-acceptance analysis.
    fn fast_config(games: usize, base_seed: u64) -> SimulationConfig {
        SimulationConfig {
            games,
            base_seed,
            cpu_configs: [
                CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced),
                CpuConfig::new(CpuLevel::Weak, CpuPersonality::Speedy),
                CpuConfig::new(CpuLevel::Weak, CpuPersonality::HighValue),
                CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced).without_heuristics(),
            ],
            game_settings: GameSettings::default(),
        }
    }

    /// Fast smoke-test config for three-player games.
    fn fast_sanma_config(games: usize, base_seed: u64) -> SimulationConfig {
        SimulationConfig {
            game_settings: GameSettings::sanma_default(),
            ..fast_config(games, base_seed)
        }
    }

    #[test]
    fn test_win_and_deal_in_points_follow_their_counts() {
        let stats = run_simulation(&fast_config(2, 42)).expect("simulation should complete");
        for cpu in &stats.per_cpu {
            assert!(cpu.win_points >= 0, "{}: negative win points", cpu.label);
            if cpu.total_wins() == 0 {
                assert_eq!(cpu.win_points, 0, "{}: points without a win", cpu.label);
            }
            if cpu.deal_ins == 0 {
                assert_eq!(
                    cpu.deal_in_points, 0,
                    "{}: loss without a deal-in",
                    cpu.label
                );
            } else {
                assert!(
                    cpu.deal_in_points < 0,
                    "{}: a deal-in cost nothing",
                    cpu.label
                );
            }
        }
    }

    #[test]
    fn test_decision_changes_count_groups_that_decide_something() {
        let config = fast_config(1, 11);
        let changes =
            count_decision_changes(&config, HeuristicGroup::ALL).expect("probe should complete");
        assert!(changes.decisions > 0);
        assert_eq!(changes.changed.len(), HeuristicGroup::ALL.len());
        assert!(changes.changed.iter().all(|&c| c <= changes.decisions));
        assert!(
            changes.changed.iter().any(|&c| c > 0),
            "weak CPUs with heuristics should change at least one decision"
        );
        // #410: the groups that had a say are counted too.
        assert_eq!(changes.applied.len(), HeuristicGroup::ALL.len());
        assert!(changes.applied.iter().all(|&a| a <= changes.decisions));
        assert!(
            changes
                .applied
                .iter()
                .zip(&changes.changed)
                .any(|(&applied, &changed)| applied > changed),
            "some group should have a say without changing the decision"
        );
        assert_eq!(
            count_decision_changes(&config, HeuristicGroup::ALL).expect("probe should complete"),
            changes,
            "decision changes differ for the same seed"
        );
    }

    #[test]
    fn test_decision_changes_are_zero_without_heuristics() {
        // A group that is already off cannot change a decision.
        let config = SimulationConfig {
            cpu_configs: std::array::from_fn(|_| {
                CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced).without_heuristics()
            }),
            ..fast_config(1, 11)
        };
        let changes =
            count_decision_changes(&config, HeuristicGroup::ALL).expect("probe should complete");
        assert!(changes.decisions > 0);
        assert_eq!(changes.changed, vec![0; HeuristicGroup::ALL.len()]);
        // Nor does it have a say (#410).
        assert_eq!(changes.applied, vec![0; HeuristicGroup::ALL.len()]);
    }

    #[test]
    fn test_compared_decisions_agree_with_the_counts_and_leave_the_game_alone() {
        let config = fast_config(1, 11);
        let group = HeuristicGroup::ALL
            .iter()
            .copied()
            .zip(
                count_decision_changes(&config, HeuristicGroup::ALL)
                    .expect("probe should complete")
                    .changed,
            )
            .max_by_key(|&(_, changed)| changed)
            .expect("there are groups");
        // Seats differ in personality, so each needs its own variant.
        let variants: Vec<CpuConfig> = config
            .cpu_configs
            .iter()
            .map(|cpu| cpu.clone().without_group(group.0))
            .collect();

        let mut changed = 0;
        let stats = compare_decisions(&config, &variants, &mut |compared| {
            // Game 0 does not rotate, so config and seat numbers agree.
            if compared.action.is_some()
                && compared.alternatives[compared.seat].as_ref() != compared.action
            {
                changed += 1;
            }
        })
        .expect("comparison should complete");

        assert!(changed > 0);
        assert_eq!(changed, group.1);
        assert_eq!(
            stats,
            run_simulation(&config).expect("simulation should complete"),
            "asking the variants changed the game"
        );
    }

    #[test]
    fn test_compared_variants_keep_their_own_aim_through_the_hand() {
        // #460 (PR #462 review): every copy took the real CPU's aim, which
        // is none by default, so a variant with YakuAim chose a starting aim
        // again on every draw and had none when offered a call. It must
        // answer as a client that sees the same events from the start.
        let base = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
        let variants = [
            base.clone().with_group(HeuristicGroup::YakuAim),
            base.clone().with_group(HeuristicGroup::FormAim),
        ];
        let config = SimulationConfig {
            games: 1,
            // A game in which each aim changes some answers.
            base_seed: 8,
            cpu_configs: std::array::from_fn(|_| base.clone()),
            game_settings: GameSettings::default(),
        };
        let mut persistent: Vec<[CpuClient; 4]> = variants
            .iter()
            .map(|variant| {
                std::array::from_fn(|seat| {
                    CpuClient::new_with_rules(variant.clone(), &config.game_settings.rules, seat)
                })
            })
            .collect();

        let mut changed = 0;
        compare_decisions(&config, &variants, &mut |compared| {
            for (clients, answer) in persistent.iter_mut().zip(compared.alternatives) {
                let expected = clients[compared.seat].handle_event(compared.event);
                assert_eq!(*answer, expected, "seat {}", compared.seat);
                changed += usize::from(answer.as_ref() != compared.action);
            }
        })
        .expect("comparison should complete");
        assert!(changed > 0, "an aim never mattered");
    }

    #[test]
    fn test_sanma_simulation_completes_and_is_consistent() {
        let stats =
            run_simulation(&fast_sanma_config(2, 42)).expect("sanma simulation should complete");

        assert_eq!(stats.games, 2);
        assert!(
            stats.rounds >= 3 * 2,
            "three-player East-only games should have at least three hands"
        );

        // Three players means placements 1-3 only; the dummy seat
        // (config 3) must never place.
        for rank in 0..3 {
            let total: u32 = stats.per_cpu.iter().map(|c| c.placements[rank]).sum();
            assert_eq!(
                total,
                stats.games,
                "total finishes at rank {} do not match the game count",
                rank + 1
            );
        }
        let fourth_total: u32 = stats.per_cpu.iter().map(|c| c.placements[3]).sum();
        assert_eq!(
            fourth_total, 0,
            "a fourth-place finish occurred in a three-player game"
        );
        assert_eq!(
            stats.per_cpu[3].placements, [0; 4],
            "the dummy seat was included in the statistics"
        );

        // Total final scores cannot exceed games x starting score x 3
        // (riichi deposits can only leak out).
        let total_score: i64 = stats.per_cpu.iter().map(|c| c.total_final_score).sum();
        assert!(total_score <= stats.games as i64 * 35000 * 3);
    }

    #[test]
    fn test_sanma_simulation_is_deterministic_with_same_seed() {
        let first = run_simulation(&fast_sanma_config(1, 7)).expect("first run should complete");
        let second = run_simulation(&fast_sanma_config(1, 7)).expect("second run should complete");
        assert_eq!(
            first, second,
            "three-player results differ for the same seed"
        );
    }

    #[test]
    fn test_simulation_completes_and_is_consistent() {
        let stats = run_simulation(&fast_config(1, 42)).expect("simulation should complete");

        assert_eq!(stats.games, 1);
        assert!(
            stats.rounds >= 4,
            "East-only games should have at least four hands"
        );

        for rank in 0..4 {
            let total: u32 = stats.per_cpu.iter().map(|c| c.placements[rank]).sum();
            assert_eq!(
                total,
                stats.games,
                "total finishes at rank {} do not match the game count",
                rank + 1
            );
        }

        // Total final scores cannot exceed games x starting score x 4
        // (riichi deposits can only leak out).
        let total_score: i64 = stats.per_cpu.iter().map(|c| c.total_final_score).sum();
        assert!(total_score <= stats.games as i64 * 25000 * 4);
    }

    #[test]
    fn test_simulation_is_deterministic_with_same_seed() {
        let first = run_simulation(&fast_config(2, 7)).expect("first run should complete");
        let second = run_simulation(&fast_config(2, 7)).expect("second run should complete");
        assert_eq!(first, second, "results differ for the same seed");
    }

    #[test]
    fn test_simulation_differs_with_different_seed() {
        // Different seeds change the walls, so something in the stats
        // should differ. A coincidental match would not be a bug, but this
        // backs up the determinism test.
        let a = run_simulation(&fast_config(2, 1)).expect("run a should complete");
        let b = run_simulation(&fast_config(2, 2)).expect("run b should complete");
        assert_ne!(
            a, b,
            "results are identical for different seeds; the seed may have no effect"
        );
    }

    #[test]
    fn test_derive_wall_seed_is_deterministic_and_spread() {
        assert_eq!(derive_wall_seed(42, 0, 0), derive_wall_seed(42, 0, 0));
        // Nearby inputs must still produce distinct seeds.
        assert_ne!(derive_wall_seed(42, 0, 0), derive_wall_seed(42, 0, 1));
        assert_ne!(derive_wall_seed(42, 0, 0), derive_wall_seed(42, 1, 0));
        assert_ne!(derive_wall_seed(42, 0, 0), derive_wall_seed(43, 0, 0));
    }

    #[test]
    fn test_config_label() {
        let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
        assert_eq!(config_label(&config), "Strong/Balanced");
        assert_eq!(
            config_label(&config.without_heuristics()),
            "Strong/Balanced (no heuristics)"
        );
    }

    /// Larger simulation for regression checks.
    ///
    /// Run: `cargo test -p mahjong-server --release -- --ignored simulation_regression --nocapture`
    /// Compare same-seed results before and after a heuristics PR to catch
    /// unintended regressions.
    #[test]
    #[ignore = "slow: run explicitly with --ignored --nocapture for regression checks"]
    fn simulation_regression_metrics() {
        let config = SimulationConfig {
            games: 100,
            ..Default::default()
        };
        let stats = run_simulation(&config).expect("regression simulation should complete");
        println!("{stats}");

        assert_eq!(stats.games, 100);
    }
}
