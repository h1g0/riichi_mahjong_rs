//! Tests for replay-mode recording.

use mahjong_core::tile::{Tile, Wind};
use mahjong_server::cpu::client::{CpuConfig, CpuLevel, CpuPersonality};
use mahjong_server::driver::GameDriver;
use mahjong_server::protocol::{ClientAction, ServerEvent};
use mahjong_server::table::GameSettings;

use crate::event::{Actor, MjaiEvent};
use crate::record::{MjaiRecorder, to_json_lines};
use crate::tile::MjaiTile;

/// Runs a full game with every seat both playing and buffering, and records it.
fn record_a_game(seed: u64) -> Vec<MjaiEvent> {
    let mut driver = GameDriver::new(GameSettings::default());
    for seat in 0..4 {
        // A plain CPU seat never buffers. A shadow CPU buffers but does not
        // play, so hand it control to get a seat that does both.
        driver.set_shadow_cpu(
            seat,
            CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced),
        );
        driver.set_cpu_controlled(seat, true);
    }
    driver.start_game_with_seed(seed);

    let mut recorder = MjaiRecorder::new((0..4).map(|seat| format!("p{seat}")).collect::<Vec<_>>());
    for _ in 0..20_000 {
        driver.run_until_blocked();
        for seat in 0..4 {
            let events = driver.drain_events(seat);
            recorder.record(seat, events);
        }
        if driver.is_round_over() {
            if driver.is_game_over() {
                break;
            }
            driver.next_round();
        } else {
            driver.tick();
        }
    }
    recorder.finish()
}

#[test]
fn a_recorded_game_conceals_nothing() {
    let log = record_a_game(42);
    assert!(
        log.len() > 50,
        "expected a substantial log, got {}",
        log.len()
    );

    for event in &log {
        match event {
            MjaiEvent::Tsumo { pai, actor } => {
                assert!(
                    !pai.is_hidden(),
                    "replay mode must reveal every draw, but seat {actor} drew a hidden tile"
                );
            }
            MjaiEvent::StartKyoku { tehais, .. } => {
                for (seat, hand) in tehais.iter().enumerate() {
                    assert_eq!(hand.len(), 13, "seat {seat} has a malformed starting hand");
                    assert!(
                        hand.iter().all(|slot| !slot.is_hidden()),
                        "replay mode must reveal every starting hand, but seat {seat} is hidden"
                    );
                }
            }
            MjaiEvent::Ryukyoku {
                tehais: Some(tehais),
                ..
            } => {
                assert!(
                    tehais.iter().flatten().all(|slot| !slot.is_hidden()),
                    "replay-mode draw results must not conceal final hands"
                );
            }
            _ => {}
        }
    }
}

#[test]
fn a_recorded_game_is_structurally_sound() {
    let log = record_a_game(7);

    // Exactly one start_game, opening the log, and one end_game closing it.
    assert!(matches!(log[0], MjaiEvent::StartGame { .. }));
    assert_eq!(
        log.iter()
            .filter(|e| matches!(e, MjaiEvent::StartGame { .. }))
            .count(),
        1
    );
    assert_eq!(log.last(), Some(&MjaiEvent::EndGame));

    // Every hand opens and closes exactly once.
    let starts = log
        .iter()
        .filter(|e| matches!(e, MjaiEvent::StartKyoku { .. }))
        .count();
    let ends = log
        .iter()
        .filter(|e| matches!(e, MjaiEvent::EndKyoku))
        .count();
    assert_eq!(starts, ends, "every hand must end");
    assert!(starts >= 4, "expected several hands, got {starts}");

    for event in &log {
        assert!(event.validate().is_ok(), "malformed event: {event:?}");
    }
}

#[test]
fn a_replay_names_no_recipient_seat() {
    // In-game mode tells the receiving player which seat it holds. A replay is
    // nobody's point of view, so claiming a seat would misdescribe the log.
    let log = record_a_game(42);
    let MjaiEvent::StartGame { id, names } = &log[0] else {
        panic!("expected start_game");
    };
    assert_eq!(*id, None);
    assert_eq!(names.len(), 4);
}

#[test]
fn a_win_reveals_the_winning_hand() {
    let log = record_a_game(42);
    let wins: Vec<_> = log
        .iter()
        .filter_map(|event| match event {
            MjaiEvent::Hora { hora_tehais, .. } => Some(hora_tehais),
            _ => None,
        })
        .collect();
    assert!(!wins.is_empty(), "expected at least one win in the game");
    for hand in wins {
        let hand = hand.as_ref().expect("a recorded win reveals the hand");
        assert!(!hand.is_empty());
    }
}

#[test]
fn every_dahai_follows_a_draw_or_a_call_by_the_same_seat() {
    // A revealed log is only useful if a reader can reconstruct each hand, so
    // no discard may appear without the tile that made it possible.
    let log = record_a_game(7);
    let mut may_discard = [false; 4];
    for event in &log {
        match event {
            MjaiEvent::StartKyoku { oya, .. } => {
                may_discard = [false; 4];
                may_discard[*oya] = true;
            }
            MjaiEvent::Tsumo { actor, .. }
            | MjaiEvent::Chi { actor, .. }
            | MjaiEvent::Pon { actor, .. } => {
                may_discard[*actor] = true;
            }
            MjaiEvent::Dahai { actor, .. } => {
                assert!(
                    may_discard[*actor],
                    "seat {actor} discarded without drawing or calling"
                );
                may_discard[*actor] = false;
            }
            _ => {}
        }
    }
}

