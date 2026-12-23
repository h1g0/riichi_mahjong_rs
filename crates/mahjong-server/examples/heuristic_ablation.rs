//! Measures what each CPU heuristic group contributes, one group at a time.
//!
//! Usage:
//! ```sh
//! cargo run -p mahjong-server --release --example heuristic_ablation -- <pairs> <seed> <threads> [--hanchan] [--base <groups>] <groups>...
//! ```
//!
//! `<groups>` is a `HeuristicGroup` variant name such as `NoYakuCall`,
//! several joined with `+` (`Mawashi+Keishiki`) to switch them off
//! together, `all` for every heuristic off, or `aa` for a control run with
//! two identical CPUs. For each, the full Strong/Balanced CPU (F) plays CPUs
//! missing those groups (X). Every pair of games uses the same walls twice,
//! seated [F, X, F, X] and then [X, F, X, F], so luck of the draw cancels
//! out. Games are East-only; `--hanchan` plays East-South games (#457).
//!
//! `--base` makes its changes in both CPUs. Where two groups make the same
//! play, switching off one alone shows little; `--base Mawashi Keishiki`
//! measures Keishiki on a CPU that lacks Mawashi (#410).
//!
//! `on=<group>` switches on a group that is off by default
//! (`HeuristicGroup::OFF_BY_DEFAULT`). `--base on=KeepSafeTile KeepSafeTile`
//! measures it like any other group, positive when it helps; switching off
//! a group that is already off is refused.
//!
//! Besides group names, `calls=<style>` sets how a CPU calls, whatever its
//! personality (#403): `closed`, `value` (value-honour pons only), `closer`
//! (every call that brings tenpai closer) or `wider` (also calls that keep
//! the distance but leave more tiles to draw). `calls=closed` plays a CPU
//! that never calls against the full one; `--base calls=value calls=closed`
//! plays two call styles against each other. `yaku=<style>` sets which yaku
//! a call may rely on (#404): `settled` (only a yaku settled at the call),
//! `kuitan` (that, or All Simples with a few terminals left), `prospect`
//! (any prospect, the default) or `broad` (also Mixed Triple Sequence and
//! Pure Straight). `chase=<style>` sets how a closed tenpai with a yaku
//! answers an opponent's riichi (#453): `always` declares a chasing riichi,
//! `damaten` never does, `mangan` declares when riichi makes every wait
//! mangan or better, `not-top` unless in first place alone, `last` only in
//! last place alone, `good-shape` with six or more live waits, and
//! `shape-or-mangan` with either. A tenpai with no yaku but riichi still
//! declares, and one with no live wait or no draw left stays dama.
//!
//! One tab-separated line is printed per group. `d_rank` is X's average
//! placement minus F's, positive when the group helps; `d_score` is X's
//! average final score minus F's; each is followed by its standard error
//! over pairs. Rates are percentages per hand and `meld` is melds per hand.

use std::io::Write;
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use mahjong_server::cpu::client::{
    CallStyle, ChaseRiichiStyle, CpuConfig, CpuLevel, CpuPersonality, YakuCallStyle,
};
use mahjong_server::cpu::heuristics::HeuristicGroup;
use mahjong_server::simulation::{CpuStats, SimulationConfig, SimulationStats, run_simulation};
use mahjong_server::table::{GameLength, GameSettings};

