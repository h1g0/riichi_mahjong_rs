//! Writes out the decisions a CPU heuristic changes, for an mjai AI to judge.
//!
//! Usage:
//! ```sh
//! cargo run -p mahjong-mjai --release --example decision_export -- <games> <seed> <threads> [--hanchan] <groups>... > decisions.jsonl
//! ```
//!
//! Four full Strong/Balanced CPUs play `<games>` games. `<groups>` are
//! `HeuristicGroup` names: at every decision, a copy of the CPU with one group
//! switched off is asked what it would do instead, and the hands where the
//! answers differ are written to standard output (see
//! `mahjong_mjai::decisions` for the format). `on=<group>` compares with a
//! copy that has a group switched on, for those that are off by default.
//!
//! `--all` in place of the groups writes every decision the CPUs made, for
//! `scripts/find_weaknesses.py`.
//!
//! Games are East-only; `--hanchan` plays East-South games. The output is the
//! same for the same arguments, whatever the number of threads.
//! `scripts/score_decisions.py` scores it.

use std::io::Write;
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use mahjong_mjai::decisions::{Variant, export_game};
use mahjong_server::cpu::client::{CpuConfig, CpuLevel, CpuPersonality};
use mahjong_server::table::{GameLength, GameSettings};

const USAGE: &str = "usage: decision_export <games> <seed> <threads> [--hanchan] <groups>...\n\
groups: HeuristicGroup names, or on=<HeuristicGroup> for one that is off;\n\
--all in their place writes every decision";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let number = |index: usize| args.get(index).and_then(|arg| arg.parse::<u64>().ok());
    let (Some(games), Some(seed), Some(threads)) = (number(0), number(1), number(2)) else {
        return Err(USAGE.to_owned());
    };
    let mut names = &args[3..];
    let mut settings = GameSettings::default();
    if names.first().is_some_and(|arg| arg == "--hanchan") {
        settings.length = GameLength::Hanchan;
        names = &names[1..];
    }
    if games == 0 || threads == 0 || names.is_empty() {
        return Err(USAGE.to_owned());
    }

    let cpu = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    // No variants means every decision.
    if names == ["--all"] {
        names = &[];
    }
    let variants = names
        .iter()
        .map(|name| Variant::parse(&cpu, name).map_err(|error| format!("{error}\n{USAGE}")))
        .collect::<Result<Vec<_>, _>>()?;

    let games = games as usize;
    let next = AtomicUsize::new(0);
    let results = Mutex::new(vec![None; games]);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let game = next.fetch_add(1, Ordering::Relaxed);
                    if game >= games {
                        break;
                    }
                    // The same walls as game `game` of heuristic_probe.
                    let walls = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (game as u64 + 1);
                    let result = export_game(&cpu, &variants, &settings, game, walls);
                    results
                        .lock()
                        .expect("no thread panics while holding the lock")[game] = Some(result);
                }
            });
        }
    });

    let mut out = std::io::stdout().lock();
    let mut failures = 0;
    for result in results
        .into_inner()
        .expect("no thread panics while holding the lock")
        .into_iter()
        .flatten()
    {
        match result {
            Ok(hands) => out
                .write_all(hands.as_bytes())
                .map_err(|error| format!("could not write: {error}"))?,
            Err(error) => {
                failures += 1;
                eprintln!("{error}");
            }
        }
    }
    if failures > 0 {
        return Err(format!("{failures} of {games} games failed"));
    }
    Ok(())
}