#[test]
fn the_log_serialises_to_newline_delimited_json() {
    let log = record_a_game(42);
    let text = to_json_lines(&log).expect("should serialise");

    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), log.len());
    assert!(text.ends_with('\n'));
    // No line may contain a raw newline, or the framing breaks.
    assert!(lines.iter().all(|line| line.starts_with('{')));

    let parsed = crate::from_json_lines(&text).expect("should parse back");
    assert_eq!(parsed, log);
}

#[test]
fn an_empty_recording_produces_an_empty_log() {
    let recorder = MjaiRecorder::new(vec!["a".to_owned()]);
    assert!(recorder.is_empty());
    assert!(recorder.finish().is_empty());
}

/// A logged draw: who drew, and which tile.
type Draw = (Actor, MjaiTile);

/// The start of an East-1 hand as `seat` sees it.
fn hand_start(seat: usize) -> ServerEvent {
    ServerEvent::GameStarted {
        seat_wind: Wind::from_index(seat),
        hand: vec![Tile::new(Tile::M1); 13],
        scores: [25000; 4],
        round_wind: Wind::East,
        dora_indicators: vec![Tile::new(Tile::P1)],
        round_number: 0,
        total_rounds: 4,
        honba: 0,
        riichi_sticks: 0,
        three_player: false,
        nuki_dora: false,
    }
}

/// Records two turns per seat, in which `prompted` declines nine terminals on
/// its first draw, and returns the logged draws next to the tiles drawn.
fn draws_with_declined_nine_terminals(backbone: usize, prompted: usize) -> (Vec<Draw>, Vec<Draw>) {
    let mut recorder = MjaiRecorder::new((0..4).map(|seat| format!("p{seat}")).collect());
    let mut expected = Vec::new();
    for seat in 0..4 {
        recorder.record(seat, [hand_start(seat)]);
    }
    for turn in 0..8 {
        let actor = turn % 4;
        let player = Wind::from_index(actor);
        // A different tile each turn, so that a shifted draw shows.
        let tile = Tile::new(Tile::S1 + turn as u32);
        let remaining_tiles = 69 - turn;
        let draw = ServerEvent::TileDrawn {
            tile,
            remaining_tiles,
            can_tsumo: false,
            can_riichi: false,
            is_furiten: false,
        };
        expected.push((actor, MjaiTile::Known(tile)));
        for seat in 0..4 {
            if seat == actor {
                recorder.record(seat, [draw.clone()]);
            } else {
                recorder.record(
                    seat,
                    [ServerEvent::OtherPlayerDrew {
                        player,
                        remaining_tiles,
                    }],
                );
            }
        }
        if turn == prompted {
            // Recorded separately, because the answer to the prompt can come
            // after a drain.
            recorder.record(actor, [ServerEvent::NineTerminalsAvailable]);
            recorder.record(actor, [draw]);
        }
        for seat in 0..4 {
            recorder.record(
                seat,
                [ServerEvent::TileDiscarded {
                    player,
                    tile,
                    is_tsumogiri: true,
                    hand_index: None,
                }],
            );
        }
    }
    // The seat with the most hands is the backbone of the log.
    recorder.record(backbone, [hand_start(backbone)]);

    let logged = recorder
        .finish()
        .into_iter()
        .filter_map(|event| match event {
            MjaiEvent::Tsumo { actor, pai } => Some((actor, pai)),
            _ => None,
        })
        .collect();
    (logged, expected)
}

#[test]
fn a_declined_nine_terminals_prompt_logs_one_draw_for_the_backbone_seat() {
    // PR #462: the server sends the draw again to prompt the discard, and the
    // log showed it as a second draw.
    let (logged, expected) = draws_with_declined_nine_terminals(3, 3);
    assert_eq!(logged, expected);
}

#[test]
fn a_declined_nine_terminals_prompt_keeps_later_draws_of_another_seat() {
    // PR #462: the repeated draw was also queued for the reveal, so the
    // seat's next draw showed the first tile again.
    let (logged, expected) = draws_with_declined_nine_terminals(3, 0);
    assert_eq!(logged, expected);
}

/// Plays one hand of default actions and records it. With `reject`, every
/// awaited seat first sends an action the server refuses.
fn record_a_hand_of_default_actions(seed: u64, reject: bool) -> Vec<MjaiEvent> {
    let mut driver = GameDriver::new(GameSettings::default());
    driver.start_game_with_seed(seed);
    let mut recorder = MjaiRecorder::new((0..4).map(|seat| format!("p{seat}")).collect());
    let mut prompted = false;
    for _ in 0..1_000 {
        driver.run_until_blocked();
        for seat in driver.pending_action_seats() {
            if reject {
                // Extracting a North is never legal with four players.
                assert!(!driver.handle_action(seat, ClientAction::Pei));
            }
            driver.force_default_action(seat);
        }
        for seat in 0..4 {
            let events = driver.drain_events(seat);
            prompted |= events
                .iter()
                .any(|event| matches!(event, ServerEvent::NineTerminalsAvailable));
            recorder.record(seat, events);
        }
        if driver.is_round_over() {
            assert!(prompted, "seed {seed} should offer nine terminals");
            return recorder.finish();
        }
    }
    panic!("the hand should end");
}

#[test]
fn rejected_actions_leave_the_log_unchanged() {
    // PR #463: a rejected action makes the server send the hand and the draw
    // again, on any turn and also while a nine-terminals prompt is open.
    assert_eq!(
        record_a_hand_of_default_actions(5, true),
        record_a_hand_of_default_actions(5, false)
    );
}