const USAGE: &str = "usage: heuristic_ablation <pairs> <seed> <threads> [--hanchan] [--base <groups>] <groups>...\n\
groups: aa, all, or HeuristicGroup names, on=<HeuristicGroup>,\n\
calls=<closed|value|closer|wider>, yaku=<settled|kuitan|prospect|broad> and\n\
chase=<always|damaten|mangan|not-top|last|good-shape|shape-or-mangan> joined with +";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(pairs), Some(seed), Some(threads)) = (
        args.first().and_then(|a| a.parse::<usize>().ok()),
        args.get(1).and_then(|a| a.parse::<u64>().ok()),
        args.get(2).and_then(|a| a.parse::<usize>().ok()),
    ) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if pairs < 2 || threads == 0 || args.len() < 4 {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }

    let mut full = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let mut names = &args[3..];
    let mut settings = GameSettings::default();
    if names.first().is_some_and(|a| a == "--hanchan") {
        settings.length = GameLength::Hanchan;
        names = &names[1..];
    }
    let mut base = None;
    if names.first().is_some_and(|a| a == "--base") {
        let Some(changes) = names.get(1).and_then(|spec| parse_changes(spec)) else {
            eprintln!("unknown base groups\n{USAGE}");
            return ExitCode::from(2);
        };
        full = apply_changes(full, &changes);
        base = Some(&names[1]);
        names = &names[2..];
    }
    if names.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let mut ablated = Vec::new();
    for name in names {
        match ablated_config(&full, name) {
            Ok(config) => ablated.push((name, config)),
            Err(error) => {
                eprintln!("{error}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    // Fields after the name that describe the run.
    let mut run = base.map(|b| format!("\tbase={b}")).unwrap_or_default();
    if settings.length == GameLength::Hanchan {
        run.push_str("\tlength=hanchan");
    }

    let mut out = std::io::stdout().lock();
    for (name, ablated) in ablated {
        let start = std::time::Instant::now();
        let (results, failures) = play_pairs(&full, &ablated, &settings, pairs, seed, threads);
        let summary = summarize(&results);
        writeln!(
            out,
            "{name}{run}\tpairs={}\tfail={failures}\tsecs={:.0}\t{summary}",
            results.len(),
            start.elapsed().as_secs_f64()
        )
        .and_then(|()| out.flush())
        .expect("stdout should be writable");
    }
    ExitCode::SUCCESS
}

/// The CPU missing `name`, or why there is none.
fn ablated_config(full: &CpuConfig, name: &str) -> Result<CpuConfig, String> {
    match name {
        "aa" => Ok(full.clone()),
        "all" => Ok(full.clone().without_heuristics()),
        _ => {
            let changes = parse_changes(name).ok_or_else(|| format!("unknown group: {name}"))?;
            // Switching off a group that is already off would quietly
            // measure two identical CPUs.
            for change in &changes {
                if let Change::Without(group) = *change
                    && !full.uses(group)
                {
                    return Err(format!(
                        "{group:?} is already off; measure it with --base on={group:?} {group:?}"
                    ));
                }
            }
            Ok(apply_changes(full.clone(), &changes))
        }
    }
}

/// One change to a CPU: a group switched off or on, a call style, or the
/// yaku calls rely on.
enum Change {
    Without(HeuristicGroup),
    With(HeuristicGroup),
    Calls(CallStyle),
    Yaku(YakuCallStyle),
    Chase(ChaseRiichiStyle),
}

/// The changes named in `spec`, joined with `+`, or `None` if any is
/// unknown.
fn parse_changes(spec: &str) -> Option<Vec<Change>> {
    spec.split('+')
        .map(|name| {
            if let Some(style) = name.strip_prefix("calls=") {
                return match style {
                    "closed" => Some(CallStyle::Closed),
                    "value" => Some(CallStyle::ValueHonours),
                    "closer" => Some(CallStyle::Closer),
                    "wider" => Some(CallStyle::Wider),
                    _ => None,
                }
                .map(Change::Calls);
            }
            if let Some(style) = name.strip_prefix("yaku=") {
                return match style {
                    "settled" => Some(YakuCallStyle::Settled),
                    "kuitan" => Some(YakuCallStyle::SettledOrKuitan),
                    "prospect" => Some(YakuCallStyle::Prospect),
                    "broad" => Some(YakuCallStyle::Broad),
                    _ => None,
                }
                .map(Change::Yaku);
            }
            if let Some(style) = name.strip_prefix("chase=") {
                return match style {
                    "always" => Some(ChaseRiichiStyle::Always),
                    "damaten" => Some(ChaseRiichiStyle::Damaten),
                    "mangan" => Some(ChaseRiichiStyle::Mangan),
                    "not-top" => Some(ChaseRiichiStyle::NotTop),
                    "last" => Some(ChaseRiichiStyle::Last),
                    "good-shape" => Some(ChaseRiichiStyle::GoodShape),
                    "shape-or-mangan" => Some(ChaseRiichiStyle::GoodShapeOrMangan),
                    _ => None,
                }
                .map(Change::Chase);
            }
            if let Some(group) = name.strip_prefix("on=") {
                return find_group(group).map(Change::With);
            }
            find_group(name).map(Change::Without)
        })
        .collect()
}

/// The group named `name`.
fn find_group(name: &str) -> Option<HeuristicGroup> {
    HeuristicGroup::ALL
        .iter()
        .copied()
        .find(|group| format!("{group:?}") == name)
}

fn apply_changes(config: CpuConfig, changes: &[Change]) -> CpuConfig {
    changes.iter().fold(config, |config, change| match *change {
        Change::Without(group) => config.without_group(group),
        Change::With(group) => config.with_group(group),
        Change::Calls(style) => config.with_call_style(style),
        Change::Yaku(style) => config.with_yaku_calls(style),
        Change::Chase(style) => config.with_chase_riichi(style),
    })
}

/// SplitMix64, spreading consecutive pair numbers over unrelated walls.
fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Plays `pairs` duplicate pairs on `threads` threads; returns each pair's
/// two games and the number of pairs that failed.
fn play_pairs(
    full: &CpuConfig,
    ablated: &CpuConfig,
    settings: &GameSettings,
    pairs: usize,
    seed: u64,
    threads: usize,
) -> (Vec<[SimulationStats; 2]>, usize) {
    let next = AtomicUsize::new(0);
    let failures = AtomicUsize::new(0);
    let results = Mutex::new(Vec::with_capacity(pairs));
    let game = |cpu_configs: [CpuConfig; 4], base_seed: u64| {
        run_simulation(&SimulationConfig {
            games: 1,
            base_seed,
            cpu_configs,
            game_settings: settings.clone(),
        })
    };
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let pair = next.fetch_add(1, Ordering::Relaxed);
                    if pair >= pairs {
                        break;
                    }
                    let walls = splitmix(seed.wrapping_mul(1_000_003).wrapping_add(pair as u64));
                    let (f, x) = (full.clone(), ablated.clone());
                    let first = game([f.clone(), x.clone(), f.clone(), x.clone()], walls);
                    let second = game([x.clone(), f.clone(), x, f], walls);
                    match (first, second) {
                        (Ok(first), Ok(second)) => results
                            .lock()
                            .expect("no thread panics while holding the lock")
                            .push([first, second]),
                        _ => {
                            failures.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    let results = results
        .into_inner()
        .expect("no thread panics while holding the lock");
    (results, failures.into_inner())
}

/// Totals for one side (F or X) over every seat it played.
#[derive(Default)]
struct Side {
    seats: u64,
    rank_sum: u64,
    tops: u64,
    lasts: u64,
    wins: u64,
    deal_ins: u64,
    riichi: u64,
    melds: u64,
    tenpai: u64,
    win_points: i64,
    deal_in_points: i64,
}

impl Side {
    fn add(&mut self, seat: &CpuStats, rank: u64) {
        self.seats += 1;
        self.rank_sum += rank;
        self.tops += u64::from(rank == 1);
        self.lasts += u64::from(rank == 4);
        self.wins += u64::from(seat.total_wins());
        self.deal_ins += u64::from(seat.deal_ins);
        self.riichi += u64::from(seat.riichi_count);
        self.melds += u64::from(seat.meld_count);
        self.tenpai += u64::from(seat.tenpai_at_draw);
        self.win_points += seat.win_points;
        self.deal_in_points += seat.deal_in_points;
    }
}

/// Placement (1-4) of a seat in a one-game simulation.
fn rank(seat: &CpuStats) -> u64 {
    seat.placements
        .iter()
        .position(|&finishes| finishes == 1)
        .map_or(0, |index| index as u64 + 1)
}

/// Mean and standard error of the mean.
fn mean_and_se(values: &[f64]) -> (f64, f64) {
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0);
    (mean, (variance / n).sqrt())
}

/// The result columns for one group, tab-separated.
fn summarize(results: &[[SimulationStats; 2]]) -> String {
    let mut f = Side::default();
    let mut x = Side::default();
    let mut hands = 0u64;
    let mut d_rank = Vec::with_capacity(results.len());
    let mut d_score = Vec::with_capacity(results.len());
    for games in results {
        let (mut rank_diff, mut score_diff) = (0.0, 0.0);
        for (game, stats) in games.iter().enumerate() {
            hands += u64::from(stats.rounds);
            for (seat, seat_stats) in stats.per_cpu.iter().enumerate() {
                // X sits at the odd seats in the first game, the even ones
                // in the second.
                let is_x = (seat % 2 == 1) == (game == 0);
                let placement = rank(seat_stats);
                let sign = if is_x { 1.0 } else { -1.0 };
                rank_diff += sign * placement as f64;
                score_diff += sign * seat_stats.total_final_score as f64;
                if is_x {
                    x.add(seat_stats, placement);
                } else {
                    f.add(seat_stats, placement);
                }
            }
        }
        // Four seats per side per pair.
        d_rank.push(rank_diff / 4.0);
        d_score.push(score_diff / 4.0);
    }
    let (dr, dr_se) = mean_and_se(&d_rank);
    let (ds, ds_se) = mean_and_se(&d_score);
    // Every seat plays every hand, and each side holds two seats.
    let side_hands = (hands * 2) as f64;
    let pct = |count: u64| count as f64 / side_hands * 100.0;
    let per_seat = |count: u64, side: &Side| count as f64 / side.seats as f64;
    let per_event = |points: i64, events: u64| points as f64 / events.max(1) as f64;
    format!(
        "d_rank={dr:+.4}\tse={dr_se:.4}\td_score={ds:+.0}\tse={ds_se:.0}\t\
         X_rank={:.3}\tF_rank={:.3}\tX_win={:.2}\tF_win={:.2}\tX_deal={:.2}\tF_deal={:.2}\t\
         X_riichi={:.2}\tF_riichi={:.2}\tX_meld={:.3}\tF_meld={:.3}\tX_tenpai={:.2}\tF_tenpai={:.2}\t\
         X_winpts={:.0}\tF_winpts={:.0}\tX_dealpts={:.0}\tF_dealpts={:.0}\t\
         X_top={:.3}\tF_top={:.3}\tX_last={:.3}\tF_last={:.3}",
        per_seat(x.rank_sum, &x),
        per_seat(f.rank_sum, &f),
        pct(x.wins),
        pct(f.wins),
        pct(x.deal_ins),
        pct(f.deal_ins),
        pct(x.riichi),
        pct(f.riichi),
        x.melds as f64 / side_hands,
        f.melds as f64 / side_hands,
        pct(x.tenpai),
        pct(f.tenpai),
        per_event(x.win_points, x.wins),
        per_event(f.win_points, f.wins),
        per_event(x.deal_in_points, x.deal_ins),
        per_event(f.deal_in_points, f.deal_ins),
        per_seat(x.tops, &x),
        per_seat(f.tops, &f),
        per_seat(x.lasts, &x),
        per_seat(f.lasts, &f),
    )
}
