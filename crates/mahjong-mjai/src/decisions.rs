//! Exporting the decisions a CPU heuristic changes, for an mjai AI to judge.
//!
//! Playing thousands of games shows whether a heuristic helps, but a small
//! effect drowns in the luck of the deal. This module takes the other route:
//! it finds the positions where a heuristic makes the CPU play something else
//! and writes them out with both plays, so that a stronger player such as
//! Mortal can put a value on each. `scripts/score_decisions.py` does that.
//!
//! # Format
//!
//! Newline-delimited JSON. Each hand in which at least one decision changed is
//! an in-game-mode mjai stream for the deciding seat, starting with its own
//! `start_game` and cut off after the last changed decision. Between the
//! events, a line that is not mjai describes each changed decision:
//!
//! ```json
//! {"type":"decision","game":3,"variant":"RouteLock",
//!  "cpu":[{"type":"dahai","actor":0,"pai":"9p","tsumogiri":false}],
//!  "alternative":[{"type":"dahai","actor":0,"pai":"4s","tsumogiri":false}]}
//! ```
//!
//! It answers the event just before it, or shares that event with the
//! decision just before it. `cpu` is what was played and `alternative` what
//! the variant would have played. Both are lists because mjai splits a riichi
//! into `reach` and `dahai`; every other action is one event.

use serde::Serialize;

use mahjong_server::cpu::client::CpuConfig;
use mahjong_server::cpu::heuristics::HeuristicGroup;
use mahjong_server::protocol::{ClientAction, ServerEvent};
use mahjong_server::simulation::{ComparedEvent, SimulationConfig, compare_decisions};
use mahjong_server::table::GameSettings;

use crate::decode::MjaiDecoder;
use crate::encode::MjaiEncoder;
use crate::event::{Actor, MjaiEvent};

/// Seats in a four-player game; mjai has no settled three-player dialect.
const SEATS: usize = 4;

/// A CPU to compare with the one playing, differing in one heuristic group.
#[derive(Debug, Clone)]
pub struct Variant {
    /// The group's name, prefixed `on=` when the variant switches it on.
    pub name: String,
    /// The CPU that differs.
    pub config: CpuConfig,
}

impl Variant {
    /// Parses `<group>` (switched off) or `on=<group>` (switched on) against
    /// the CPU `base`.
    ///
    /// Refuses a change that would leave `base` as it is, since comparing two
    /// identical CPUs would look like a heuristic that never matters.
    pub fn parse(base: &CpuConfig, name: &str) -> Result<Self, String> {
        let (group_name, switch_on) = match name.strip_prefix("on=") {
            Some(group) => (group, true),
            None => (name, false),
        };
        let group = HeuristicGroup::ALL
            .iter()
            .copied()
            .find(|group| format!("{group:?}") == group_name)
            .ok_or_else(|| format!("unknown group: {group_name}"))?;
        if base.uses(group) == switch_on {
            let state = if switch_on { "on" } else { "off" };
            return Err(format!("{group:?} is already {state}"));
        }
        let config = if switch_on {
            base.clone().with_group(group)
        } else {
            base.clone().without_group(group)
        };
        Ok(Self {
            name: name.to_owned(),
            config,
        })
    }
}

/// A changed decision, as written between the events.
#[derive(Serialize)]
struct DecisionLine<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    game: usize,
    variant: &'a str,
    cpu: Vec<MjaiEvent>,
    alternative: Vec<MjaiEvent>,
}

/// Plays one game of four `cpu`s and returns every hand in which one of
/// `variants` would have decided differently, in the module's format.
///
/// `game` only labels the output; the walls come from `seed`.
pub fn export_game(
    cpu: &CpuConfig,
    variants: &[Variant],
    settings: &GameSettings,
    game: usize,
    seed: u64,
) -> Result<String, String> {
    if settings.rules.three_player {
        return Err("mjai has no three-player format to export".to_owned());
    }
    let config = SimulationConfig {
        games: 1,
        base_seed: seed,
        cpu_configs: std::array::from_fn(|_| cpu.clone()),
        game_settings: settings.clone(),
    };
    let configs: Vec<CpuConfig> = variants.iter().map(|v| v.config.clone()).collect();
    let mut seats: Vec<SeatStream> = (0..SEATS)
        .map(|seat| SeatStream::new(seat, settings))
        .collect();
    let mut out = String::new();
    let mut result = Ok(());
    compare_decisions(&config, &configs, &mut |compared| {
        if result.is_ok() {
            result = seats[compared.seat].push(&compared, variants, game, &mut out);
        }
    })?;
    result.map_err(|error| error.to_string())?;
    for seat in &mut seats {
        seat.flush(&mut out);
    }
    Ok(out)
}

