//! Tests for exporting changed decisions.

use std::sync::LazyLock;

use mahjong_server::cpu::client::{CpuConfig, CpuLevel, CpuPersonality};
use mahjong_server::cpu::heuristics::HeuristicGroup;
use mahjong_server::table::GameSettings;
use serde_json::Value;

use crate::decisions::{Variant, export_game};

fn cpu() -> CpuConfig {
    CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
}

/// Groups about discards, calls and riichi, so that every prompt comes up.
const GROUPS: [&str; 4] = ["RouteLock", "YakuhaiPon", "NoYakuCall", "GoodShapeRiichi"];

/// A game with plenty of what the tests below look for: eleven changed
/// decisions, seven of them calls. Pick another when a change to the CPU's
/// play makes one go missing.
const SEED: u64 = 18;

fn export() -> String {
    let variants = GROUPS.map(|name| Variant::parse(&cpu(), name).expect("a known group"));
    export_game(&cpu(), &variants, &GameSettings::default(), 7, SEED)
        .expect("the game should finish")
}

/// One exported game, shared because playing it takes a debug build seconds.
static EXPORT: LazyLock<String> = LazyLock::new(export);

/// The same game with every decision, shared for the same reason.
static EXPORT_ALL: LazyLock<String> = LazyLock::new(|| {
    export_game(&cpu(), &[], &GameSettings::default(), 7, SEED).expect("the game should finish")
});

fn lines() -> Vec<Value> {
    parse(&EXPORT)
}

fn parse(export: &str) -> Vec<Value> {
    export
        .lines()
        .map(|line| serde_json::from_str(line).expect("every line is JSON"))
        .collect()
}

/// Decisions with the event each one answers and the seat that decides.
fn answered(lines: &[Value]) -> Vec<(&Value, &Value, &Value)> {
    let (mut event, mut seat) = (&Value::Null, &Value::Null);
    let mut out = Vec::new();
    for line in lines {
        match line["type"].as_str() {
            Some("decision") => out.push((line, event, seat)),
            Some("start_game") => seat = &line["id"],
            _ => event = line,
        }
    }
    out
}

#[test]
fn every_decision_answers_an_event_the_seat_can_act_on() {
    let lines = lines();
    let decisions = answered(&lines);
    let mut calls = 0;
    for (decision, event, seat) in &decisions {
        assert_eq!(decision["game"], 7);
        assert_ne!(decision["cpu"], decision["alternative"]);
        assert!(decision.get("turn").is_none() && decision.get("shanten").is_none());
        let own = &event["actor"] == *seat;
        let answerable = match event["type"].as_str().expect("an event has a type") {
            "tsumo" | "chi" | "pon" => own,
            "dahai" | "kakan" | "ankan" => !own,
            _ => false,
        };
        assert!(answerable, "seat {seat} cannot answer {event}");
        calls += usize::from(!own);
        for side in ["cpu", "alternative"] {
            let actions = decision[side].as_array().expect("a list of actions");
            assert!(!actions.is_empty(), "untranslated action in {decision}");
            for action in actions {
                if action["type"] != "none" {
                    assert_eq!(&action["actor"], *seat);
                }
            }
        }
    }
    assert!(calls > 0, "no call decision was exported");
    assert!(calls < decisions.len(), "only call decisions were exported");
}

#[test]
fn only_hands_with_a_changed_decision_are_written_and_end_with_it() {
    let lines = lines();
    let mut hands: Vec<Vec<&Value>> = Vec::new();
    for line in &lines {
        if line["type"] == "start_game" {
            hands.push(Vec::new());
        }
        hands.last_mut().expect("starts with start_game").push(line);
    }
    assert!(!hands.is_empty());
    for hand in hands {
        assert_eq!(hand[1]["type"], "start_kyoku");
        let last = hand.last().expect("a hand has lines");
        assert_eq!(last["type"], "decision");
        let starts = hand.iter().filter(|line| line["type"] == "start_kyoku");
        assert_eq!(starts.count(), 1);
    }
}

#[test]
fn a_seat_never_learns_what_others_hold() {
    let lines = lines();
    let mut seat = &Value::Null;
    for line in &lines {
        match line["type"].as_str() {
            Some("start_game") => seat = &line["id"],
            Some("start_kyoku") => {
                let me = seat.as_u64().expect("a seat number") as usize;
                for (other, hand) in line["tehais"].as_array().unwrap().iter().enumerate() {
                    let hidden = hand.as_array().unwrap().iter().all(|tile| tile == "?");
                    assert_eq!(hidden, other != me);
                }
            }
            Some("tsumo") => assert_eq!(line["pai"] == "?", &line["actor"] != seat),
            _ => {}
        }
    }
}

