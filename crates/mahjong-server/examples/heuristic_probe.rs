//! Counts how often each CPU heuristic group has a say in a decision, and
//! how often it changes one.
//!
//! Usage:
//! ```sh
//! cargo run -p mahjong-server --release --example heuristic_probe -- <games> <seed> <threads>
//! ```
//!
//! Four full Strong/Balanced CPUs play `<games>` games. At every decision,
//! a copy of the deciding CPU with one group switched off is asked what it
//! would do instead (see `simulation::count_decision_changes`). The first
//! line gives the games and decisions; then one tab-separated line per group
//! gives the changed decisions, per player per game and per thousand, and
//! the decisions in which the group's condition held (`applied`, #410). A
//! group that applies often but changes little overlaps other logic; one
//! that never applies had no chance. Groups that are off by default
//! (`HeuristicGroup::OFF_BY_DEFAULT`) are left out: switching them off
//! changes nothing.

use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use mahjong_server::cpu::client::{CpuConfig, CpuLevel, CpuPersonality};
use mahjong_server::cpu::heuristics::HeuristicGroup;
use mahjong_server::simulation::{SimulationConfig, count_decision_changes};
use mahjong_server::table::GameSettings;

const USAGE: &str = "usage: heuristic_probe <games> <seed> <threads>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(games), Some(seed), Some(threads)) = (
        args.first().and_then(|a| a.parse::<usize>().ok()),
        args.get(1).and_then(|a| a.parse::<u64>().ok()),
        args.get(2).and_then(|a| a.parse::<usize>().ok()),
    ) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if games == 0 || threads == 0 {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }

    let full = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let settings = GameSettings::default();
    let groups: Vec<HeuristicGroup> = HeuristicGroup::ALL
        .iter()
        .copied()
        .filter(|&group| full.uses(group))
        .collect();

    let next = AtomicUsize::new(0);
    let failures = AtomicUsize::new(0);
    // (games played, decisions, changed and applied decisions per group)
    let totals = Mutex::new((
        0u64,
        0u64,
        vec![0u64; groups.len()],
        vec![0u64; groups.len()],
    ));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let game = next.fetch_add(1, Ordering::Relaxed);
                    if game >= games {
                        break;
                    }
                    let config = SimulationConfig {
                        games: 1,
                        base_seed: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (game as u64 + 1),
                        cpu_configs: std::array::from_fn(|_| full.clone()),
                        game_settings: settings.clone(),
                    };
                    match count_decision_changes(&config, &groups) {
                        Ok(changes) => {
                            let mut totals = totals
                                .lock()
                                .expect("no thread panics while holding the lock");
                            totals.0 += 1;
                            totals.1 += changes.decisions;
                            for (total, changed) in totals.2.iter_mut().zip(changes.changed) {
                                *total += changed;
                            }
                            for (total, applied) in totals.3.iter_mut().zip(changes.applied) {
                                *total += applied;
                            }
                        }
                        Err(_) => {
                            failures.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });

    let (played, decisions, changed, applied) = totals
        .into_inner()
        .expect("no thread panics while holding the lock");
    println!(
        "games={played}\tfail={}\tdecisions={decisions}",
        failures.into_inner()
    );
    let player_games = (played * 4).max(1) as f64;
    for ((group, changed), applied) in groups.iter().zip(changed).zip(applied) {
        println!(
            "{group:?}\tchanged={changed}\tper_player_game={:.3}\tper_mille={:.3}\tapplied={applied}\tapplied_per_mille={:.3}",
            changed as f64 / player_games,
            changed as f64 / decisions.max(1) as f64 * 1000.0,
            applied as f64 / decisions.max(1) as f64 * 1000.0
        );
    }
    ExitCode::SUCCESS
}