/// One seat's view of the hand being played.
struct SeatStream {
    actor: Actor,
    encoder: MjaiEncoder,
    /// Follows the encoded stream, to render the CPU's actions as mjai.
    decoder: MjaiDecoder,
    /// The hand so far.
    lines: String,
    /// Length of `lines` up to the last changed decision; 0 without one.
    keep: usize,
}

impl SeatStream {
    fn new(actor: Actor, settings: &GameSettings) -> Self {
        Self {
            actor,
            encoder: MjaiEncoder::new(player_names()),
            decoder: MjaiDecoder::with_settings(actor, settings.rules.clone()),
            lines: String::new(),
            keep: 0,
        }
    }

    fn push(
        &mut self,
        compared: &ComparedEvent<'_>,
        variants: &[Variant],
        game: usize,
        out: &mut String,
    ) -> Result<(), serde_json::Error> {
        if matches!(compared.event, ServerEvent::GameStarted { .. }) {
            self.flush(out);
            let start = MjaiEvent::StartGame {
                id: Some(self.actor),
                names: player_names(),
            };
            push_line(&mut self.lines, &start)?;
        }

        let events = self.encoder.encode(compared.event);
        // The encoder holds `reach_accepted` back until the next event. When
        // that is an offered call, it comes out here, although the player
        // is still answering the discard before it.
        let answers_previous = matches!(compared.event, ServerEvent::CallAvailable { .. });
        if answers_previous {
            self.push_decisions(compared, variants, game)?;
        }
        for event in &events {
            self.decoder.decode(event);
            // The first hand's encoder output opens the game too, and later
            // ones close the previous hand.
            if !matches!(event, MjaiEvent::StartGame { .. } | MjaiEvent::EndKyoku) {
                push_line(&mut self.lines, event)?;
            }
        }
        if !answers_previous {
            self.push_decisions(compared, variants, game)?;
        }
        Ok(())
    }

    fn push_decisions(
        &mut self,
        compared: &ComparedEvent<'_>,
        variants: &[Variant],
        game: usize,
    ) -> Result<(), serde_json::Error> {
        let Some(action) = compared.action else {
            return Ok(());
        };
        for (variant, alternative) in variants.iter().zip(compared.alternatives) {
            let Some(alternative) = alternative.as_ref().filter(|other| *other != action) else {
                continue;
            };
            let line = DecisionLine {
                kind: "decision",
                game,
                variant: &variant.name,
                cpu: self.declare(action),
                alternative: self.declare(alternative),
            };
            push_line(&mut self.lines, &line)?;
            self.keep = self.lines.len();
        }
        Ok(())
    }

    /// The mjai events that declare `action`, in order.
    fn declare(&self, action: &ClientAction) -> Vec<MjaiEvent> {
        let reach = matches!(action, ClientAction::Riichi { .. })
            .then_some(MjaiEvent::Reach { actor: self.actor });
        reach
            .into_iter()
            .chain(self.decoder.encode_action(action))
            .collect()
    }

    /// Writes out the hand if any decision in it changed, and starts afresh.
    fn flush(&mut self, out: &mut String) {
        out.push_str(&self.lines[..self.keep]);
        self.lines.clear();
        self.keep = 0;
    }
}

fn player_names() -> Vec<String> {
    (0..SEATS).map(|seat| format!("cpu{seat}")).collect()
}

fn push_line(lines: &mut String, value: &impl Serialize) -> Result<(), serde_json::Error> {
    lines.push_str(&serde_json::to_string(value)?);
    lines.push('\n');
    Ok(())
}