#[test]
fn a_nine_terminals_prompt_belongs_to_the_draw_before_it() {
    // #460 (PR #462 review): the server sends the draw again once the CPU
    // declines to abort the hand. `decision_export 1 9716 1 Kokushi RouteLock`
    // wrote that as a second draw, with the discard compared twice. The group
    // added since is off, so that the CPU plays the same game.
    let cpu = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::PointsAhead);
    let variants =
        ["Kokushi", "RouteLock"].map(|name| Variant::parse(&cpu, name).expect("a known group"));
    let seed = 9716u64.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 1;
    let out = export_game(&cpu, &variants, &GameSettings::default(), 0, seed)
        .expect("the game should finish");
    let lines: Vec<Value> = out
        .lines()
        .map(|line| serde_json::from_str(line).expect("every line is JSON"))
        .collect();

    // Seat 0, East 1: a 9m drawn with nine kinds of terminals and honours.
    assert_eq!(lines[0]["id"], 0);
    assert_eq!(lines[1]["kyoku"], 1);
    assert_eq!(lines[2]["type"], "tsumo");
    assert_eq!(lines[2]["pai"], "9m");
    let first_turn: Vec<&Value> = lines[3..]
        .iter()
        .take_while(|line| line["type"] == "decision")
        .collect();
    assert_eq!(first_turn.len(), 1, "one comparison for the draw");
    assert_eq!(first_turn[0]["variant"], "Kokushi");
    assert_eq!(first_turn[0]["cpu"][0]["pai"], "8s");
    assert_eq!(first_turn[0]["alternative"][0]["type"], "ryukyoku");
    let discard = &lines[3 + first_turn.len()];
    assert_eq!(discard["type"], "dahai");
    assert_eq!(discard["pai"], "8s");

    // No seat ever draws twice in a row.
    let events: Vec<&Value> = lines
        .iter()
        .filter(|line| line["type"] != "decision")
        .collect();
    for pair in events.windows(2) {
        assert!(
            pair[0]["type"] != "tsumo" || pair[1]["type"] != "tsumo",
            "drew twice: {} {}",
            pair[0],
            pair[1]
        );
    }
}

#[test]
fn without_variants_every_decision_is_written_once() {
    let lines = parse(&EXPORT_ALL);
    let decisions = answered(&lines);
    let mut own_discards = 0;
    for (decision, event, seat) in &decisions {
        assert!(decision.get("variant").is_none());
        assert!(decision.get("alternative").is_none());
        assert!(!decision["cpu"].as_array().expect("a list").is_empty());
        own_discards += usize::from(&event["actor"] == *seat);
    }
    assert!(own_discards > 0 && own_discards < decisions.len());

    // Every own draw is answered: no decision is left out.
    let mut seat = &Value::Null;
    for (index, line) in lines.iter().enumerate() {
        if line["type"] == "start_game" {
            seat = &line["id"];
        } else if line["type"] == "tsumo" && &line["actor"] == seat {
            assert_eq!(lines[index + 1]["type"], "decision");
            let next = lines.get(index + 2);
            assert!(next.is_none_or(|line| line["type"] != "decision"));
        }
    }
}

#[test]
fn decisions_carry_the_turn_and_the_shanten_with_the_drawn_tile() {
    let lines = parse(&EXPORT_ALL);
    let (mut seat, mut event) = (&Value::Null, &Value::Null);
    let (mut discards, mut calls, mut riichi) = (0, 0, 0);
    for line in &lines {
        match line["type"].as_str().expect("a line has a type") {
            "start_game" => seat = &line["id"],
            "start_kyoku" => discards = 0,
            "decision" => {
                // A turn taken by a call counts, and a replacement draw does
                // not add one (#464).
                assert_eq!(line["turn"], discards + 1);
                calls += usize::from(event["type"] == "chi" || event["type"] == "pon");
                let shanten = line["shanten"].as_i64().expect("a number");
                match line["cpu"][0]["type"].as_str() {
                    // The draw that reaches tenpai counts, so a riichi is
                    // declared at 0 and a win at -1 (#464).
                    Some("reach") => {
                        assert!(shanten <= 0, "riichi at {shanten}-shanten");
                        riichi += 1;
                    }
                    Some("hora") if event["type"] == "tsumo" => assert_eq!(shanten, -1),
                    _ => {}
                }
            }
            kind => {
                discards += i32::from(kind == "dahai" && &line["actor"] == seat);
            }
        }
        if line["type"] != "decision" {
            event = line;
        }
    }
    assert!(calls > 0, "the game should contain a discard after a call");
    assert!(riichi > 0, "the game should contain a riichi");
}

#[test]
fn the_export_is_the_same_for_the_same_seed() {
    assert_eq!(export(), *EXPORT);
}

#[test]
fn a_variant_must_differ_from_the_cpu() {
    assert!(Variant::parse(&cpu(), "RouteLock").is_ok());
    assert!(Variant::parse(&cpu(), "on=KeepSafeTile").is_ok());
    for name in ["on=RouteLock", "KeepSafeTile", "NoSuchGroup"] {
        assert!(Variant::parse(&cpu(), name).is_err(), "{name} was accepted");
    }
}

#[test]
fn a_variant_cannot_switch_on_what_the_cpu_never_plays() {
    // PR #473 review: switching on a group above the CPU's level, or any
    // group without heuristics, changes nothing.
    let level = |level| CpuConfig::new(level, CpuPersonality::Balanced);
    for (cpu, name) in [
        (level(CpuLevel::Normal), "on=PointsAhead"),
        (level(CpuLevel::Normal), "on=YakuAim"),
        (level(CpuLevel::Weak), "on=ThreatMelds"),
        (cpu().without_heuristics(), "on=RouteLock"),
    ] {
        assert!(Variant::parse(&cpu, name).is_err(), "{name} was accepted");
    }
    assert!(Variant::parse(&level(CpuLevel::Strong), "on=YakuAim").is_ok());
}

#[test]
fn three_player_games_are_refused() {
    let result = export_game(&cpu(), &[], &GameSettings::sanma_default(), 0, 1);
    assert!(result.is_err());
}
