//! Unit tests for `CpuClient`.

use super::*;
use crate::protocol::CallType;
use mahjong_core::tile::Wind;

fn game_started_event(seat_wind: Wind, hand: Vec<Tile>) -> ServerEvent {
    ServerEvent::GameStarted {
        seat_wind,
        hand,
        scores: [25000; 4],
        round_wind: Wind::East,
        dora_indicators: vec![],
        round_number: 0,
        total_rounds: 4,
        honba: 0,
        riichi_sticks: 0,
        three_player: false,
        nuki_dora: false,
    }
}

/// Regression: the push/fold decision (should_attack) must count melds
/// as groups. Shanten used to be computed on a meld-less `Hand`, so open
/// hands looked "far" even at tenpai and always folded late in the hand.
#[test]
fn test_should_attack_counts_melds_when_tenpai() {
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    // 123m/456m called; hand 789p + 11z + 34s is a 2s/5s tenpai.
    client.state.my_seat_wind = Wind::East;
    client.state.remaining_tiles = 10; // late in the hand (<=12 draws)
    client.state.my_hand = vec![
        Tile::new(Tile::P7),
        Tile::new(Tile::P8),
        Tile::new(Tile::P9),
        Tile::new(Tile::Z1),
        Tile::new(Tile::Z1),
        Tile::new(Tile::S3),
        Tile::new(Tile::S4),
    ];
    client.state.player_melds[0] = vec![
        Meld {
            tiles: vec![
                Tile::new(Tile::M1),
                Tile::new(Tile::M2),
                Tile::new(Tile::M3),
            ],
            category: MeldType::Chi,
            from: MeldFrom::Previous,
            called_tile: None,
        },
        Meld {
            tiles: vec![
                Tile::new(Tile::M4),
                Tile::new(Tile::M5),
                Tile::new(Tile::M6),
            ],
            category: MeldType::Chi,
            from: MeldFrom::Previous,
            called_tile: None,
        },
    ];

    assert!(
        client.should_attack(),
        "a hand in tenpai with melds should keep attacking late in the hand"
    );
}

// ===== North extraction (#257 Phase 3) =====

#[test]
fn test_consider_pei_declares_with_north_in_hand() {
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.state.three_player = true;
    client.state.nuki_dora = true;
    client.state.remaining_tiles = 30;
    // An ordinary hand holding a North (no orphan chase).
    client.state.my_hand = vec![
        Tile::new(Tile::P2),
        Tile::new(Tile::P3),
        Tile::new(Tile::P4),
        Tile::new(Tile::P5),
        Tile::new(Tile::P6),
        Tile::new(Tile::P7),
        Tile::new(Tile::S2),
        Tile::new(Tile::S3),
        Tile::new(Tile::S4),
        Tile::new(Tile::S5),
        Tile::new(Tile::S5),
        Tile::new(Tile::S6),
        Tile::new(Tile::Z4),
    ];
    client.state.my_drawn = Some(Tile::new(Tile::S7));

    assert_eq!(client.consider_pei(), Some(ClientAction::Pei));
}

#[test]
fn test_consider_pei_none_in_four_player() {
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.state.three_player = false;
    client.state.my_hand = vec![Tile::new(Tile::Z4)];

    assert_eq!(client.consider_pei(), None);
}

#[test]
fn test_consider_pei_none_when_nuki_dora_disabled() {
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.state.three_player = true;
    client.state.nuki_dora = false;
    client.state.my_hand = vec![Tile::new(Tile::Z4)];

    assert_eq!(client.consider_pei(), None);
}

#[test]
fn test_consider_pei_keeps_north_for_kokushi() {
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.state.three_player = true;
    client.state.nuki_dora = true;
    // Thirteen Orphans 1-shanten; the North is needed.
    client.state.my_hand = vec![
        Tile::new(Tile::M1),
        Tile::new(Tile::M9),
        Tile::new(Tile::P1),
        Tile::new(Tile::P9),
        Tile::new(Tile::S1),
        Tile::new(Tile::S9),
        Tile::new(Tile::Z1),
        Tile::new(Tile::Z2),
        Tile::new(Tile::Z3),
        Tile::new(Tile::Z4),
        Tile::new(Tile::Z5),
        Tile::new(Tile::Z6),
        Tile::new(Tile::Z7),
    ];

    assert_eq!(client.consider_pei(), None);
}

#[test]
fn test_strong_does_not_keep_a_north_for_nine_orphan_kinds() {
    // TenOrphanKinds: a strong CPU does not chase with nine kinds, so its
    // North is worth more as a dora.
    let pei = |level| {
        let mut client = CpuClient::new(CpuConfig::new(level, CpuPersonality::Balanced));
        client.state.three_player = true;
        client.state.nuki_dora = true;
        client.state.remaining_tiles = 30;
        client.state.my_hand = types(&[
            Tile::M1,
            Tile::M1,
            Tile::M9,
            Tile::P1,
            Tile::P4,
            Tile::P7,
            Tile::P9,
            Tile::S1,
            Tile::S5,
            Tile::S9,
            Tile::Z1,
            Tile::Z2,
            Tile::Z4,
        ]);
        client.state.my_drawn = Some(Tile::new(Tile::S3));
        client.consider_pei()
    };
    assert_eq!(pei(CpuLevel::Normal), None);
    assert_eq!(pei(CpuLevel::Strong), Some(ClientAction::Pei));
}

#[test]
fn test_consider_pei_riichi_only_drawn_north() {
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.state.three_player = true;
    client.state.nuki_dora = true;
    client.state.is_riichi = true;
    client.state.remaining_tiles = 30;
    client.state.my_hand = vec![Tile::new(Tile::Z4)]; // hand tiles are locked under riichi

    assert_eq!(client.consider_pei(), None);

    client.state.my_drawn = Some(Tile::new(Tile::Z4));
    assert_eq!(client.consider_pei(), Some(ClientAction::Pei));
}

/// Regression (#296): never declare pei with the live wall empty
/// (post-haitei). The server rejects it for lack of a replacement draw,
/// and a rejected CPU is never re-consulted, so the hand stalled forever.
#[test]
fn test_consider_pei_none_when_wall_empty() {
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.state.three_player = true;
    client.state.nuki_dora = true;
    client.state.remaining_tiles = 0;
    client.state.my_hand = vec![Tile::new(Tile::P2), Tile::new(Tile::Z4)];
    client.state.my_drawn = Some(Tile::new(Tile::Z4));

    assert_eq!(client.consider_pei(), None);
}

/// Regression: a HandUpdated without our own call (the post-rejection
/// resync, #294) must not produce a discard. Replying would loop
/// reject -> resync -> re-discard -> reject and stall the whole hand,
/// including CPU substitution.
#[test]
fn test_resync_hand_updated_does_not_trigger_discard() {
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.state.my_seat_wind = Wind::South;

    let hand = vec![
        Tile::new(Tile::M1),
        Tile::new(Tile::M2),
        Tile::new(Tile::M3),
        Tile::new(Tile::P4),
        Tile::new(Tile::P5),
        Tile::new(Tile::P6),
        Tile::new(Tile::S7),
        Tile::new(Tile::S8),
        Tile::new(Tile::S9),
        Tile::new(Tile::Z1),
        Tile::new(Tile::Z1),
    ];

    // A resync HandUpdated (no own call): no discard.
    let action = client.handle_event(&ServerEvent::HandUpdated { hand: hand.clone() });
    assert_eq!(
        action, None,
        "the CPU returned a discard for a resynchronization HandUpdated event"
    );

    // A HandUpdated following our pon still discards.
    client.handle_event(&ServerEvent::PlayerCalled {
        player: Wind::South,
        call_type: CallType::Pon,
        called_tile: Tile::new(Tile::Z5),
        tiles: vec![Tile::new(Tile::Z5); 3],
    });
    let action = client.handle_event(&ServerEvent::HandUpdated { hand });
    assert!(
        matches!(action, Some(ClientAction::Discard { .. })),
        "the CPU did not discard on HandUpdated immediately after a pon"
    );
}

#[test]
fn test_cpu_config_creation() {
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    assert_eq!(config.level, CpuLevel::Normal);
    assert_eq!(config.personality, CpuPersonality::Balanced);
}

#[test]
fn test_level_capabilities() {
    assert!(!CpuLevel::Weak.uses_acceptance_count());
    assert!(CpuLevel::Normal.uses_acceptance_count());
    assert!(CpuLevel::Strong.uses_acceptance_count());

    assert!(!CpuLevel::Weak.uses_value_estimation());
    assert!(!CpuLevel::Normal.uses_value_estimation());
    assert!(CpuLevel::Strong.uses_value_estimation());

    assert!(CpuLevel::Weak.should_make_mistake());
    assert!(!CpuLevel::Normal.should_make_mistake());
}

#[test]
fn test_level_ordering() {
    // The heuristics' level thresholds depend on this ordering.
    assert!(CpuLevel::Weak < CpuLevel::Normal);
    assert!(CpuLevel::Normal < CpuLevel::Strong);
}

#[test]
fn test_is_yakuhai() {
    assert!(is_yakuhai(Tile::Z5, Wind::East, Wind::East));
    assert!(is_yakuhai(Tile::Z6, Wind::East, Wind::East));
    assert!(is_yakuhai(Tile::Z7, Wind::East, Wind::East));
    assert!(is_yakuhai(Tile::Z1, Wind::East, Wind::East)); // round + seat wind
    assert!(!is_yakuhai(Tile::Z2, Wind::East, Wind::East)); // neither wind
}

#[test]
fn test_is_yakuhai_seat_and_prevailing_wind() {
    // South is a value honour for the South seat...
    assert!(is_yakuhai(Tile::Z2, Wind::South, Wind::East));
    // ...and in the South round...
    assert!(is_yakuhai(Tile::Z2, Wind::East, Wind::South));
    // ...but not otherwise.
    assert!(!is_yakuhai(Tile::Z2, Wind::East, Wind::East));
    // Dragons always are.
    assert!(is_yakuhai(Tile::Z5, Wind::North, Wind::West));
    assert!(is_yakuhai(Tile::Z6, Wind::North, Wind::West));
    assert!(is_yakuhai(Tile::Z7, Wind::North, Wind::West));
}

#[test]
fn test_is_tanyao_tile() {
    // Terminals and honours are not tanyao tiles.
    assert!(!is_tanyao_tile(Tile::M1));
    assert!(!is_tanyao_tile(Tile::M9));
    assert!(!is_tanyao_tile(Tile::P1));
    assert!(!is_tanyao_tile(Tile::P9));
    assert!(!is_tanyao_tile(Tile::S1));
    assert!(!is_tanyao_tile(Tile::S9));
    assert!(!is_tanyao_tile(Tile::Z1));
    assert!(!is_tanyao_tile(Tile::Z7));
    // Inside tiles are.
    assert!(is_tanyao_tile(Tile::M2));
    assert!(is_tanyao_tile(Tile::M8));
    assert!(is_tanyao_tile(Tile::P5));
    assert!(is_tanyao_tile(Tile::S7));
}

#[test]
fn test_tsumo_action() {
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::M1),
            Tile::new(Tile::M2),
            Tile::new(Tile::M3),
            Tile::new(Tile::P4),
            Tile::new(Tile::P5),
            Tile::new(Tile::P6),
            Tile::new(Tile::S7),
            Tile::new(Tile::S8),
            Tile::new(Tile::S9),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z2),
        ],
    ));

    let action = client.handle_event(&ServerEvent::TileDrawn {
        tile: Tile::new(Tile::Z2),
        remaining_tiles: 50,
        can_tsumo: true,
        can_riichi: false,
        is_furiten: false,
    });

    assert!(matches!(action, Some(ClientAction::Tsumo)));
}

#[test]
fn test_ron_action() {
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(Wind::South, vec![]));

    let action = client.handle_event(&ServerEvent::CallAvailable {
        tile: Tile::new(Tile::M1),
        discarder: Wind::East,
        calls: vec![AvailableCall::Ron],
    });

    assert!(matches!(action, Some(ClientAction::Ron)));
}

#[test]
fn test_discard_when_in_riichi_state() {
    // Under riichi with can_tsumo=false, tsumogiri.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::M1),
            Tile::new(Tile::M2),
            Tile::new(Tile::M3),
            Tile::new(Tile::P4),
            Tile::new(Tile::P5),
            Tile::new(Tile::P6),
            Tile::new(Tile::S7),
            Tile::new(Tile::S8),
            Tile::new(Tile::S9),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z2),
        ],
    ));
    client.handle_event(&ServerEvent::PlayerRiichi {
        player: Wind::East,
        scores: [24000, 25000, 25000, 25000],
        riichi_sticks: 1,
    });

    let action = client.handle_event(&ServerEvent::TileDrawn {
        tile: Tile::new(Tile::M5),
        remaining_tiles: 30,
        can_tsumo: false,
        can_riichi: false,
        is_furiten: false,
    });

    assert!(matches!(action, Some(ClientAction::Discard { tile: None })));
}

#[test]
fn test_riichi_action_when_can_riichi() {
    // can_riichi=true with enough aggressiveness returns Riichi.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    // One tile short of tenpai (waiting on Z2).
    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::M1),
            Tile::new(Tile::M2),
            Tile::new(Tile::M3),
            Tile::new(Tile::P4),
            Tile::new(Tile::P5),
            Tile::new(Tile::P6),
            Tile::new(Tile::S7),
            Tile::new(Tile::S8),
            Tile::new(Tile::S9),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z2),
        ],
    ));

    // Drawing Z3 does not actually reach tenpai, but the server is
    // assumed to have set can_riichi.
    let action = client.handle_event(&ServerEvent::TileDrawn {
        tile: Tile::new(Tile::Z3),
        remaining_tiles: 30,
        can_tsumo: false,
        can_riichi: true,
        is_furiten: false,
    });

    assert!(matches!(action, Some(ClientAction::Riichi { .. })));
}

#[test]
fn test_riichi_with_ankan_melds_selects_tenpai_keeping_tile() {
    // Regression: the riichi declaration discard must be found in a hand
    // with concealed kans. Shanten used to ignore melds, so "no
    // tenpai-preserving discard" was misdetected and an invalid tsumogiri
    // riichi stalled the hand.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::P4),
            Tile::new(Tile::P4),
            Tile::new(Tile::P6),
            Tile::new(Tile::S1),
            Tile::new(Tile::S2),
            Tile::new(Tile::S3),
            Tile::new(Tile::S6),
        ],
    ));
    // Two concealed kans (M1, Z5) as melds.
    client.state.player_melds[0] = vec![
        Meld {
            tiles: vec![Tile::new(Tile::M1); 4],
            category: MeldType::Kan,
            from: MeldFrom::Myself,
            called_tile: None,
        },
        Meld {
            tiles: vec![Tile::new(Tile::Z5); 4],
            category: MeldType::Kan,
            from: MeldFrom::Myself,
            called_tile: None,
        },
    ];

    let action = client.handle_event(&ServerEvent::TileDrawn {
        tile: Tile::new(Tile::S5),
        remaining_tiles: 30,
        can_tsumo: false,
        can_riichi: true,
        is_furiten: false,
    });

    // Discarding P6 (keeping the S5S6 two-sided wait) is the only
    // tenpai-preserving riichi.
    assert!(
        matches!(
            action,
            Some(ClientAction::Riichi { tile: Some(t) }) if t.get() == Tile::P6
        ),
        "expected riichi discarding P6, got {action:?}"
    );
}

#[test]
fn test_riichi_falls_back_to_discard_when_no_tenpai_keeping_tile() {
    // Even with can_riichi set, no tenpai-preserving discard means a
    // normal discard: an invalid riichi would be rejected and stall.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    // A scattered hand far from tenpai.
    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::M1),
            Tile::new(Tile::M4),
            Tile::new(Tile::M7),
            Tile::new(Tile::P2),
            Tile::new(Tile::P5),
            Tile::new(Tile::P8),
            Tile::new(Tile::S3),
            Tile::new(Tile::S6),
            Tile::new(Tile::S9),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z2),
            Tile::new(Tile::Z3),
            Tile::new(Tile::Z4),
        ],
    ));

    let action = client.handle_event(&ServerEvent::TileDrawn {
        tile: Tile::new(Tile::Z5),
        remaining_tiles: 30,
        can_tsumo: false,
        can_riichi: true,
        is_furiten: false,
    });

    assert!(
        matches!(action, Some(ClientAction::Discard { .. })),
        "expected fallback discard, got {action:?}"
    );
}

#[test]
fn test_discard_action_when_no_special_state() {
    // Neither tsumo nor riichi possible: Discard.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::M1),
            Tile::new(Tile::M2),
            Tile::new(Tile::M3),
            Tile::new(Tile::P4),
            Tile::new(Tile::P5),
            Tile::new(Tile::P6),
            Tile::new(Tile::S7),
            Tile::new(Tile::S8),
            Tile::new(Tile::S9),
            Tile::new(Tile::Z2),
            Tile::new(Tile::Z3),
            Tile::new(Tile::Z4),
            Tile::new(Tile::Z5),
        ],
    ));

    let action = client.handle_event(&ServerEvent::TileDrawn {
        tile: Tile::new(Tile::Z6),
        remaining_tiles: 30,
        can_tsumo: false,
        can_riichi: false,
        is_furiten: false,
    });

    assert!(matches!(action, Some(ClientAction::Discard { .. })));
}

fn draw_event(tile_type: u32) -> ServerEvent {
    ServerEvent::TileDrawn {
        tile: Tile::new(tile_type),
        remaining_tiles: 40,
        can_tsumo: false,
        can_riichi: false,
        is_furiten: false,
    }
}

fn discarded_tile(action: &Option<ClientAction>) -> Option<Tile> {
    match action {
        Some(ClientAction::Discard { tile }) => *tile,
        _ => None,
    }
}

#[test]
fn test_discards_isolated_guest_wind_before_terminal() {
    // #147: among isolated tiles, guest winds go before terminals.
    // 3 groups + pair + three floaters (Z3 guest wind, P9, drawn S9).
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(
        Wind::South,
        vec![
            Tile::new(Tile::M2),
            Tile::new(Tile::M3),
            Tile::new(Tile::M4),
            Tile::new(Tile::P4),
            Tile::new(Tile::P5),
            Tile::new(Tile::P6),
            Tile::new(Tile::S4),
            Tile::new(Tile::S5),
            Tile::new(Tile::S6),
            Tile::new(Tile::M9),
            Tile::new(Tile::M9),
            Tile::new(Tile::P9),
            Tile::new(Tile::Z3),
        ],
    ));
    let action = client.handle_event(&draw_event(Tile::S9));

    let tile = discarded_tile(&action).expect("expected a hand discard");
    assert_eq!(
        tile.get(),
        Tile::Z3,
        "the guest wind should be discarded first"
    );
}

#[test]
fn test_discard_prefers_breaking_penchan_over_ryanmen() {
    // #148: with six blocks, edge shapes go before two-sided ones.
    // Blocks: M234 P456 M9M9 S6S7 (two-sided) P1P2 (edge) Z5Z5 (pair).
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(
        Wind::South,
        vec![
            Tile::new(Tile::M2),
            Tile::new(Tile::M3),
            Tile::new(Tile::M4),
            Tile::new(Tile::P4),
            Tile::new(Tile::P5),
            Tile::new(Tile::P6),
            Tile::new(Tile::M9),
            Tile::new(Tile::M9),
            Tile::new(Tile::S6),
            Tile::new(Tile::S7),
            Tile::new(Tile::P1),
            Tile::new(Tile::P2),
            Tile::new(Tile::Z5),
        ],
    ));
    let action = client.handle_event(&draw_event(Tile::Z5));

    let tile = discarded_tile(&action).expect("expected a hand discard");
    assert!(
        tile.get() == Tile::P1 || tile.get() == Tile::P2,
        "the edge wait (P1P2) should be discarded before the two-sided wait (S6S7), got {tile:?}"
    );
}

#[test]
fn test_dora_float_kept_over_plain_float() {
    // #152: between equal floaters (isolated terminals), keep the dora.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    let hand = vec![
        Tile::new(Tile::M2),
        Tile::new(Tile::M3),
        Tile::new(Tile::M4),
        Tile::new(Tile::P4),
        Tile::new(Tile::P5),
        Tile::new(Tile::P6),
        Tile::new(Tile::S4),
        Tile::new(Tile::S5),
        Tile::new(Tile::S6),
        Tile::new(Tile::M9),
        Tile::new(Tile::M9),
        Tile::new(Tile::M9),
        Tile::new(Tile::P9),
    ];
    client.handle_event(&ServerEvent::GameStarted {
        seat_wind: Wind::South,
        hand: hand.clone(),
        scores: [25000; 4],
        round_wind: Wind::East,
        dora_indicators: vec![Tile::new(Tile::P8)], // dora is P9
        round_number: 0,
        total_rounds: 4,
        honba: 0,
        riichi_sticks: 0,
        three_player: false,
        nuki_dora: false,
    });
    // Four groups plus a pair-wait choice between P9 (dora) and the
    // drawn S9: keep the dora, tsumogiri the S9.
    let action = client.handle_event(&draw_event(Tile::S9));
    assert!(
        matches!(action, Some(ClientAction::Discard { tile: None })),
        "P9 dora should be kept and the drawn S9 discarded, got {action:?}"
    );

    // Control: with heuristics off P9 goes (no dora protection;
    // the first equal-scored candidate wins).
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced).without_heuristics();
    let mut client = CpuClient::new(config);
    client.handle_event(&ServerEvent::GameStarted {
        seat_wind: Wind::South,
        hand,
        scores: [25000; 4],
        round_wind: Wind::East,
        dora_indicators: vec![Tile::new(Tile::P8)],
        round_number: 0,
        total_rounds: 4,
        honba: 0,
        riichi_sticks: 0,
        three_player: false,
        nuki_dora: false,
    });
    let action = client.handle_event(&draw_event(Tile::S9));
    assert!(
        matches!(action, Some(ClientAction::Discard { tile: Some(t) }) if t.get() == Tile::P9),
        "dora protection should be disabled when heuristics are disabled, got {action:?}"
    );
}

#[test]
fn test_weak_folds_with_genbutsu_against_riichi() {
    // #173/#174: even Weak folds to a riichi starting from genbutsu,
    // even when the genbutsu is part of a pair - safety beats closeness.
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::M1),
            Tile::new(Tile::M2),
            Tile::new(Tile::M3),
            Tile::new(Tile::S1),
            Tile::new(Tile::S2),
            Tile::new(Tile::S3),
            Tile::new(Tile::Z3),
            Tile::new(Tile::Z3),
            Tile::new(Tile::P2),
            Tile::new(Tile::P5),
            Tile::new(Tile::P9),
            Tile::new(Tile::S9),
            Tile::new(Tile::M9),
        ],
    ));
    // South discarded Z3 before declaring riichi.
    client.handle_event(&ServerEvent::TileDiscarded {
        player: Wind::South,
        tile: Tile::new(Tile::Z3),
        is_tsumogiri: false,
        hand_index: None,
    });
    client.handle_event(&ServerEvent::PlayerRiichi {
        player: Wind::South,
        scores: [25000, 24000, 25000, 25000],
        riichi_sticks: 1,
    });
    let action = client.handle_event(&draw_event(Tile::M5));

    let tile = discarded_tile(&action).expect("expected a hand discard");
    assert_eq!(
        tile.get(),
        Tile::Z3,
        "the guaranteed-safe Z3 should be discarded first"
    );
}

#[test]
fn test_defense_prefers_suji_over_dangerous_tiles() {
    // #176: without genbutsu, suji/honour-ish tiles beat off-suji inside tiles.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::M1),
            Tile::new(Tile::M2),
            Tile::new(Tile::M3),
            Tile::new(Tile::S1),
            Tile::new(Tile::S2),
            Tile::new(Tile::S3),
            Tile::new(Tile::Z3),
            Tile::new(Tile::Z3),
            Tile::new(Tile::M7),
            Tile::new(Tile::P9),
            Tile::new(Tile::S9),
            Tile::new(Tile::S6),
            Tile::new(Tile::P2),
        ],
    ));
    // South discarded M4 before riichi, making M7 suji.
    client.handle_event(&ServerEvent::TileDiscarded {
        player: Wind::South,
        tile: Tile::new(Tile::M4),
        is_tsumogiri: false,
        hand_index: None,
    });
    client.handle_event(&ServerEvent::PlayerRiichi {
        player: Wind::South,
        scores: [25000, 24000, 25000, 25000],
        riichi_sticks: 1,
    });
    let action = client.handle_event(&draw_event(Tile::P5));

    let tile = discarded_tile(&action).expect("expected a hand discard");
    assert_eq!(
        tile.get(),
        Tile::M7,
        "the suji tile M7 should be selected, got {tile:?}"
    );
}

#[test]
fn test_riichi_declared_with_no_yaku_tenpai() {
    // #168: a yakuless tenpai declares even where the legacy judgement
    // would not. Speedy (aggressiveness 0.4) normally stays quiet against
    // two riichi, but a yakuless damaten cannot win at all, so the
    // heuristic forces the declaration.
    let hand = vec![
        Tile::new(Tile::M2),
        Tile::new(Tile::M3),
        Tile::new(Tile::M4),
        Tile::new(Tile::P4),
        Tile::new(Tile::P5),
        Tile::new(Tile::P6),
        Tile::new(Tile::S4),
        Tile::new(Tile::S5),
        Tile::new(Tile::S6),
        Tile::new(Tile::M7),
        Tile::new(Tile::M9),
        Tile::new(Tile::Z3),
        Tile::new(Tile::Z3),
    ];
    let riichi = |player| ServerEvent::PlayerRiichi {
        player,
        scores: [25000; 4],
        riichi_sticks: 1,
    };
    let draw = ServerEvent::TileDrawn {
        tile: Tile::new(Tile::Z4),
        remaining_tiles: 40,
        can_tsumo: false,
        can_riichi: true,
        is_furiten: false,
    };

    // Heuristics on: declare.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Speedy);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::East, hand.clone()));
    client.handle_event(&riichi(Wind::South));
    client.handle_event(&riichi(Wind::West));
    let action = client.handle_event(&draw);
    assert!(
        matches!(action, Some(ClientAction::Riichi { .. })),
        "a no-yaku tenpai hand should declare riichi, got {action:?}"
    );

    // Heuristics off: legacy stays quiet against two riichi.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Speedy).without_heuristics();
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::East, hand));
    client.handle_event(&riichi(Wind::South));
    client.handle_event(&riichi(Wind::West));
    let action = client.handle_event(&draw);
    assert!(matches!(action, Some(ClientAction::Discard { .. })));
}

#[test]
fn test_damaten_with_confirmed_mangan() {
    // #170: mangan even damaten (tanyao+pinfu+3 dora): no riichi.
    let hand = vec![
        Tile::new(Tile::P2),
        Tile::new(Tile::P3),
        Tile::new(Tile::P4),
        Tile::new(Tile::P5),
        Tile::new(Tile::P6),
        Tile::new(Tile::P7),
        Tile::new(Tile::S3),
        Tile::new(Tile::S4),
        Tile::new(Tile::S5),
        Tile::new(Tile::S8),
        Tile::new(Tile::S8),
        Tile::new(Tile::M4),
        Tile::new(Tile::M5),
    ];
    let start = |hand: Vec<Tile>| ServerEvent::GameStarted {
        seat_wind: Wind::South,
        hand,
        scores: [25000; 4],
        round_wind: Wind::East,
        dora_indicators: vec![Tile::new(Tile::S7), Tile::new(Tile::M3)], // dora: two S8 + M4
        round_number: 0,
        total_rounds: 4,
        honba: 0,
        riichi_sticks: 0,
        three_player: false,
        nuki_dora: false,
    };
    let draw = ServerEvent::TileDrawn {
        tile: Tile::new(Tile::Z3),
        remaining_tiles: 40,
        can_tsumo: false,
        can_riichi: true,
        is_furiten: false,
    };

    // Heuristics on: damaten (a normal discard).
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&start(hand.clone()));
    let action = client.handle_event(&draw);
    assert!(
        matches!(action, Some(ClientAction::Discard { .. })),
        "a guaranteed mangan hand should remain in damaten, got {action:?}"
    );

    // Heuristics off: the aggressiveness judgement declares.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced).without_heuristics();
    let mut client = CpuClient::new(config);
    client.handle_event(&start(hand));
    let action = client.handle_event(&draw);
    assert!(matches!(action, Some(ClientAction::Riichi { .. })));
}

#[test]
fn test_cheap_bad_shape_tenpai_folds_against_riichi() {
    // #178: a bad-shape cheap tenpai (tanyao only, closed wait) folds to
    // a riichi from genbutsu (even out of a pair) instead of pushing;
    // tenpai used to push unconditionally.
    let hand = vec![
        Tile::new(Tile::M2),
        Tile::new(Tile::M3),
        Tile::new(Tile::M4),
        Tile::new(Tile::P4),
        Tile::new(Tile::P5),
        Tile::new(Tile::P6),
        Tile::new(Tile::S4),
        Tile::new(Tile::S5),
        Tile::new(Tile::S6),
        Tile::new(Tile::M6),
        Tile::new(Tile::M8),
        Tile::new(Tile::S2),
        Tile::new(Tile::S2),
    ];
    let riichi_with_genbutsu = |client: &mut CpuClient| {
        client.handle_event(&ServerEvent::TileDiscarded {
            player: Wind::West,
            tile: Tile::new(Tile::S2),
            is_tsumogiri: false,
            hand_index: None,
        });
        client.handle_event(&ServerEvent::PlayerRiichi {
            player: Wind::West,
            scores: [25000, 25000, 24000, 25000],
            riichi_sticks: 1,
        });
    };

    // Heuristics on: fold with the genbutsu S2, breaking tenpai.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::South, hand.clone()));
    riichi_with_genbutsu(&mut client);
    let action = client.handle_event(&draw_event(Tile::Z4));
    let tile = discarded_tile(&action).expect("expected a hand discard");
    assert_eq!(
        tile.get(),
        Tile::S2,
        "a cheap bad-wait tenpai hand should fold with a guaranteed-safe tile"
    );

    // Heuristics off: keep tenpai and push (tsumogiri).
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced).without_heuristics();
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::South, hand));
    riichi_with_genbutsu(&mut client);
    let action = client.handle_event(&draw_event(Tile::Z4));
    assert!(
        matches!(action, Some(ClientAction::Discard { tile: None })),
        "with heuristics disabled, tenpai should be maintained by discarding the drawn tile, got {action:?}"
    );
}

/// A CPU at turn 11 with a cheap closed wait on 7m, after West and North, or
/// only the first `riichis` of them, have declared riichi. They have discarded
/// 2s and most other suji, but none that makes a middle circle tile safe.
fn late_cheap_tenpai(config: CpuConfig, riichis: usize) -> CpuClient {
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(
        Wind::South,
        types(&[
            Tile::M2,
            Tile::M3,
            Tile::M4,
            Tile::P4,
            Tile::P5,
            Tile::P6,
            Tile::S4,
            Tile::S5,
            Tile::S6,
            Tile::M6,
            Tile::M8,
            Tile::S2,
            Tile::S2,
        ]),
    ));
    client.state.all_discards[1] = vec![Tile::new(Tile::Z1); 10];
    let mut scores = [25000; 4];
    for (index, player) in [Wind::West, Wind::North]
        .into_iter()
        .take(riichis)
        .enumerate()
    {
        discard_most_suji(&mut client, player);
        // Scores are in seat order, and our South hand sits in seat 0.
        scores[index + 1] = 24000;
        // Each declaration adds its stick to the ones on the table.
        client.handle_event(&ServerEvent::PlayerRiichi {
            player,
            scores,
            riichi_sticks: index + 1,
        });
    }
    client
}

/// Makes `player` discard 2s and most suji, but leave middle circles open.
fn discard_most_suji(client: &mut CpuClient, player: Wind) {
    for tile in [
        Tile::S2,
        Tile::S4,
        Tile::S5,
        Tile::S6,
        Tile::M4,
        Tile::M5,
        Tile::M6,
    ] {
        client.handle_event(&ServerEvent::TileDiscarded {
            player,
            tile: Tile::new(tile),
            is_tsumogiri: false,
            hand_index: None,
        });
    }
}

fn late_draw_event(tile: u32, remaining_tiles: usize, can_riichi: bool) -> ServerEvent {
    ServerEvent::TileDrawn {
        tile: Tile::new(tile),
        remaining_tiles,
        can_tsumo: false,
        can_riichi,
        is_furiten: false,
    }
}

/// Three pons, enough to count as a threat without a riichi (#180).
fn three_pons() -> Vec<Meld> {
    [Tile::Z5, Tile::M1, Tile::S9]
        .map(|tile| Meld {
            tiles: vec![Tile::new(tile); 3],
            category: MeldType::Pon,
            from: MeldFrom::Unknown,
            called_tile: Some(Tile::new(tile)),
        })
        .into()
}

#[test]
fn test_strong_declares_a_late_cheap_riichi() {
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let declares = |config: &CpuConfig, riichis, remaining| {
        let mut client = late_cheap_tenpai(config.clone(), riichis);
        let action = client.handle_event(&late_draw_event(Tile::Z4, remaining, true));
        matches!(action, Some(ClientAction::Riichi { .. }))
    };
    assert!(declares(&strong, 0, 28));
    assert!(declares(&strong, 1, 28));
    // Two riichis, or few draws left, hold a balanced CPU back.
    assert!(!declares(&strong, 2, 28));
    assert!(!declares(&strong, 0, 8));

    let normal = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    assert!(!declares(&normal, 0, 28));
}

#[test]
fn test_strong_keeps_a_cheap_tenpai_against_one_riichi() {
    let keeps = |config: &CpuConfig, riichis, melded: bool| {
        let mut client = late_cheap_tenpai(config.clone(), riichis);
        if melded {
            client.state.player_melds[3] = three_pons();
        }
        // No discard of the riichi players makes 5p any safer.
        let action = client.handle_event(&late_draw_event(Tile::P5, 28, false));
        matches!(action, Some(ClientAction::Discard { tile: None }))
    };
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::PointsAtRisk);
    let without = strong
        .clone()
        .without_group(HeuristicGroup::CheapTenpaiPush);
    assert!(keeps(&strong, 1, false));
    assert!(!keeps(&without, 1, false));
    // A second threat next to the riichi folds the hand.
    assert!(!keeps(&strong, 1, true));
    // Review of #475: two riichis put 2,000 points on the table, for which
    // #191 keeps the hand with or without this group.
    assert!(keeps(&strong, 2, false));
    assert!(keeps(&without, 2, false));

    let defensive = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Defensive);
    assert!(!keeps(&defensive, 1, false));
    let normal = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    assert!(!keeps(&normal, 1, false));
}

#[test]
fn test_late_cheap_riichi_comes_before_the_fold_against_two_threats() {
    // Review of #475: a riichi is decided before the fold, so where the hand
    // can still declare one, three melds next to a riichi do not stop it.
    let action = |config: CpuConfig, can_riichi| {
        let mut client = late_cheap_tenpai(config, 1);
        client.state.player_melds[3] = three_pons();
        client.handle_event(&late_draw_event(Tile::P5, 28, can_riichi))
    };
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    assert!(matches!(
        action(strong.clone(), true),
        Some(ClientAction::Riichi { tile: None })
    ));
    // It folds without the chance to declare, or without the group.
    let without = strong
        .clone()
        .without_group(HeuristicGroup::LateCheapRiichi);
    for folded in [action(strong, false), action(without, true)] {
        let tile = discarded_tile(&folded).expect("expected a fold from the hand");
        assert_eq!(tile.get(), Tile::S2);
    }
}

#[test]
fn test_cheap_tenpai_push_needs_a_riichi() {
    // Review of #475: an opponent with three melds is a threat too, but the
    // group is for a riichi, and leaves the fold against melds alone.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(
        Wind::South,
        types(&[
            Tile::M6,
            Tile::M8,
            Tile::P4,
            Tile::P5,
            Tile::P6,
            Tile::S2,
            Tile::S2,
            Tile::S4,
            Tile::S5,
            Tile::S6,
        ]),
    ));
    client.state.player_melds[1] = vec![Meld {
        tiles: types(&[Tile::M2, Tile::M3, Tile::M4]),
        category: MeldType::Chi,
        from: MeldFrom::Previous,
        called_tile: Some(Tile::new(Tile::M2)),
    }];
    client.state.player_melds[2] = three_pons();
    discard_most_suji(&mut client, Wind::West);
    let action = client.handle_event(&late_draw_event(Tile::P5, 28, false));
    let tile = discarded_tile(&action).expect("expected a fold from the hand");
    assert_eq!(tile.get(), Tile::M6);
}

#[test]
fn test_folds_against_three_meld_opponent() {
    // #180: an opponent with three melds counts as likely tenpai even
    // without riichi; a far hand folds from genbutsu.
    let hand = vec![
        Tile::new(Tile::M1),
        Tile::new(Tile::M2),
        Tile::new(Tile::M3),
        Tile::new(Tile::S1),
        Tile::new(Tile::S2),
        Tile::new(Tile::S3),
        Tile::new(Tile::Z3),
        Tile::new(Tile::Z3),
        Tile::new(Tile::P2),
        Tile::new(Tile::P5),
        Tile::new(Tile::P9),
        Tile::new(Tile::S9),
        Tile::new(Tile::M9),
    ];
    let melds = vec![
        Meld {
            tiles: vec![
                Tile::new(Tile::M4),
                Tile::new(Tile::M5),
                Tile::new(Tile::M6),
            ],
            category: MeldType::Chi,
            from: MeldFrom::Previous,
            called_tile: Some(Tile::new(Tile::M4)),
        },
        Meld {
            tiles: vec![Tile::new(Tile::P7); 3],
            category: MeldType::Pon,
            from: MeldFrom::Unknown,
            called_tile: Some(Tile::new(Tile::P7)),
        },
        Meld {
            tiles: vec![Tile::new(Tile::S6); 3],
            category: MeldType::Pon,
            from: MeldFrom::Unknown,
            called_tile: Some(Tile::new(Tile::S6)),
        },
    ];

    // South has three melds and has discarded Z3.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::East, hand.clone()));
    client.state.player_melds[1] = melds.clone();
    client.handle_event(&ServerEvent::TileDiscarded {
        player: Wind::South,
        tile: Tile::new(Tile::Z3),
        is_tsumogiri: false,
        hand_index: None,
    });
    let action = client.handle_event(&draw_event(Tile::M5));
    let tile = discarded_tile(&action).expect("expected a hand discard");
    assert_eq!(
        tile.get(),
        Tile::Z3,
        "the CPU should fully fold against an opponent with three melds, starting with safe Z3"
    );

    // Heuristics off: melds are not a threat; normal discard.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced).without_heuristics();
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::East, hand));
    client.state.player_melds[1] = melds;
    client.handle_event(&ServerEvent::TileDiscarded {
        player: Wind::South,
        tile: Tile::new(Tile::Z3),
        is_tsumogiri: false,
        hand_index: None,
    });
    let action = client.handle_event(&draw_event(Tile::M5));
    if let Some(t) = discarded_tile(&action) {
        assert_ne!(
            t.get(),
            Tile::Z3,
            "with heuristics disabled, a safe pair should not be broken"
        );
    }
}

#[test]
fn test_six_block_hand_dismantles_dead_kanchan_first() {
    // #149/#151/#153 together: in a six-block hand
    // (M234 S789 Z5Z5 P1P2 S2S4 P78), the S2S4 closed shape killed by
    // three visible S3 goes first; the two-sided P78 and the only pair
    // Z5Z5 are protected.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(
        Wind::South,
        vec![
            Tile::new(Tile::M2),
            Tile::new(Tile::M3),
            Tile::new(Tile::M4),
            Tile::new(Tile::S7),
            Tile::new(Tile::S8),
            Tile::new(Tile::S9),
            Tile::new(Tile::Z5),
            Tile::new(Tile::Z5),
            Tile::new(Tile::P1),
            Tile::new(Tile::P2),
            Tile::new(Tile::S2),
            Tile::new(Tile::S4),
            Tile::new(Tile::P7),
        ],
    ));
    // Three S3 on the table kill the S2S4 shape.
    for _ in 0..3 {
        client.handle_event(&ServerEvent::TileDiscarded {
            player: Wind::West,
            tile: Tile::new(Tile::S3),
            is_tsumogiri: true,
            hand_index: None,
        });
    }
    let action = client.handle_event(&draw_event(Tile::P8));

    let tile = discarded_tile(&action).expect("expected a hand discard");
    assert!(
        tile.get() == Tile::S2 || tile.get() == Tile::S4,
        "the dead closed wait (S2S4) should be discarded, got {tile:?}"
    );
}

/// Builds a 14-tile deal with n orphan kinds padded with inside tiles.
fn orphan_rich_hand(kinds: usize) -> Vec<Tile> {
    let orphan_types = [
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
    let fillers = [Tile::M4, Tile::P5, Tile::S6, Tile::M6, Tile::P3];
    let mut hand: Vec<Tile> = orphan_types
        .iter()
        .take(kinds)
        .map(|&t| Tile::new(t))
        .collect();
    hand.extend(fillers.iter().take(13 - kinds).map(|&t| Tile::new(t)));
    hand
}

fn nine_terminals_action(
    config: CpuConfig,
    hand: Vec<Tile>,
    scores: [i32; 4],
) -> Option<ClientAction> {
    let mut client = CpuClient::new(config);
    client.handle_event(&ServerEvent::GameStarted {
        seat_wind: Wind::East,
        hand,
        scores,
        round_wind: Wind::East,
        dora_indicators: vec![],
        round_number: 0,
        total_rounds: 4,
        honba: 0,
        riichi_sticks: 0,
        three_player: false,
        nuki_dora: false,
    });
    client.handle_event(&ServerEvent::TileDrawn {
        tile: Tile::new(Tile::S5),
        remaining_tiles: 69,
        can_tsumo: false,
        can_riichi: false,
        is_furiten: false,
    });
    client.handle_event(&ServerEvent::NineTerminalsAvailable)
}

#[test]
fn test_kokushi_hand_keeps_orphans() {
    // #160: with ten orphan kinds, keep the orphans and discard inside
    // tiles. Without the route lock the standard-form shanten would pull
    // an orphan discard.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(Wind::East, orphan_rich_hand(10)));
    let action = client.handle_event(&draw_event(Tile::P6));

    let tile = discarded_tile(&action);
    // Tsumogiri (P6) or any inside-tile discard is correct.
    if let Some(t) = tile {
        assert!(
            !t.is_1_9_honour(),
            "the Thirteen Orphans route should not discard a terminal or honour, got {t:?}"
        );
    }
}

#[test]
fn test_nine_terminals_continues_with_ten_kinds() {
    // #160: ten orphan kinds continue regardless of personality.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let action = nine_terminals_action(config, orphan_rich_hand(10), [25000; 4]);
    assert!(matches!(
        action,
        Some(ClientAction::NineTerminals { declare: false })
    ));
}

#[test]
fn test_nine_terminals_nine_kinds_depends_on_situation() {
    // 9 kinds: a flat-score Balanced declares the draw.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let action = nine_terminals_action(config, orphan_rich_hand(9), [25000; 4]);
    assert!(matches!(
        action,
        Some(ClientAction::NineTerminals { declare: true })
    ));

    // 9 kinds: HighValue continues for the orphans.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::HighValue);
    let action = nine_terminals_action(config, orphan_rich_hand(9), [25000; 4]);
    assert!(matches!(
        action,
        Some(ClientAction::NineTerminals { declare: false })
    ));

    // 9 kinds: far behind (#159) even Balanced continues.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let action = nine_terminals_action(config, orphan_rich_hand(9), [8000, 42000, 25000, 25000]);
    assert!(matches!(
        action,
        Some(ClientAction::NineTerminals { declare: false })
    ));
}

#[test]
fn test_strong_takes_the_nine_terminals_draw_with_nine_kinds() {
    // TenOrphanKinds: nine kinds are too few to play on, however far behind,
    // but for a high-value CPU.
    let declares = |personality, kinds| {
        let config = CpuConfig::new(CpuLevel::Strong, personality);
        let scores = [8000, 42000, 25000, 25000];
        let action = nine_terminals_action(config, orphan_rich_hand(kinds), scores);
        matches!(action, Some(ClientAction::NineTerminals { declare: true }))
    };
    assert!(declares(CpuPersonality::Balanced, 9));
    assert!(!declares(CpuPersonality::Balanced, 10));
    assert!(!declares(CpuPersonality::HighValue, 9));
}

#[test]
fn test_strong_builds_a_standard_hand_with_eight_orphan_kinds() {
    let hand = types(&[
        Tile::M1,
        Tile::M4,
        Tile::M5,
        Tile::M9,
        Tile::P1,
        Tile::P5,
        Tile::P6,
        Tile::P9,
        Tile::S1,
        Tile::S5,
        Tile::S9,
        Tile::Z1,
        Tile::Z2,
    ]);
    let keeps_orphans = |level| {
        let mut client = CpuClient::new(CpuConfig::new(level, CpuPersonality::Balanced));
        client.handle_event(&game_started_event(Wind::West, hand.clone()));
        let action = client.handle_event(&draw_event(Tile::S6));
        thrown_tile(&action, Tile::S6).is_some_and(|t| !Tile::new(t).is_1_9_honour())
    };
    assert!(keeps_orphans(CpuLevel::Normal));
    assert!(!keeps_orphans(CpuLevel::Strong));
}

#[test]
fn test_nine_terminals_without_heuristics_uses_personality() {
    // Heuristics off: legacy, only HighValue continues.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::HighValue).without_heuristics();
    let action = nine_terminals_action(config, orphan_rich_hand(9), [25000; 4]);
    assert!(matches!(
        action,
        Some(ClientAction::NineTerminals { declare: false })
    ));

    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced).without_heuristics();
    let action = nine_terminals_action(config, orphan_rich_hand(10), [25000; 4]);
    assert!(matches!(
        action,
        Some(ClientAction::NineTerminals { declare: true })
    ));
}

#[test]
fn test_handle_event_returns_none_for_non_actionable() {
    // Discards, other players' draws etc. require no action.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    let events = [
        ServerEvent::TileDiscarded {
            player: Wind::South,
            tile: Tile::new(Tile::M1),
            is_tsumogiri: false,
            hand_index: None,
        },
        ServerEvent::OtherPlayerDrew {
            player: Wind::South,
            remaining_tiles: 50,
        },
        ServerEvent::PlayerRiichi {
            player: Wind::South,
            scores: [25000; 4],
            riichi_sticks: 1,
        },
    ];

    for event in &events {
        assert!(
            client.handle_event(event).is_none(),
            "expected None for {event:?}"
        );
    }
}

#[test]
fn test_pass_when_chi_only_and_high_value() {
    // HighValue never calls chii: Pass.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::HighValue);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(
        Wind::South,
        vec![
            Tile::new(Tile::M2),
            Tile::new(Tile::M3),
            Tile::new(Tile::P4),
            Tile::new(Tile::P5),
            Tile::new(Tile::P6),
            Tile::new(Tile::S7),
            Tile::new(Tile::S8),
            Tile::new(Tile::S9),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z2),
            Tile::new(Tile::Z2),
        ],
    ));

    let action = client.handle_event(&ServerEvent::CallAvailable {
        tile: Tile::new(Tile::M1),
        discarder: Wind::East,
        calls: vec![AvailableCall::Chi {
            options: vec![[Tile::new(Tile::M2), Tile::new(Tile::M3)]],
        }],
    });

    assert!(matches!(action, Some(ClientAction::Pass)));
}

#[test]
fn test_pon_yakuhai_normal_level() {
    // A value-honour pon that lowers shanten is taken even at Normal.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    // 1-shanten with two Z5: M123+P456+S789 complete, Z5Z5 head,
    // Z2Z3 floaters; the Z5 pon drops 1 -> 0.
    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::Z5),
            Tile::new(Tile::Z5),
            Tile::new(Tile::M1),
            Tile::new(Tile::M2),
            Tile::new(Tile::M3),
            Tile::new(Tile::P4),
            Tile::new(Tile::P5),
            Tile::new(Tile::P6),
            Tile::new(Tile::S7),
            Tile::new(Tile::S8),
            Tile::new(Tile::S9),
            Tile::new(Tile::Z2),
            Tile::new(Tile::Z3),
        ],
    ));

    let action = client.handle_event(&ServerEvent::CallAvailable {
        tile: Tile::new(Tile::Z5),
        discarder: Wind::South,
        calls: vec![AvailableCall::Pon {
            options: vec![[Tile::new(Tile::Z5), Tile::new(Tile::Z5)]],
        }],
    });

    assert!(matches!(action, Some(ClientAction::Pon { .. })));
}

#[test]
fn test_pon_not_called_when_shanten_does_not_decrease() {
    // A pon that does not lower shanten is passed. At a Thirteen Orphans
    // tenpai (13 orphans + pair) the shanten is 0, but a Z5 pon opens the
    // hand and the shanten jumps.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    // 12 orphan kinds + two Z5: an orphans tenpai that a pon would ruin.
    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::M1),
            Tile::new(Tile::M9),
            Tile::new(Tile::P1),
            Tile::new(Tile::P9),
            Tile::new(Tile::S1),
            Tile::new(Tile::S9),
            Tile::new(Tile::Z1),
            Tile::new(Tile::Z2),
            Tile::new(Tile::Z3),
            Tile::new(Tile::Z4),
            Tile::new(Tile::Z5),
            Tile::new(Tile::Z5),
            Tile::new(Tile::Z7),
        ],
    ));

    let action = client.handle_event(&ServerEvent::CallAvailable {
        tile: Tile::new(Tile::Z5),
        discarder: Wind::South,
        calls: vec![AvailableCall::Pon {
            options: vec![[Tile::new(Tile::Z5), Tile::new(Tile::Z5)]],
        }],
    });

    assert!(matches!(action, Some(ClientAction::Pass)));
}

/// Shared hand offering a yakuless call: an M9 pon lowers the shanten
/// but leaves no yaku. The floaters are guest winds (Z3/Z4, not value
/// honours for South) to prevent accidental tenpai via suit
/// re-decomposition.
fn yakuless_pon_hand() -> Vec<Tile> {
    vec![
        Tile::new(Tile::M2),
        Tile::new(Tile::M3),
        Tile::new(Tile::M4),
        Tile::new(Tile::P3),
        Tile::new(Tile::P4),
        Tile::new(Tile::P5),
        Tile::new(Tile::S4),
        Tile::new(Tile::S5),
        Tile::new(Tile::S6),
        Tile::new(Tile::M9),
        Tile::new(Tile::M9),
        Tile::new(Tile::Z3),
        Tile::new(Tile::Z4),
    ]
}

fn pon_call_event(tile_type: u32) -> ServerEvent {
    ServerEvent::CallAvailable {
        tile: Tile::new(tile_type),
        discarder: Wind::East,
        calls: vec![AvailableCall::Pon {
            options: vec![[Tile::new(tile_type), Tile::new(tile_type)]],
        }],
    }
}

#[test]
fn test_pass_on_yakuless_pon() {
    // #162: a call with no yaku prospect is declined even if it
    // lowers the shanten.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(Wind::South, yakuless_pon_hand()));
    let action = client.handle_event(&pon_call_event(Tile::M9));

    assert!(matches!(action, Some(ClientAction::Pass)));
}

#[test]
fn test_yakuless_pon_called_without_heuristics() {
    // Heuristics off: legacy calls (the A/B baseline).
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced).without_heuristics();
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(Wind::South, yakuless_pon_hand()));
    let action = client.handle_event(&pon_call_event(Tile::M9));

    assert!(matches!(action, Some(ClientAction::Pon { .. })));
}

#[test]
fn test_weak_level_also_avoids_yakuless_pon() {
    // #162 is weak+: even Weak declines yakuless calls.
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(Wind::South, yakuless_pon_hand()));
    let action = client.handle_event(&pon_call_event(Tile::M9));

    assert!(matches!(action, Some(ClientAction::Pass)));
}

#[test]
fn test_high_value_pons_yakuhai() {
    // #163: value-honour pair pons ignore call aggressiveness.
    let hand = vec![
        Tile::new(Tile::Z5),
        Tile::new(Tile::Z5),
        Tile::new(Tile::M2),
        Tile::new(Tile::M3),
        Tile::new(Tile::M4),
        Tile::new(Tile::P4),
        Tile::new(Tile::P5),
        Tile::new(Tile::P6),
        Tile::new(Tile::S2),
        Tile::new(Tile::S2),
        Tile::new(Tile::M7),
        Tile::new(Tile::M8),
        Tile::new(Tile::S9),
    ];

    // HighValue (aggressiveness 0.2) used to decline even value honours.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::HighValue);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::South, hand.clone()));
    let action = client.handle_event(&pon_call_event(Tile::Z5));
    assert!(matches!(action, Some(ClientAction::Pon { .. })));

    // Heuristics off: legacy passes.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::HighValue).without_heuristics();
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::South, hand));
    let action = client.handle_event(&pon_call_event(Tile::Z5));
    assert!(matches!(action, Some(ClientAction::Pass)));
}

/// 689m 124p 12368s and an East pair: the pair is the head, so an East pon
/// keeps the hand two steps from tenpai, but secures its yaku.
const EAST_HEAD_TWO_STEPS: [u32; 13] = [
    Tile::M6,
    Tile::M8,
    Tile::M9,
    Tile::P1,
    Tile::P2,
    Tile::P4,
    Tile::S1,
    Tile::S2,
    Tile::S3,
    Tile::S6,
    Tile::S8,
    Tile::Z1,
    Tile::Z1,
];

#[test]
fn test_strong_pons_a_value_honour_that_keeps_the_distance() {
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let pons = |config: &CpuConfig, hand: &[u32], tile: u32| {
        offered(config.clone(), hand, tile).should_pon()
    };
    assert!(pons(&strong, &EAST_HEAD_TWO_STEPS, Tile::Z1));
    let without = strong.clone().without_group(HeuristicGroup::WorthwhilePon);
    assert!(!pons(&without, &EAST_HEAD_TWO_STEPS, Tile::Z1));
    for level in [CpuLevel::Weak, CpuLevel::Normal] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        assert!(!pons(&config, &EAST_HEAD_TWO_STEPS, Tile::Z1), "{level:?}");
    }

    // Not against a riichi.
    let mut threatened = offered(strong.clone(), &EAST_HEAD_TWO_STEPS, Tile::Z1);
    threatened.state.player_riichi[2] = true;
    assert!(!threatened.should_pon());

    // Nor for fewer points: 5789m 45789p 78s and a White pair, where the pon
    // gives up the riichi for a cheap hand.
    let riichi_hand = [
        Tile::M5,
        Tile::M7,
        Tile::M8,
        Tile::M9,
        Tile::P4,
        Tile::P5,
        Tile::P7,
        Tile::P8,
        Tile::P9,
        Tile::S7,
        Tile::S8,
        Tile::Z5,
        Tile::Z5,
    ];
    assert!(!pons(&strong, &riichi_hand, Tile::Z5));
    // Nor for a pair of a wind that is no value honour.
    let mut norths = EAST_HEAD_TWO_STEPS;
    norths[11..].fill(Tile::Z4);
    assert!(!pons(&strong, &norths, Tile::Z4));
}

/// 36m 227p 13445s, an East pair and a Red: three steps from tenpai with an East
/// pon or without.
const EAST_PAIR_THREE_STEPS: [u32; 13] = [
    Tile::M3,
    Tile::M6,
    Tile::P2,
    Tile::P2,
    Tile::P7,
    Tile::S1,
    Tile::S3,
    Tile::S4,
    Tile::S4,
    Tile::S5,
    Tile::Z1,
    Tile::Z1,
    Tile::Z7,
];

#[test]
fn test_far_from_tenpai_only_a_cpu_that_calls_pons_for_the_yaku_alone() {
    for (personality, expected) in [
        (CpuPersonality::Balanced, true),
        (CpuPersonality::Speedy, true),
        (CpuPersonality::HighValue, false),
        (CpuPersonality::Defensive, false),
    ] {
        let config = CpuConfig::new(CpuLevel::Strong, personality);
        let pons = offered(config, &EAST_PAIR_THREE_STEPS, Tile::Z1).should_pon();
        assert_eq!(pons, expected, "{personality:?}");
    }

    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    // Not with three Whites, which secure the yaku already: 22m 8m 3479p 37s
    // East, three steps with the fourth or without.
    let three_whites = [
        Tile::M2,
        Tile::M2,
        Tile::M8,
        Tile::P3,
        Tile::P4,
        Tile::P7,
        Tile::P9,
        Tile::S3,
        Tile::S7,
        Tile::Z1,
        Tile::Z5,
        Tile::Z5,
        Tile::Z5,
    ];
    assert!(!offered(strong.clone(), &three_whites, Tile::Z5).should_pon());
    // Nor farther away: 233m 59p 69s, South, North and pairs of East and White
    // are three steps from Seven Pairs, four with the pon.
    let three_pairs = [
        Tile::M2,
        Tile::M3,
        Tile::M3,
        Tile::P5,
        Tile::P9,
        Tile::S6,
        Tile::S9,
        Tile::Z1,
        Tile::Z1,
        Tile::Z2,
        Tile::Z4,
        Tile::Z5,
        Tile::Z5,
    ];
    assert!(!offered(strong, &three_pairs, Tile::Z5).should_pon());
}

/// 11447m 22p 58s and pairs of East and White, one step from Seven Pairs. An
/// East pon leaves it two steps from the standard form.
const FIVE_PAIRS_WITH_EAST: [u32; 13] = [
    Tile::M1,
    Tile::M1,
    Tile::M4,
    Tile::M4,
    Tile::M7,
    Tile::P2,
    Tile::P2,
    Tile::S5,
    Tile::S8,
    Tile::Z1,
    Tile::Z1,
    Tile::Z5,
    Tile::Z5,
];

#[test]
fn test_worthwhile_pon_leaves_seven_pairs_two_steps_at_most() {
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let pons = |hand: [u32; 13]| offered(strong.clone(), &hand, Tile::Z1).should_pon();
    // PR #477 review: 1147m 225p 58s and pairs of East and White, two steps
    // from Seven Pairs. The pon leaves three, deeper than the points to expect
    // are searched.
    let four_pairs = [
        Tile::M1,
        Tile::M1,
        Tile::M4,
        Tile::M7,
        Tile::P2,
        Tile::P2,
        Tile::P5,
        Tile::S5,
        Tile::S8,
        Tile::Z1,
        Tile::Z1,
        Tile::Z5,
        Tile::Z5,
    ];
    assert!(!pons(four_pairs));
    // One step from Seven Pairs, the pon leaves two. It can expect more points
    // all the same, and made more when played out.
    assert!(pons(FIVE_PAIRS_WITH_EAST));
}

#[test]
fn test_worthwhile_pon_needs_the_turns_to_win() {
    // PR #477 review: with one tile left, both hands could expect nothing, so
    // the pon passed as no loss. It gave up the last draw, which makes the five
    // pairs tenpai.
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let pons = |hand: [u32; 13], left: usize| {
        let mut client = offered(strong.clone(), &hand, Tile::Z1);
        client.state.remaining_tiles = left;
        client.should_pon()
    };
    // Two steps from tenpai after the pon, the hand wins on the third turn at
    // the earliest; three steps away, on the fourth.
    for (hand, least) in [
        (FIVE_PAIRS_WITH_EAST, 12),
        (EAST_HEAD_TWO_STEPS, 12),
        (EAST_PAIR_THREE_STEPS, 16),
    ] {
        for left in [1, 4, least - 1] {
            assert!(!pons(hand, left), "{hand:?}, {left}");
        }
        assert!(pons(hand, least + 8), "{hand:?}");
    }
}

#[test]
fn test_worthwhile_pon_has_a_say_only_where_the_pon_is_made() {
    let pon = |aim: Option<aim::Aim>| {
        let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
            .with_group(HeuristicGroup::FormAim);
        let mut client = offered(config, &EAST_HEAD_TWO_STEPS, Tile::Z1);
        client.state.aim = aim;
        take_applied_groups();
        let pons = client.should_pon();
        let worth = group_bit(HeuristicGroup::WorthwhilePon);
        (pons, take_applied_groups() & worth != 0)
    };
    assert_eq!(pon(None), (true, true));
    // The points speak for it all the same, but it would end the aim.
    assert_eq!(pon(Some(aim::Aim::SevenPairs)), (false, false));
}

#[test]
fn test_no_pon_that_ends_thirteen_orphans() {
    // Nine orphan kinds with a White pair, three steps from Thirteen Orphans.
    let orphans = [
        Tile::M1,
        Tile::M9,
        Tile::P1,
        Tile::P9,
        Tile::S1,
        Tile::S9,
        Tile::Z1,
        Tile::Z2,
        Tile::Z5,
        Tile::Z5,
        Tile::M5,
        Tile::S5,
        Tile::P5,
    ];
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    assert!(!offered(strong, &orphans, Tile::Z5).should_pon());
}

fn chi_call_event(tile_type: u32, hand_tiles: [u32; 2]) -> ServerEvent {
    ServerEvent::CallAvailable {
        tile: Tile::new(tile_type),
        discarder: Wind::East,
        calls: vec![AvailableCall::Chi {
            options: vec![[Tile::new(hand_tiles[0]), Tile::new(hand_tiles[1])]],
        }],
    }
}

#[test]
fn test_kuitan_chi_requires_simple_centered_hand() {
    // #164 (normal+): no kuitan chii from a hand still holding
    // three orphans.
    let hand = vec![
        Tile::new(Tile::M2),
        Tile::new(Tile::M3),
        Tile::new(Tile::M9),
        Tile::new(Tile::P9),
        Tile::new(Tile::S9),
        Tile::new(Tile::P4),
        Tile::new(Tile::P5),
        Tile::new(Tile::S6),
        Tile::new(Tile::S7),
        Tile::new(Tile::P2),
        Tile::new(Tile::S2),
        Tile::new(Tile::M6),
        Tile::new(Tile::P7),
    ];

    // Normal: no prospect under the strict rule - pass.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::South, hand.clone()));
    let action = client.handle_event(&chi_call_event(Tile::M4, [Tile::M2, Tile::M3]));
    assert!(matches!(action, Some(ClientAction::Pass)));

    // Weak: the loose rule (<=3 orphans) still calls.
    let config = CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::South, hand));
    let action = client.handle_event(&chi_call_event(Tile::M4, [Tile::M2, Tile::M3]));
    assert!(matches!(action, Some(ClientAction::Chi { .. })));
}

#[test]
fn test_cheap_distant_chi_suppressed() {
    // #165: a non-dealer avoids value-less calls above 2-shanten.
    let hand = vec![
        Tile::new(Tile::M2),
        Tile::new(Tile::M3),
        Tile::new(Tile::P4),
        Tile::new(Tile::P5),
        Tile::new(Tile::S5),
        Tile::new(Tile::S6),
        Tile::new(Tile::P7),
        Tile::new(Tile::P8),
        Tile::new(Tile::S2),
        Tile::new(Tile::S3),
        Tile::new(Tile::M7),
        Tile::new(Tile::M8),
        Tile::new(Tile::S8),
    ];

    // No dora: cheap and distant - pass.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&ServerEvent::GameStarted {
        seat_wind: Wind::South,
        hand: hand.clone(),
        scores: [25000; 4],
        round_wind: Wind::East,
        dora_indicators: vec![Tile::new(Tile::Z5)], // the dora (Green) is not in hand
        round_number: 0,
        total_rounds: 4,
        honba: 0,
        riichi_sticks: 0,
        three_player: false,
        nuki_dora: false,
    });
    let action = client.handle_event(&chi_call_event(Tile::M4, [Tile::M2, Tile::M3]));
    assert!(matches!(action, Some(ClientAction::Pass)));

    // Two dora give a value prospect: call, if DistantCall lets it.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::DistantCall);
    let mut client = CpuClient::new(config);
    client.handle_event(&ServerEvent::GameStarted {
        seat_wind: Wind::South,
        hand,
        scores: [25000; 4],
        round_wind: Wind::East,
        dora_indicators: vec![Tile::new(Tile::P6)], // dora is P7 (held twice)
        round_number: 0,
        total_rounds: 4,
        honba: 0,
        riichi_sticks: 0,
        three_player: false,
        nuki_dora: false,
    });
    let action = client.handle_event(&chi_call_event(Tile::M4, [Tile::M2, Tile::M3]));
    assert!(matches!(action, Some(ClientAction::Chi { .. })));
}

#[test]
fn test_toitoi_pon_requires_four_blocks() {
    // #157: toitoi pons need melds + pairs/triplets >= 4 blocks.
    let s9_pon = Meld {
        tiles: vec![Tile::new(Tile::S9); 3],
        category: MeldType::Pon,
        from: MeldFrom::Unknown,
        called_tile: Some(Tile::new(Tile::S9)),
    };

    // Three blocks (1 meld + M9M9 + P1P1): the M9 pon has no prospect - pass.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::M9),
            Tile::new(Tile::M9),
            Tile::new(Tile::P1),
            Tile::new(Tile::P1),
            Tile::new(Tile::P4),
            Tile::new(Tile::M2),
            Tile::new(Tile::S3),
            Tile::new(Tile::M6),
            Tile::new(Tile::P7),
            Tile::new(Tile::S5),
        ],
    ));
    client.state.player_melds[0] = vec![s9_pon.clone()];
    let action = client.handle_event(&pon_call_event(Tile::M9));
    assert!(matches!(action, Some(ClientAction::Pass)));

    // Five blocks (1 meld + 4 pairs): toitoi prospect - call.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(
        Wind::East,
        vec![
            Tile::new(Tile::M9),
            Tile::new(Tile::M9),
            Tile::new(Tile::P1),
            Tile::new(Tile::P1),
            Tile::new(Tile::S3),
            Tile::new(Tile::S3),
            Tile::new(Tile::P6),
            Tile::new(Tile::P6),
            Tile::new(Tile::M2),
            Tile::new(Tile::S5),
        ],
    ));
    client.state.player_melds[0] = vec![s9_pon];
    let action = client.handle_event(&pon_call_event(Tile::M9));
    assert!(matches!(action, Some(ClientAction::Pon { .. })));
}

#[test]
fn test_pass_on_pon_leading_to_naked_tanki() {
    // #166: never pon into a fourth meld (bare pair).
    let hand = vec![
        Tile::new(Tile::S3),
        Tile::new(Tile::S3),
        Tile::new(Tile::M5),
        Tile::new(Tile::M9),
    ];
    let melds = vec![
        Meld {
            tiles: vec![
                Tile::new(Tile::M1),
                Tile::new(Tile::M2),
                Tile::new(Tile::M3),
            ],
            category: MeldType::Chi,
            from: MeldFrom::Previous,
            called_tile: Some(Tile::new(Tile::M1)),
        },
        Meld {
            tiles: vec![Tile::new(Tile::P5); 3],
            category: MeldType::Pon,
            from: MeldFrom::Unknown,
            called_tile: Some(Tile::new(Tile::P5)),
        },
        Meld {
            tiles: vec![Tile::new(Tile::S9); 3],
            category: MeldType::Pon,
            from: MeldFrom::Unknown,
            called_tile: Some(Tile::new(Tile::S9)),
        },
    ];

    // Heuristics on: pass.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::East, hand.clone()));
    client.state.player_melds[0] = melds.clone();
    let action = client.handle_event(&pon_call_event(Tile::S3));
    assert!(matches!(action, Some(ClientAction::Pass)));

    // Heuristics off: legacy calls.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced).without_heuristics();
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::East, hand));
    client.state.player_melds[0] = melds;
    let action = client.handle_event(&pon_call_event(Tile::S3));
    assert!(matches!(action, Some(ClientAction::Pon { .. })));
}

#[test]
fn test_normal_level_avoids_hand_breaking_ankan() {
    // #167 (normal+): never kan when it breaks the hand.
    let hand = vec![
        Tile::new(Tile::M2),
        Tile::new(Tile::M3),
        Tile::new(Tile::M4),
        Tile::new(Tile::P2),
        Tile::new(Tile::P3),
        Tile::new(Tile::P4),
        Tile::new(Tile::S4),
        Tile::new(Tile::S5),
        Tile::new(Tile::S5),
        Tile::new(Tile::S5),
        Tile::new(Tile::S6),
        Tile::new(Tile::Z1),
        Tile::new(Tile::Z3),
    ];
    let draw_event = ServerEvent::TileDrawn {
        tile: Tile::new(Tile::S5),
        remaining_tiles: 40,
        can_tsumo: false,
        can_riichi: false,
        is_furiten: false,
    };

    // Heuristics on: the four S5 serve S456+S555, so discard instead.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::East, hand.clone()));
    let action = client.handle_event(&draw_event);
    assert!(
        matches!(action, Some(ClientAction::Discard { .. })),
        "expected discard instead of hand-breaking kan, got {action:?}"
    );

    // Heuristics off: legacy Normal kans anyway.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced).without_heuristics();
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::East, hand));
    let action = client.handle_event(&draw_event);
    assert!(matches!(action, Some(ClientAction::Kan { .. })));
}

#[test]
fn test_ankan_suppressed_during_opponent_riichi() {
    // #167: under a riichi, only a tenpai-preserving kan is made.
    let hand = vec![
        Tile::new(Tile::M2),
        Tile::new(Tile::M3),
        Tile::new(Tile::M4),
        Tile::new(Tile::M6),
        Tile::new(Tile::M7),
        Tile::new(Tile::S3),
        Tile::new(Tile::S3),
        Tile::new(Tile::P2),
        Tile::new(Tile::P2),
        Tile::new(Tile::P2),
        Tile::new(Tile::P2),
        Tile::new(Tile::Z1),
        Tile::new(Tile::Z2),
    ];
    let draw_event = ServerEvent::TileDrawn {
        tile: Tile::new(Tile::M5),
        remaining_tiles: 40,
        can_tsumo: false,
        can_riichi: false,
        is_furiten: false,
    };

    // No riichi: the shanten-preserving kan happens.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::East, hand.clone()));
    let action = client.handle_event(&draw_event);
    assert!(matches!(action, Some(ClientAction::Kan { .. })));

    // With a riichi and no tenpai after: no kan.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::East, hand));
    client.handle_event(&ServerEvent::PlayerRiichi {
        player: Wind::West,
        scores: [25000, 25000, 24000, 25000],
        riichi_sticks: 1,
    });
    let action = client.handle_event(&draw_event);
    assert!(
        matches!(action, Some(ClientAction::Discard { .. })),
        "expected discard instead of kan during opponent riichi, got {action:?}"
    );
}

#[test]
fn test_pass_when_daiminkan_only_non_strong_high_value() {
    // Called quads: everyone but Strong+HighValue passes.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);

    client.handle_event(&game_started_event(Wind::South, vec![]));

    let action = client.handle_event(&ServerEvent::CallAvailable {
        tile: Tile::new(Tile::M1),
        discarder: Wind::East,
        calls: vec![AvailableCall::Daiminkan],
    });

    assert!(matches!(action, Some(ClientAction::Pass)));
}

/// shuffle_cpu_configs must permute without altering the configs.
#[test]
fn test_shuffle_cpu_configs_preserves_configs() {
    let original = [
        CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced),
        CpuConfig::new(CpuLevel::Normal, CpuPersonality::Speedy),
        CpuConfig::new(CpuLevel::Strong, CpuPersonality::HighValue),
    ];

    let mut configs = original.clone();
    shuffle_cpu_configs(&mut configs);

    // The multiset of configs is unchanged.
    for c in &original {
        assert!(
            configs
                .iter()
                .any(|s| s.level == c.level && s.personality == c.personality),
            "the settings were lost during shuffling"
        );
    }
}

/// Configs outside the slice (non-playing CPUs) must be untouched.
#[test]
fn test_shuffle_cpu_configs_respects_slice_bounds() {
    for _ in 0..20 {
        let mut configs = [
            CpuConfig::new(CpuLevel::Weak, CpuPersonality::Balanced),
            CpuConfig::new(CpuLevel::Normal, CpuPersonality::Speedy),
            CpuConfig::new(CpuLevel::Strong, CpuPersonality::HighValue),
        ];
        // Three-player style: shuffle only the first two.
        shuffle_cpu_configs(&mut configs[..2]);
        assert_eq!(configs[2].level, CpuLevel::Strong);
        assert_eq!(configs[2].personality, CpuPersonality::HighValue);
    }
}

fn chi_meld(tiles: [u32; 3]) -> Meld {
    Meld {
        tiles: tiles.iter().map(|&t| Tile::new(t)).collect(),
        category: MeldType::Chi,
        from: MeldFrom::Previous,
        called_tile: Some(Tile::new(tiles[0])),
    }
}

#[test]
fn test_open_hand_keeps_tanyao_over_yakuless_tenpai() {
    // #414: after an S567 chii, discarding M5 completes M123 and reaches
    // tenpai, but the M1 kills All Simples and the hand cannot win.
    // Discarding M1 keeps an All Simples 1-shanten.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(
        Wind::East,
        [
            Tile::M2,
            Tile::M3,
            Tile::M5,
            Tile::P4,
            Tile::P5,
            Tile::P6,
            Tile::P8,
            Tile::P8,
            Tile::S3,
            Tile::S4,
        ]
        .map(Tile::new)
        .to_vec(),
    ));
    client.state.player_melds[0] = vec![chi_meld([Tile::S5, Tile::S6, Tile::S7])];

    let action = client.handle_event(&draw_event(Tile::M1));

    // The drawn M1 goes out as a tsumogiri.
    assert!(
        matches!(action, Some(ClientAction::Discard { tile: None })),
        "M1 should go to keep All Simples, got {action:?}"
    );
}

#[test]
fn test_open_tenpai_does_not_call_own_winning_tile() {
    // #424: an open tenpai waiting on M9/Z3. Calling M9 completes the
    // hand only until the discard that must follow, which returns to
    // tenpai: no progress.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(
        Wind::East,
        [
            Tile::M2,
            Tile::M3,
            Tile::M4,
            Tile::S5,
            Tile::S6,
            Tile::S7,
            Tile::M9,
            Tile::M9,
            Tile::Z3,
            Tile::Z3,
        ]
        .map(Tile::new)
        .to_vec(),
    ));
    client.state.player_melds[0] = vec![chi_meld([Tile::P2, Tile::P3, Tile::P4])];

    assert!(!client.call_reduces_shanten_pon(Tile::new(Tile::M9)));
}

#[test]
fn test_call_toward_tenpai_still_counts_as_progress() {
    // #424: the discard after a call is counted, so a pon that takes a
    // 1-shanten hand to tenpai still counts as progress.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(
        Wind::East,
        [
            Tile::Z5,
            Tile::Z5,
            Tile::M1,
            Tile::M2,
            Tile::M3,
            Tile::P4,
            Tile::P5,
            Tile::P6,
            Tile::S7,
            Tile::S8,
            Tile::S9,
            Tile::Z2,
            Tile::Z3,
        ]
        .map(Tile::new)
        .to_vec(),
    ));

    assert!(client.call_reduces_shanten_pon(Tile::new(Tile::Z5)));
}

#[test]
fn test_damaten_counts_extracted_north() {
    // #422: an All Simples + Pinfu tenpai in a three-player game. With no
    // North extracted it is worth 2 han and declares riichi; four
    // extracted Norths make it a haneman, which stays damaten (#170).
    let hand = [
        Tile::P2,
        Tile::P3,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::P7,
        Tile::S2,
        Tile::S3,
        Tile::S4,
        Tile::S5,
        Tile::S5,
        Tile::S6,
        Tile::S7,
    ]
    .map(Tile::new)
    .to_vec();
    let draw = ServerEvent::TileDrawn {
        tile: Tile::new(Tile::Z3),
        remaining_tiles: 40,
        can_tsumo: false,
        can_riichi: true,
        is_furiten: false,
    };

    for (pei, riichi) in [(0, true), (4, false)] {
        let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
        let mut client = CpuClient::new(config);
        client.handle_event(&ServerEvent::GameStarted {
            seat_wind: Wind::South,
            hand: hand.clone(),
            scores: [35000, 35000, 35000, 0],
            round_wind: Wind::East,
            dora_indicators: vec![Tile::new(Tile::Z7)],
            round_number: 0,
            total_rounds: 3,
            honba: 0,
            riichi_sticks: 0,
            three_player: true,
            nuki_dora: true,
        });
        client.state.pei_counts[1] = pei;
        let action = client.handle_event(&draw);
        assert_eq!(
            matches!(action, Some(ClientAction::Riichi { .. })),
            riichi,
            "{pei} North extracted: {action:?}"
        );
    }
}

#[test]
fn test_last_discard_plays_genbutsu_without_a_draw_left() {
    // #407: the hand from the issue. With 3 or 1 tiles left the CPU has no
    // draw of its own left, so it discards the riichi player's genbutsu
    // M9 instead of advancing a hand that cannot reach tenpai.
    let hand = [
        Tile::M3,
        Tile::M7,
        Tile::M8,
        Tile::M9,
        Tile::P2,
        Tile::P3,
        Tile::P4,
        Tile::P8,
        Tile::P8,
        Tile::S3,
        Tile::S4,
        Tile::S7,
        Tile::S8,
    ]
    .map(Tile::new)
    .to_vec();

    for remaining_tiles in [3, 1, 0] {
        let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
        let mut client = CpuClient::new(config);
        client.handle_event(&game_started_event(Wind::East, hand.clone()));
        client.state.player_riichi[1] = true;
        client.state.all_discards[1] = [Tile::M9, Tile::Z2, Tile::S1].map(Tile::new).to_vec();
        let action = client.handle_event(&ServerEvent::TileDrawn {
            tile: Tile::new(Tile::P5),
            remaining_tiles,
            can_tsumo: false,
            can_riichi: false,
            is_furiten: false,
        });
        assert_eq!(
            discarded_tile(&action).map(|t| t.get()),
            Some(Tile::M9),
            "{remaining_tiles} left: {action:?}"
        );
    }
}

/// 234m 678m 88p 234s 67s, waiting for 5s and 8s.
const LAST_TENPAI: [u32; 13] = [
    Tile::M2,
    Tile::M3,
    Tile::M4,
    Tile::M6,
    Tile::M7,
    Tile::M8,
    Tile::P8,
    Tile::P8,
    Tile::S2,
    Tile::S3,
    Tile::S4,
    Tile::S6,
    Tile::S7,
];

/// Whether `config` keeps [`LAST_TENPAI`] by throwing `drawn` as its last
/// discard, rather than break it with the genbutsu 4s or 8p. `threaten` makes
/// the opponent in seat 2 dangerous.
fn keeps_last_tenpai(config: CpuConfig, drawn: u32, threaten: fn(&mut CpuGameState)) -> bool {
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::South, types(&LAST_TENPAI)));
    client.state.all_discards[2] = types(&[Tile::Z2, Tile::S4, Tile::P8, Tile::Z1]);
    threaten(&mut client.state);
    let action = client.handle_event(&late_draw_event(drawn, 2, false));
    matches!(action, Some(ClientAction::Discard { tile: None }))
}

#[test]
fn test_strong_keeps_tenpai_with_a_dangerous_last_discard() {
    let keeps = |level| {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        keeps_last_tenpai(config, Tile::P5, |state| state.player_riichi[2] = true)
    };
    assert!(keeps(CpuLevel::Strong));
    assert!(!keeps(CpuLevel::Normal));
}

#[test]
fn test_last_tenpai_is_not_worth_feeding_a_yakuman() {
    // PR #476 review: a live Red after White and Green pons, or against a
    // closed hand that throws no orphan. Its safety says little of what the
    // yakuman costs, so the worth of the tenpai outweighed it.
    fn big_three_dragons(state: &mut CpuGameState) {
        state.player_melds[2] = vec![
            open_meld(MeldType::Pon, [Tile::Z5, Tile::Z5, Tile::Z5]),
            open_meld(MeldType::Pon, [Tile::Z6, Tile::Z6, Tile::Z6]),
        ];
    }
    fn thirteen_orphans(state: &mut CpuGameState) {
        state.all_discards[2] = types(&[
            Tile::S4,
            Tile::P8,
            Tile::M3,
            Tile::M7,
            Tile::P4,
            Tile::P6,
            Tile::S2,
            Tile::M8,
            Tile::P3,
            Tile::S7,
        ]);
    }
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let signs: [fn(&mut CpuGameState); 2] = [big_three_dragons, thirteen_orphans];
    for (i, sign) in signs.into_iter().enumerate() {
        let keeps = |drawn| keeps_last_tenpai(strong.clone(), drawn, sign);
        assert!(!keeps(Tile::Z7), "{i}");
        // A tile that completes no yakuman costs no more than usual.
        assert!(keeps(Tile::P5), "{i}");
    }
}

#[test]
fn test_last_discard_one_step_from_tenpai_ignores_draws_that_cannot_come() {
    // PR #467 review: no riichi and one step from tenpai, so the CPU still
    // attacks without a draw of its own left. 9s keeps the hand that close,
    // but no draw will come and neither discard is tenpai: the safer 3m goes.
    let hand = [
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::P1,
        Tile::P2,
        Tile::P3,
        Tile::P8,
        Tile::P8,
        Tile::S1,
        Tile::S2,
        Tile::S5,
        Tile::S6,
        Tile::S9,
    ];
    for remaining_tiles in [3, 0] {
        // Four 8s in the rivers make 9s the safer one under DealInRates.
        let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
            .without_group(HeuristicGroup::DealInRates);
        let mut client = CpuClient::new(config);
        client.handle_event(&ServerEvent::GameStarted {
            seat_wind: Wind::South,
            hand: types(&hand),
            scores: [25000; 4],
            round_wind: Wind::East,
            dora_indicators: vec![Tile::new(Tile::Z4)],
            round_number: 0,
            total_rounds: 4,
            honba: 0,
            riichi_sticks: 0,
            three_player: false,
            nuki_dora: false,
        });
        client.state.all_discards = [
            types(&[Tile::M6]),
            types(&[Tile::S8, Tile::S8]),
            types(&[Tile::S8, Tile::M6, Tile::S8]),
            types(&[Tile::M3]),
        ];
        let action = client.handle_event(&ServerEvent::TileDrawn {
            tile: Tile::new(Tile::Z2),
            remaining_tiles,
            can_tsumo: false,
            can_riichi: false,
            is_furiten: false,
        });
        assert_eq!(
            thrown_tile(&action, Tile::Z2),
            Some(Tile::M3),
            "{remaining_tiles} left"
        );
    }
}

// ===== Push/fold refinements (#415, #425, #426, #427) =====

fn types(tiles: &[u32]) -> Vec<Tile> {
    tiles.iter().map(|&t| Tile::new(t)).collect()
}

fn open_meld(category: MeldType, tiles: [u32; 3]) -> Meld {
    Meld {
        tiles: types(&tiles),
        category,
        from: MeldFrom::Previous,
        called_tile: Some(Tile::new(tiles[0])),
    }
}

/// The tile a discard action throws: the drawn tile when `tile` is None.
fn thrown_tile(action: &Option<ClientAction>, drawn: u32) -> Option<u32> {
    match action {
        Some(ClientAction::Discard { tile }) => Some(tile.map_or(drawn, |t| t.get())),
        _ => None,
    }
}

/// Draws `drawn` with plenty of the wall left and returns the CPU's action.
fn draw_mid_hand(client: &mut CpuClient, drawn: u32) -> Option<ClientAction> {
    draw_with_left(client, drawn, 40)
}

/// Draws `drawn` with `remaining_tiles` left and returns the CPU's action.
fn draw_with_left(
    client: &mut CpuClient,
    drawn: u32,
    remaining_tiles: usize,
) -> Option<ClientAction> {
    client.handle_event(&ServerEvent::TileDrawn {
        tile: Tile::new(drawn),
        remaining_tiles,
        can_tsumo: false,
        can_riichi: false,
        is_furiten: false,
    })
}

#[test]
fn test_distant_cheap_hand_folds_for_every_personality() {
    // #425: the hand from the issue, five steps from tenpai against a
    // South riichi. Speedy and HighValue used to push and throw South.
    let hand = types(&[
        Tile::M2,
        Tile::M4,
        Tile::M6,
        Tile::M9,
        Tile::P1,
        Tile::P5,
        Tile::P8,
        Tile::S1,
        Tile::S4,
        Tile::S6,
        Tile::S9,
        Tile::Z1,
        Tile::Z2,
    ]);
    let genbutsu = [Tile::M9, Tile::S1, Tile::Z1];
    for level in [CpuLevel::Weak, CpuLevel::Normal, CpuLevel::Strong] {
        for personality in [
            CpuPersonality::Balanced,
            CpuPersonality::Defensive,
            CpuPersonality::Speedy,
            CpuPersonality::HighValue,
        ] {
            let mut client = CpuClient::new(CpuConfig::new(level, personality));
            client.handle_event(&game_started_event(Wind::West, hand.clone()));
            client.state.player_riichi[1] = true;
            client.state.all_discards[1] = types(&genbutsu);
            let action = draw_mid_hand(&mut client, Tile::S5);
            let thrown = thrown_tile(&action, Tile::S5);
            assert!(
                thrown.is_some_and(|t| genbutsu.contains(&t)),
                "{level:?} {personality:?}: {action:?}"
            );
        }
    }
}

#[test]
fn test_yakuless_open_tenpai_folds_against_riichi() {
    // #426: the hand from the issue. The 1-4s wait has no yaku, so the
    // open tenpai cannot win: the CPU folds instead of pushing 5m.
    let mut client = CpuClient::new(CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced));
    client.handle_event(&game_started_event(
        Wind::South,
        types(&[
            Tile::M1,
            Tile::M2,
            Tile::M3,
            Tile::P4,
            Tile::P5,
            Tile::P6,
            Tile::S2,
            Tile::S3,
            Tile::Z4,
            Tile::Z4,
        ]),
    ));
    client.state.player_melds[1] = vec![open_meld(MeldType::Chi, [Tile::S5, Tile::S6, Tile::S7])];
    client.state.player_riichi[2] = true;
    client.state.all_discards[2] = types(&[Tile::Z4, Tile::M9, Tile::S1]);
    client.state.my_drawn = Some(Tile::new(Tile::M5));
    assert!(!client.should_attack());
    client.state.my_drawn = None;
    let action = draw_mid_hand(&mut client, Tile::M5);
    assert_eq!(thrown_tile(&action, Tile::M5), Some(Tile::Z4), "{action:?}");
}

#[test]
fn test_yakuless_open_tenpai_folds_from_a_terminal_too() {
    // PR #472 review: 9p, with no suji, is not dangerous enough by deal-in
    // rates to outweigh a step at the fold weight of a tenpai, but a tenpai
    // that cannot win (#426) is not worth keeping: genbutsu North goes.
    for level in [CpuLevel::Normal, CpuLevel::Strong] {
        let mut client = CpuClient::new(CpuConfig::new(level, CpuPersonality::Balanced));
        client.handle_event(&game_started_event(
            Wind::South,
            types(&[
                Tile::M1,
                Tile::M2,
                Tile::M3,
                Tile::P4,
                Tile::P5,
                Tile::P6,
                Tile::S2,
                Tile::S3,
                Tile::Z4,
                Tile::Z4,
            ]),
        ));
        client.state.dora_indicators = types(&[Tile::Z1]);
        client.state.player_melds[1] =
            vec![open_meld(MeldType::Chi, [Tile::S5, Tile::S6, Tile::S7])];
        client.state.player_riichi[2] = true;
        client.state.all_discards[2] =
            types(&[Tile::M9, Tile::S9, Tile::Z1, Tile::Z2, Tile::Z3, Tile::Z4]);
        client.state.my_drawn = Some(Tile::new(Tile::P9));
        assert!(!client.should_attack(), "{level:?}");
        client.state.my_drawn = None;
        let action = draw_with_left(&mut client, Tile::P9, 44);
        assert_eq!(
            thrown_tile(&action, Tile::P9),
            Some(Tile::Z4),
            "{level:?} {action:?}"
        );
    }
}

#[test]
fn test_push_never_feeds_the_third_live_dragon() {
    // #415: West has called White and Green; no riichi. Pushing South
    // used to throw the live Red, its least useful tile. The yakuman
    // guard and push safety (#427) each keep it now.
    let mut client = CpuClient::new(CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced));
    client.handle_event(&game_started_event(
        Wind::South,
        types(&[
            Tile::M2,
            Tile::M3,
            Tile::M6,
            Tile::M7,
            Tile::P4,
            Tile::P5,
            Tile::P8,
            Tile::P8,
            Tile::S3,
            Tile::S4,
            Tile::S7,
            Tile::S9,
            Tile::Z7,
        ]),
    ));
    client.state.player_melds[2] = vec![
        open_meld(MeldType::Pon, [Tile::Z5, Tile::Z5, Tile::Z5]),
        open_meld(MeldType::Pon, [Tile::Z6, Tile::Z6, Tile::Z6]),
    ];
    let action = draw_mid_hand(&mut client, Tile::S5);
    let thrown = thrown_tile(&action, Tile::S5);
    assert!(thrown.is_some(), "{action:?}");
    assert_ne!(thrown, Some(Tile::Z7), "{action:?}");
}

/// One step from tenpai, 13 tiles; the 14th is drawn (#427).
const PUSH_ONE_SHANTEN: [u32; 13] = [
    Tile::M4,
    Tile::M5,
    Tile::M6,
    Tile::M7,
    Tile::M8,
    Tile::P5,
    Tile::P6,
    Tile::P7,
    Tile::P8,
    Tile::S3,
    Tile::S5,
    Tile::S5,
    Tile::S9,
];

/// A Strong CPU that pushes the cheap [`PUSH_ONE_SHANTEN`]: #411 would
/// fold it, and these tests are about how a push discards.
fn pushing_one_shanten() -> CpuConfig {
    CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::OneShantenFold)
}

#[test]
fn test_push_prefers_an_equally_useful_genbutsu() {
    // #427: the hand and river from the issue. 5p is genbutsu and at
    // least as wide as the 3s the CPU used to push.
    let mut client = CpuClient::new(pushing_one_shanten());
    client.handle_event(&game_started_event(Wind::South, types(&PUSH_ONE_SHANTEN)));
    client.state.player_riichi[2] = true;
    client.state.all_discards[2] = types(&[
        Tile::Z1,
        Tile::P1,
        Tile::Z2,
        Tile::Z2,
        Tile::M1,
        Tile::M8,
        Tile::M8,
        Tile::S2,
        Tile::M9,
        Tile::P5,
    ]);
    let action = draw_mid_hand(&mut client, Tile::S9);
    assert_eq!(thrown_tile(&action, Tile::S9), Some(Tile::P5), "{action:?}");
}

#[test]
fn test_push_safety_never_costs_a_shanten_step() {
    // #427: the only genbutsu is 6m, whose discard falls back to two
    // steps from tenpai; the pushing CPU keeps the hand instead.
    let mut client = CpuClient::new(pushing_one_shanten());
    client.handle_event(&game_started_event(Wind::South, types(&PUSH_ONE_SHANTEN)));
    client.state.player_riichi[2] = true;
    client.state.all_discards[2] = types(&[Tile::Z1, Tile::Z2, Tile::M6]);
    client.state.my_drawn = Some(Tile::new(Tile::S9));
    assert!(client.should_attack());
    client.state.my_drawn = None;
    let action = draw_mid_hand(&mut client, Tile::S9);
    let thrown = thrown_tile(&action, Tile::S9);
    assert!(thrown.is_some(), "{action:?}");
    assert_ne!(thrown, Some(Tile::M6), "{action:?}");
}

#[test]
fn test_push_safety_never_breaks_a_tenpai() {
    // PR #472 review: against this river 6p, a dora with no suji, has a
    // safety far below 0.0 by deal-in rates. The push still keeps the live
    // 1-4p tenpai instead of throwing genbutsu 1m.
    for level in [CpuLevel::Normal, CpuLevel::Strong] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced)
            .without_group(HeuristicGroup::PointsAtRisk);
        let mut client = CpuClient::new(config);
        client.handle_event(&game_started_event(
            Wind::South,
            types(&[
                Tile::M1,
                Tile::M2,
                Tile::M3,
                Tile::P2,
                Tile::P3,
                Tile::S6,
                Tile::S7,
                Tile::S8,
                Tile::S9,
                Tile::S9,
            ]),
        ));
        client.state.dora_indicators = types(&[Tile::S8, Tile::P5]);
        client.state.player_melds[1] = vec![open_meld(MeldType::Pon, [Tile::Z5; 3])];
        client.state.player_riichi[2] = true;
        client.state.all_discards[2] = types(&[
            Tile::M1,
            Tile::M4,
            Tile::M5,
            Tile::M6,
            Tile::P5,
            Tile::S4,
            Tile::S5,
            Tile::S6,
        ]);
        client.state.my_drawn = Some(Tile::new(Tile::P6));
        assert!(client.should_attack(), "{level:?}");
        client.state.my_drawn = None;
        let action = draw_with_left(&mut client, Tile::P6, 24);
        assert_eq!(
            thrown_tile(&action, Tile::P6),
            Some(Tile::P6),
            "{level:?} {action:?}"
        );
    }
}

#[test]
fn test_no_riichi_without_outs() {
    // #419: the yakuless 2s tenpai from the issue, drawing Green.
    let hand = types(&[
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S1,
        Tile::S3,
        Tile::S6,
        Tile::S7,
        Tile::S8,
        Tile::Z4,
        Tile::Z4,
    ]);
    let declares = |remaining_tiles: usize, seen_2s: usize| {
        let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
        let mut client = CpuClient::new(config);
        client.handle_event(&game_started_event(Wind::South, hand.clone()));
        client.state.all_discards[2] = vec![Tile::new(Tile::S2); seen_2s];
        let action = client.handle_event(&ServerEvent::TileDrawn {
            tile: Tile::new(Tile::Z6),
            remaining_tiles,
            can_tsumo: false,
            can_riichi: true,
            is_furiten: false,
        });
        matches!(action, Some(ClientAction::Riichi { .. }))
    };

    assert!(!declares(40, 4), "every 2s seen");
    assert!(!declares(3, 0), "3 left: no draw of our own");
    assert!(!declares(1, 0), "1 left");
    assert!(declares(40, 3), "one 2s left");
    assert!(declares(4, 0), "4 left: one more draw");
}

/// The kind that a seven-pairs hand with single 1m and 5p, drawing its sixth
/// pair, discards to declare riichi with `discarded` in its own river and
/// `seen_1m` copies of 1m in others'.
fn seven_pairs_riichi_discard(config: &CpuConfig, discarded: &[u32], seen_1m: usize) -> u32 {
    let mut client = CpuClient::new(config.clone());
    client.handle_event(&game_started_event(
        Wind::South,
        types(&[
            Tile::M1,
            Tile::M3,
            Tile::M3,
            Tile::M7,
            Tile::M7,
            Tile::P5,
            Tile::P8,
            Tile::P8,
            Tile::S2,
            Tile::S2,
            Tile::S6,
            Tile::S6,
            Tile::Z2,
        ]),
    ));
    client.state.all_discards[1] = types(discarded);
    client.state.all_discards[2] = vec![Tile::new(Tile::M1); seen_1m];
    let action = client.handle_event(&ServerEvent::TileDrawn {
        tile: Tile::new(Tile::Z2),
        remaining_tiles: 40,
        can_tsumo: false,
        can_riichi: true,
        is_furiten: false,
    });
    match action {
        Some(ClientAction::Riichi { tile: Some(tile) }) => tile.get(),
        action => panic!("no riichi from the hand: {action:?}"),
    }
}

#[test]
fn test_riichi_waits_on_what_comes_out_most() {
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    // Three copies each: a 1m comes out twice as often as a 5p, and so it
    // does with only two left.
    assert_eq!(seven_pairs_riichi_discard(&strong, &[], 0), Tile::P5);
    assert_eq!(seven_pairs_riichi_discard(&strong, &[], 1), Tile::P5);
    // Not with one left, nor when it could only be drawn.
    assert_eq!(seven_pairs_riichi_discard(&strong, &[], 2), Tile::M1);
    let furiten = &[Tile::M1];
    assert_eq!(seven_pairs_riichi_discard(&strong, furiten, 0), Tile::M1);

    // The other levels count the copies alone.
    let normal = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let without = strong.without_group(HeuristicGroup::WaitKinds);
    for config in [normal, without] {
        assert_eq!(seven_pairs_riichi_discard(&config, &[], 1), Tile::M1);
    }
}

#[test]
fn test_riichi_choice_does_not_need_furiten_to_see_the_self_draw() {
    // PR #474 review: South draws 6m and may wait for 4m and 5m, a yakuman by
    // self-draw. It declared so only with the 5m in its own river.
    for river in [3, 1] {
        let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
        let mut client = CpuClient::new(config);
        client.handle_event(&game_started_event(
            Wind::South,
            types(&[
                Tile::M1,
                Tile::M1,
                Tile::M1,
                Tile::M4,
                Tile::M4,
                Tile::M5,
                Tile::M5,
                Tile::P2,
                Tile::P2,
                Tile::P2,
                Tile::S3,
                Tile::S3,
                Tile::S3,
            ]),
        ));
        client.state.all_discards[1] = types(&[Tile::S9]);
        client.state.all_discards[river].push(Tile::new(Tile::M5));
        let action = client.handle_event(&ServerEvent::TileDrawn {
            tile: Tile::new(Tile::M6),
            remaining_tiles: 40,
            can_tsumo: false,
            can_riichi: true,
            is_furiten: false,
        });
        assert_eq!(
            action,
            Some(ClientAction::Riichi { tile: None }),
            "5m in river {river}"
        );
    }
}

#[test]
fn test_keeps_seven_pairs_tenpai() {
    // #418: the three hands from the issue, turn 11, no riichi. Each
    // used to break a pair and fall back to one step from tenpai.
    let cases: [(&[u32], u32); 3] = [
        (
            &[
                Tile::M4,
                Tile::M4,
                Tile::M6,
                Tile::M8,
                Tile::M8,
                Tile::P5,
                Tile::P5,
                Tile::P9,
                Tile::P9,
                Tile::S5,
                Tile::S5,
                Tile::S7,
                Tile::S7,
            ],
            Tile::M7,
        ),
        (
            &[
                Tile::M6,
                Tile::M6,
                Tile::M7,
                Tile::M7,
                Tile::M8,
                Tile::P7,
                Tile::P7,
                Tile::S3,
                Tile::S3,
                Tile::S5,
                Tile::S5,
                Tile::Z5,
                Tile::Z5,
            ],
            Tile::M3,
        ),
        (
            &[
                Tile::P2,
                Tile::P2,
                Tile::P3,
                Tile::P5,
                Tile::P5,
                Tile::P6,
                Tile::P6,
                Tile::S8,
                Tile::S8,
                Tile::Z2,
                Tile::Z2,
                Tile::Z7,
                Tile::Z7,
            ],
            Tile::M8,
        ),
    ];
    for (hand, drawn) in cases {
        let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
        let mut client = CpuClient::new(config);
        client.handle_event(&game_started_event(Wind::South, types(hand)));
        client.state.all_discards[1] = types(&[
            Tile::Z1,
            Tile::Z3,
            Tile::Z4,
            Tile::M1,
            Tile::M9,
            Tile::P1,
            Tile::S1,
            Tile::S9,
            Tile::Z6,
            Tile::Z1,
        ]);
        let action = draw_mid_hand(&mut client, drawn);
        let thrown = match &action {
            Some(ClientAction::Riichi { tile }) => Some(tile.map_or(drawn, |t| t.get())),
            _ => thrown_tile(&action, drawn),
        };
        let mut after = types(hand);
        after.push(Tile::new(drawn));
        let pos = thrown.and_then(|t| after.iter().position(|x| x.get() == t));
        assert!(pos.is_some(), "{action:?}");
        after.remove(pos.unwrap());
        let shanten = calc_shanten_number_by_form(&Hand::new(after, None), Form::SevenPairs);
        assert!(shanten.is_ready(), "drawn {drawn}: {action:?}");
    }
}

#[test]
fn test_calls_for_a_formal_tenpai_late() {
    // #409: one step from tenpai, the 5-6-7m chi reaches a yakuless
    // 6-9s tenpai (1m rules out tanyao) by discarding 9p.
    let hand = types(&[
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::M5,
        Tile::M7,
        Tile::P2,
        Tile::P2,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S7,
        Tile::S8,
        Tile::P9,
    ]);
    let chi = |personality: CpuPersonality, remaining_tiles: usize, west_river: &[u32]| {
        let mut client = CpuClient::new(CpuConfig::new(CpuLevel::Strong, personality));
        client.handle_event(&game_started_event(Wind::South, hand.clone()));
        client.state.remaining_tiles = remaining_tiles;
        if !west_river.is_empty() {
            client.state.player_riichi[2] = true;
            client.state.all_discards[2] = types(west_river);
        }
        let action = client.handle_event(&ServerEvent::CallAvailable {
            tile: Tile::new(Tile::M6),
            discarder: Wind::East,
            calls: vec![AvailableCall::Chi {
                options: vec![[Tile::new(Tile::M5), Tile::new(Tile::M7)]],
            }],
        });
        matches!(action, Some(ClientAction::Chi { .. }))
    };

    // Eight tiles or fewer left: call, whatever the personality.
    assert!(chi(CpuPersonality::Balanced, 8, &[]));
    assert!(chi(CpuPersonality::HighValue, 3, &[]));
    // Earlier in the hand the yakuless call stays forbidden (#162).
    assert!(!chi(CpuPersonality::Balanced, 9, &[]));
    // Against a riichi, only when 9p, the discard that keeps the
    // tenpai, is safe.
    assert!(!chi(CpuPersonality::Balanced, 6, &[Tile::M9]));
    assert!(chi(CpuPersonality::Balanced, 6, &[Tile::M9, Tile::P9]));

    // After the call, the CPU discards 9p and keeps the tenpai.
    for west_river in [&[][..], &[Tile::M9, Tile::P9]] {
        let mut client = CpuClient::new(CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced));
        client.handle_event(&game_started_event(Wind::South, hand.clone()));
        client.state.remaining_tiles = 6;
        if !west_river.is_empty() {
            client.state.player_riichi[2] = true;
            client.state.all_discards[2] = types(west_river);
        }
        client
            .state
            .my_hand
            .retain(|t| !matches!(t.get(), Tile::M5 | Tile::M7));
        client.state.player_melds[1] =
            vec![open_meld(MeldType::Chi, [Tile::M6, Tile::M5, Tile::M7])];
        let action = client.decide_discard_after_call();
        assert_eq!(
            thrown_tile(&Some(action.clone()), 0),
            Some(Tile::P9),
            "{action:?}"
        );
    }
}

// --- Measurement tools (#410) ---

/// White pair, two steps from tenpai; a White pon leaves one step.
const WHITE_PAIR_TWO_STEPS: [u32; 13] = [
    Tile::M1,
    Tile::M2,
    Tile::M3,
    Tile::P4,
    Tile::P5,
    Tile::P7,
    Tile::P8,
    Tile::S2,
    Tile::S3,
    Tile::S6,
    Tile::S6,
    Tile::Z5,
    Tile::Z5,
];

#[test]
fn test_switched_off_yakuhai_pon_makes_no_value_honour_pon() {
    // #410: the base rule in should_pon took every value-honour pon, so a
    // CPU without YakuhaiPon still made them and the ablation showed
    // nothing.
    let pon = |config: CpuConfig| {
        let mut client = CpuClient::new(config);
        client.state.my_seat_wind = Wind::South;
        client.state.remaining_tiles = 50;
        client.state.my_hand = types(&WHITE_PAIR_TWO_STEPS);
        client.state.pending_call_tile = Some(Tile::new(Tile::Z5));
        client.should_pon()
    };
    let full = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);

    take_applied_groups();
    assert!(pon(full.clone()));
    assert_ne!(
        take_applied_groups() & group_bit(HeuristicGroup::YakuhaiPon),
        0,
        "the pon is YakuhaiPon's say"
    );
    assert!(!pon(full.clone().without_group(HeuristicGroup::YakuhaiPon)));
    // Without heuristics, the base rule pons as it always did.
    assert!(pon(full.without_heuristics()));
}

#[test]
fn test_switched_off_yakuhai_pon_makes_no_formal_tenpai_pon() {
    // Review of #440: the formal-tenpai pon (#409) returned before the
    // YakuhaiPon check, so the White pon went ahead without the group.
    let hand = types(&[
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::P2,
        Tile::P2,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S7,
        Tile::S8,
        Tile::Z1,
        Tile::Z5,
        Tile::Z5,
    ]);
    let pon = |config: CpuConfig| {
        let mut client = CpuClient::new(config);
        client.handle_event(&game_started_event(Wind::South, hand.clone()));
        client.state.remaining_tiles = 8;
        let action = client.handle_event(&ServerEvent::CallAvailable {
            tile: Tile::new(Tile::Z5),
            discarder: Wind::East,
            calls: vec![AvailableCall::Pon {
                options: vec![[Tile::new(Tile::Z5), Tile::new(Tile::Z5)]],
            }],
        });
        matches!(action, Some(ClientAction::Pon { .. }))
    };
    let full = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);

    assert!(pon(full.clone()));
    assert!(!pon(full.without_group(HeuristicGroup::YakuhaiPon)));
}

#[test]
fn test_switched_off_endgame_fold_stops_the_base_fold() {
    // #410: with fewer than 15 tiles left, a hand two steps from tenpai
    // folded through the base rule even with EndgameFold switched off.
    let attacks = |config: CpuConfig, remaining_tiles: usize| {
        let mut client = CpuClient::new(config);
        client.state.my_seat_wind = Wind::South;
        client.state.remaining_tiles = remaining_tiles;
        client.state.my_hand = types(&WHITE_PAIR_TWO_STEPS);
        client.should_attack()
    };
    let full = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let without = full.clone().without_group(HeuristicGroup::EndgameFold);

    for remaining_tiles in [12, 14] {
        assert!(!attacks(full.clone(), remaining_tiles));
        assert!(attacks(without.clone(), remaining_tiles));
    }
    assert!(attacks(full.clone(), 15));
    // Without heuristics, the base rule folds as it always did.
    assert!(!attacks(full.without_heuristics(), 14));
}

#[test]
fn test_applies_records_only_groups_that_are_on() {
    // #410: heuristic_probe counts the decisions each group had a say in.
    let full = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let without = full.clone().without_group(HeuristicGroup::Mawashi);
    take_applied_groups();

    assert!(full.applies(HeuristicGroup::Mawashi));
    assert!(without.allows_base_play(HeuristicGroup::EndgameFold));
    assert!(!without.applies(HeuristicGroup::Mawashi));
    assert!(!without.allows_base_play(HeuristicGroup::Mawashi));
    // Without heuristics, the base logic stays, even for a group that is
    // switched off.
    assert!(
        without
            .clone()
            .without_heuristics()
            .allows_base_play(HeuristicGroup::Mawashi)
    );
    assert_eq!(
        take_applied_groups(),
        group_bit(HeuristicGroup::Mawashi) | group_bit(HeuristicGroup::EndgameFold)
    );
    assert_eq!(take_applied_groups(), 0);
}

#[test]
fn test_cheap_one_shanten_does_not_throw_a_live_tile_into_riichi() {
    // #411: the issue's hand, West, one step from tenpai with two closed
    // waits and no value, against a South riichi. Every level threw the
    // drawn 5p (safety 0.15) though 9m and 1s are genbutsu.
    let hand = types(&[
        Tile::M3,
        Tile::M7,
        Tile::M8,
        Tile::M9,
        Tile::P1,
        Tile::P2,
        Tile::P3,
        Tile::P8,
        Tile::P8,
        Tile::S1,
        Tile::S3,
        Tile::S7,
        Tile::S9,
    ]);
    for level in [CpuLevel::Normal, CpuLevel::Strong] {
        let mut client = CpuClient::new(CpuConfig::new(level, CpuPersonality::Balanced));
        client.handle_event(&game_started_event(Wind::West, hand.clone()));
        client.state.player_riichi[1] = true;
        client.state.all_discards[1] = types(&[Tile::Z4, Tile::M9, Tile::S1, Tile::P9]);
        let action = draw_mid_hand(&mut client, Tile::P5);
        assert!(!client.should_attack(), "{level:?}");
        assert_ne!(thrown_tile(&action, Tile::P5), Some(Tile::P5), "{level:?}");
    }
}

/// West's hand one step from tenpai on 2s and 8s, before drawing 5p.
const NARROW_ONE_SHANTEN: [u32; 13] = [
    Tile::M3,
    Tile::M7,
    Tile::M8,
    Tile::M9,
    Tile::P1,
    Tile::P2,
    Tile::P3,
    Tile::P8,
    Tile::P8,
    Tile::S1,
    Tile::S3,
    Tile::S7,
    Tile::S9,
];

/// `config` holding [`NARROW_ONE_SHANTEN`] in `seat`, when the player across
/// is in riichi with 9m, 1s and `safe` in the river.
fn narrow_against_riichi(config: &CpuConfig, seat: Wind, dora: bool, safe: u32) -> CpuClient {
    let mut client = CpuClient::new(config.clone());
    client.handle_event(&game_started_event(seat, types(&NARROW_ONE_SHANTEN)));
    let across = (CpuGameState::wind_to_index(seat) + 2) % 4;
    client.state.player_riichi[across] = true;
    client.state.all_discards[across] = types(&[Tile::Z4, Tile::M9, Tile::S1, safe]);
    // 7p shown makes the 8p pair dora.
    let indicator = if dora { Tile::P7 } else { Tile::Z1 };
    client.state.dora_indicators = types(&[indicator]);
    client
}

/// What the CPU discards after drawing 5p.
fn discard_with_5p(mut client: CpuClient) -> u32 {
    let action = draw_mid_hand(&mut client, Tile::P5);
    thrown_tile(&action, Tile::P5).expect("a discard")
}

#[test]
fn test_no_dangerous_push_for_a_narrow_shape() {
    // Two dora are worth pushing (#411), but not a live 3m or 5p for eight
    // tiles that make tenpai. 9m and 1s are genbutsu.
    let folds = |config: &CpuConfig, seat, scores| {
        let mut client = narrow_against_riichi(config, seat, true, Tile::P9);
        client.state.scores = scores;
        [Tile::M9, Tile::S1].contains(&discard_with_5p(client))
    };
    let even = [25000; 4];
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::PointsAtRisk);
    assert!(folds(&config, Wind::West, even));
    let without = config.clone().without_group(HeuristicGroup::RiskyPush);
    assert!(!folds(&without, Wind::West, even));

    // The dealer keeps pushing, and so does last place (PR #470 review),
    // unless it is shared.
    assert!(!folds(&config, Wind::East, even));
    let last = [35000, 28000, 12000, 25000];
    assert!(!folds(&config, Wind::West, last));
    let shared = [35000, 41000, 12000, 12000];
    assert!(folds(&config, Wind::West, shared));

    // Below strong, two dora are worth it.
    let normal = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    assert!(!folds(&normal, Wind::West, even));
}

/// 68m 1223p 789p 45s and a Green pair, one step from tenpai with 7p drawn:
/// it throws 2p for the shape.
const ONE_STEP_THROWING_2P: [u32; 13] = [
    Tile::M6,
    Tile::M8,
    Tile::P1,
    Tile::P2,
    Tile::P2,
    Tile::P3,
    Tile::P7,
    Tile::P8,
    Tile::P9,
    Tile::S4,
    Tile::S5,
    Tile::Z6,
    Tile::Z6,
];

/// 3566m 3668p 789s and a South pair, two steps from tenpai with 7s drawn: it
/// throws 3p.
const TWO_STEPS_THROWING_3P: [u32; 13] = [
    Tile::M3,
    Tile::M5,
    Tile::M6,
    Tile::M6,
    Tile::P3,
    Tile::P6,
    Tile::P6,
    Tile::P8,
    Tile::S7,
    Tile::S8,
    Tile::S9,
    Tile::Z2,
    Tile::Z2,
];

/// What `config` discards from `hand` after drawing `drawn`, when seat 2 is in
/// riichi with 9m, 1s, 9p, South and North in the river. `change` sets the
/// rest of the state.
fn discard_against_riichi(
    config: &CpuConfig,
    hand: &[u32; 13],
    drawn: u32,
    change: fn(&mut CpuGameState),
) -> u32 {
    let mut client = CpuClient::new(config.clone());
    client.handle_event(&game_started_event(Wind::South, types(hand)));
    client.state.player_riichi[2] = true;
    client.state.all_discards[2] = types(&[Tile::Z4, Tile::M9, Tile::S1, Tile::P9, Tile::Z2]);
    client.state.dora_indicators = types(&[Tile::Z1]);
    change(&mut client.state);
    let action = draw_mid_hand(&mut client, drawn);
    thrown_tile(&action, drawn).expect("a discard")
}

#[test]
fn test_no_push_that_risks_more_than_the_hand_can_win() {
    // Without the riichi, the shape upgrades would judge the hand too.
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::ShapeUpgrades);
    let without = strong.clone().without_group(HeuristicGroup::WorthwhilePush);
    for (hand, drawn, push, safe) in [
        (&ONE_STEP_THROWING_2P, Tile::P7, Tile::P2, Tile::P9),
        (&TWO_STEPS_THROWING_3P, Tile::S7, Tile::P3, Tile::Z2),
    ] {
        let discard = |config, change| discard_against_riichi(config, hand, drawn, change);
        // The rule counts as applied only where it changes the discard.
        let applied = || take_applied_groups() & group_bit(HeuristicGroup::WorthwhilePush) != 0;
        take_applied_groups();
        assert_eq!(discard(&strong, |_| {}), safe);
        assert!(applied());
        assert_eq!(discard(&without, |_| {}), push);
        // Without a riichi there is no risk to weigh.
        let quiet = discard(&strong, |state| state.player_riichi[2] = false);
        assert_eq!(quiet, push);
        assert!(!applied());
        // Alone in last place in the final hand there is nothing to lose. One
        // hand earlier there is.
        fn last(state: &mut CpuGameState) {
            state.scores = [35000, 12000, 28000, 25000];
            state.round_number = 3;
        }
        assert_eq!(discard(&strong, last), push);
        let earlier = discard(&strong, |state| {
            last(state);
            state.round_number = 2;
        });
        assert_eq!(earlier, safe);
    }
    // A Green pair of dora pays for the 2p.
    let valuable = discard_against_riichi(&strong, &ONE_STEP_THROWING_2P, Tile::P7, |state| {
        state.dora_indicators = types(&[Tile::Z5]);
    });
    assert_eq!(valuable, Tile::P2);
}

#[test]
fn test_a_push_is_weighed_against_the_safest_tile_even_if_that_is_dangerous() {
    // PR #478 review: against two riichis every tile can have a safety below
    // zero. The safest counted as zero, so the risk of the 7p came out at
    // three times what it is, and the CPU folded.
    let hand = [
        Tile::P2,
        Tile::P2,
        Tile::P5,
        Tile::P5,
        Tile::P5,
        Tile::P7,
        Tile::S2,
        Tile::S2,
        Tile::S3,
        Tile::S5,
        Tile::S7,
        Tile::S8,
        Tile::S8,
    ];
    let mut client = CpuClient::new(CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced));
    client.handle_event(&game_started_event(Wind::East, types(&hand)));
    client.state.dora_indicators = types(&[Tile::P4]);
    let river = [
        Tile::M4,
        Tile::M5,
        Tile::M6,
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
    for seat in [1, 2] {
        client.state.player_riichi[seat] = true;
        client.state.all_discards[seat] = types(&river);
    }
    let action = draw_with_left(&mut client, Tile::S7, 20);
    let candidates = evaluator::evaluate_discards(&client.state, &client.config);
    assert!(candidates.iter().all(|c| c.safety < 0.0));
    assert_eq!(thrown_tile(&action, Tile::S7), Some(Tile::P7));
}

#[test]
fn test_a_fold_short_of_tenpai_prefers_genbutsu_to_suji() {
    // Without value the hand folds (#411). 3m is a suji of 6m: it keeps the
    // hand a step from tenpai, but only 9m and 1s are certain to be safe.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::PointsAtRisk);
    let discard = |config: &CpuConfig| {
        discard_with_5p(narrow_against_riichi(config, Wind::West, false, Tile::M6))
    };
    assert!([Tile::M9, Tile::S1].contains(&discard(&config)));
    let without = config.clone().without_group(HeuristicGroup::FirmFold);
    assert_eq!(discard(&without), Tile::M3);
}

#[test]
fn test_a_fold_against_melds_alone_keeps_the_shape() {
    // PR #470 review: East has three pons but no riichi, so the hand folds
    // with a 3m that keeps it a step from tenpai.
    let config = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let mut client = narrow_against_riichi(&config, Wind::West, false, Tile::P9);
    client.state.player_riichi[0] = false;
    client.state.player_melds[0] = [Tile::M2, Tile::M4, Tile::S5]
        .map(|kind| Meld {
            tiles: types(&[kind; 3]),
            category: MeldType::Pon,
            from: MeldFrom::Unknown,
            called_tile: Some(Tile::new(kind)),
        })
        .to_vec();
    assert_eq!(discard_with_5p(client), Tile::M3);
}

// --- Call styles (#403) ---

fn offered(config: CpuConfig, hand: &[u32], tile: u32) -> CpuClient {
    let mut client = CpuClient::new(config);
    client.state.my_seat_wind = Wind::South;
    client.state.remaining_tiles = 50;
    client.state.my_hand = types(hand);
    client.state.pending_call_tile = Some(Tile::new(tile));
    client
}

#[test]
fn test_call_style_sets_which_pons_are_made() {
    // #403: a White pon brings the White-pair hand a step closer to
    // tenpai; a 6s pon makes the all-simples hand tenpai.
    let all_simples = [
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S2,
        Tile::S3,
        Tile::S6,
        Tile::S6,
        Tile::M8,
        Tile::M8,
        Tile::P7,
    ];
    let balanced = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let pons = |config: CpuConfig| {
        (
            offered(config.clone(), &WHITE_PAIR_TWO_STEPS, Tile::Z5).should_pon(),
            offered(config, &all_simples, Tile::S6).should_pon(),
        )
    };
    assert_eq!(pons(balanced.clone()), (true, true));
    assert_eq!(
        pons(balanced.clone().with_call_style(CallStyle::Closed)),
        (false, false)
    );
    assert_eq!(
        pons(balanced.with_call_style(CallStyle::ValueHonours)),
        (true, false)
    );
}

#[test]
fn test_no_call_style_pons_for_the_yaku_alone() {
    // PR #477 review: a set style measures the calls it names. One East pon
    // brings the hand no closer, the other takes it a step farther.
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let pons = |config: &CpuConfig| {
        [EAST_HEAD_TWO_STEPS, FIVE_PAIRS_WITH_EAST]
            .map(|hand| offered(config.clone(), &hand, Tile::Z1).should_pon())
    };
    assert_eq!(pons(&strong), [true, true]);
    for style in [
        CallStyle::Closed,
        CallStyle::ValueHonours,
        CallStyle::Closer,
    ] {
        let config = strong.clone().with_call_style(style);
        assert_eq!(pons(&config), [false, false], "{style:?}");
    }
    // Two steps away the pon leaves more tiles to draw, which is what the
    // wider style calls for.
    let wider = strong.with_call_style(CallStyle::Wider);
    assert_eq!(pons(&wider), [true, false]);
}

#[test]
fn test_call_style_overrides_the_personality() {
    // #403: HighValue never chis; with the closer style it chis 6p onto
    // 4-5p like Balanced. The closed hand can expect more points, so
    // WorthwhileCall is switched off.
    let chi = |config: CpuConfig| {
        offered(config, &WHITE_PAIR_TWO_STEPS, Tile::P6)
            .select_chi_option(&[[Tile::new(Tile::P4), Tile::new(Tile::P5)]])
    };
    let high_value = CpuConfig::new(CpuLevel::Normal, CpuPersonality::HighValue)
        .without_group(HeuristicGroup::WorthwhileCall);
    assert_eq!(chi(high_value.clone()), None);
    assert!(chi(high_value.clone().with_call_style(CallStyle::Closer)).is_some());
    assert_eq!(
        chi(high_value.with_call_style(CallStyle::ValueHonours)),
        None
    );
}

#[test]
fn test_wider_call_style_takes_a_pon_for_more_tiles() {
    // #403: one step from tenpai with an 8m pair as the head. The 8m pon
    // stays one step away but leaves 28 tiles to draw instead of 16.
    let hand = [
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P4,
        Tile::P5,
        Tile::P6,
        Tile::S2,
        Tile::S3,
        Tile::S6,
        Tile::S7,
        Tile::M8,
        Tile::M8,
        Tile::P9,
    ];
    // Fewer points to expect rule it out by default.
    let balanced = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::WorthwhileCall);
    let pons = |config: CpuConfig| offered(config, &hand, Tile::M8).should_pon();
    assert!(!pons(balanced.clone()));
    assert!(!pons(balanced.clone().with_call_style(CallStyle::Closer)));
    assert!(pons(balanced.with_call_style(CallStyle::Wider)));

    // PR #477 review: late in the hand, with the 2s dora, the pon keeps 85% of
    // the points to expect. Only a call for tenpai may cost some of them.
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let mut late = offered(strong.with_call_style(CallStyle::Wider), &hand, Tile::M8);
    late.state.remaining_tiles = 16;
    late.state.dora_indicators = types(&[Tile::S1]);
    assert!(!late.should_pon());
}

#[test]
fn test_keeps_the_last_safe_tile_while_building() {
    // #400: two steps from tenpai with isolated 1s, 9s and West, which
    // shows three copies. Without the group West goes first (#147); with
    // it a terminal goes and West stays for a riichi to come. The group is
    // off by default.
    let hand = types(&[
        Tile::M2,
        Tile::M3,
        Tile::M4,
        Tile::P3,
        Tile::P4,
        Tile::P6,
        Tile::P7,
        Tile::S5,
        Tile::S6,
        Tile::M7,
        Tile::M7,
        Tile::S1,
        Tile::Z3,
    ]);
    let discard = |config: CpuConfig| {
        let mut client = CpuClient::new(config);
        client.handle_event(&game_started_event(Wind::South, hand.clone()));
        client.state.all_discards[0] = types(&[Tile::Z3]);
        client.state.all_discards[2] = types(&[Tile::Z3]);
        let action = draw_mid_hand(&mut client, Tile::S9);
        thrown_tile(&action, Tile::S9)
    };
    for level in [CpuLevel::Normal, CpuLevel::Strong] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        assert_eq!(discard(config.clone()), Some(Tile::Z3), "{level:?}");
        let thrown = discard(config.with_group(HeuristicGroup::KeepSafeTile));
        assert!(
            thrown.is_some_and(|t| t == Tile::S1 || t == Tile::S9),
            "{level:?}: {thrown:?}"
        );
    }
}

// --- Live tiles in calls (#402, off by default) ---

#[test]
fn test_live_tile_calls_is_off_by_default() {
    for level in [CpuLevel::Normal, CpuLevel::Strong] {
        let config = CpuConfig::new(level, CpuPersonality::Balanced);
        assert!(!config.uses(HeuristicGroup::LiveTileCalls), "{level:?}");
        assert!(
            config
                .with_group(HeuristicGroup::LiveTileCalls)
                .uses(HeuristicGroup::LiveTileCalls),
            "{level:?}"
        );
    }
}

#[test]
fn test_live_tile_calls_closed_hand_draws_a_live_shape_itself() {
    // #402: 6p onto the closed 4-5p, with eight 3p and 6p left: the hand
    // draws them itself. Once only four are left, it calls. WorthwhileCall,
    // which refuses the call either way, is switched off.
    let default = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
        .without_group(HeuristicGroup::WorthwhileCall);
    let live_tiles = default.clone().with_group(HeuristicGroup::LiveTileCalls);
    let chi = |config: CpuConfig, discards: &[u32]| {
        let mut client = offered(config, &WHITE_PAIR_TWO_STEPS, Tile::P6);
        client.state.all_discards[2] = types(discards);
        client.select_chi_option(&[[Tile::new(Tile::P4), Tile::new(Tile::P5)]])
    };
    assert!(chi(default, &[]).is_some());
    assert_eq!(chi(live_tiles.clone(), &[]), None);
    assert!(chi(live_tiles, &[Tile::P3, Tile::P3, Tile::P3, Tile::P6]).is_some());
}

#[test]
fn test_live_tile_calls_no_call_on_a_dead_value_honour_pair() {
    // #402: the 6p chi relies on the White pair, and the other two Whites
    // are gone. Few 3p and 6p are left, so the hand would call otherwise.
    // #414's yaku-aware shanten and WorthwhileCall already refuse this
    // call, so they are switched off to see the rule on its own.
    let chi = |config: CpuConfig, whites: &[u32]| {
        let mut client = offered(config, &WHITE_PAIR_TWO_STEPS, Tile::P6);
        client.state.all_discards[2] = types(&[Tile::P3, Tile::P3, Tile::P3, Tile::P6]);
        client.state.all_discards[3] = types(whites);
        client.select_chi_option(&[[Tile::new(Tile::P4), Tile::new(Tile::P5)]])
    };
    let default = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    assert_eq!(chi(default.clone(), &[Tile::Z5, Tile::Z5]), None);
    let default = default
        .without_group(HeuristicGroup::OpenHandYaku)
        .without_group(HeuristicGroup::WorthwhileCall);
    let live_tiles = default.clone().with_group(HeuristicGroup::LiveTileCalls);
    assert!(chi(default, &[Tile::Z5, Tile::Z5]).is_some());
    assert!(chi(live_tiles.clone(), &[Tile::Z5]).is_some());
    assert_eq!(chi(live_tiles, &[Tile::Z5, Tile::Z5]), None);
}

#[test]
fn test_live_tile_calls_takes_the_chi_with_more_tiles_to_draw() {
    // #402: with a White pon, 5m onto 3-4m waits on 5m-8m, three 8m of
    // which are gone; onto 6-7m it waits on 2m-5m. The default CPU takes
    // the first option.
    let hand = [
        Tile::M3,
        Tile::M4,
        Tile::M6,
        Tile::M7,
        Tile::P2,
        Tile::P3,
        Tile::P4,
        Tile::S5,
        Tile::S5,
        Tile::S8,
    ];
    let options = [
        [Tile::new(Tile::M3), Tile::new(Tile::M4)],
        [Tile::new(Tile::M4), Tile::new(Tile::M6)],
        [Tile::new(Tile::M6), Tile::new(Tile::M7)],
    ];
    let chi = |config: CpuConfig| {
        let mut client = offered(config, &hand, Tile::M5);
        client.state.player_melds[1] = vec![Meld {
            tiles: types(&[Tile::Z5, Tile::Z5, Tile::Z5]),
            category: MeldType::Pon,
            from: MeldFrom::Opposite,
            called_tile: None,
        }];
        client.state.all_discards[2] = types(&[Tile::M8, Tile::M8, Tile::M8]);
        client.select_chi_option(&options)
    };
    let default = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    assert_eq!(chi(default.clone()), Some(options[0]));
    assert_eq!(
        chi(default.with_group(HeuristicGroup::LiveTileCalls)),
        Some(options[2])
    );
}

// --- Yaku at call (#404) ---

#[test]
fn test_broad_yaku_calls_chi_for_a_straight() {
    // Review of #443: the 3m chi keeps a Pure Straight short of one 9m,
    // but the call gate measured the hand only by the routes of #414 and
    // passed before the broad style was asked. The closed hand can expect
    // more points, so WorthwhileCall is switched off.
    let hand = types(&[
        Tile::M1,
        Tile::M2,
        Tile::M4,
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::M8,
        Tile::P2,
        Tile::P2,
        Tile::P7,
        Tile::S5,
        Tile::S6,
        Tile::Z3,
    ]);
    let chi = |yaku_calls: Option<YakuCallStyle>| {
        let mut config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
            .without_group(HeuristicGroup::WorthwhileCall);
        config.yaku_calls = yaku_calls;
        let mut client = CpuClient::new(config);
        client.handle_event(&game_started_event(Wind::South, hand.clone()));
        let action = client.handle_event(&ServerEvent::CallAvailable {
            tile: Tile::new(Tile::M3),
            discarder: Wind::East,
            calls: vec![AvailableCall::Chi {
                options: vec![[Tile::new(Tile::M1), Tile::new(Tile::M2)]],
            }],
        });
        matches!(action, Some(ClientAction::Chi { .. }))
    };

    assert!(chi(Some(YakuCallStyle::Broad)), "straight");
    assert!(!chi(Some(YakuCallStyle::Prospect)));
    assert!(!chi(None));
}

#[test]
fn test_broad_yaku_passes_on_a_chi_whose_fourth_meld_is_dead() {
    // Review of #443: with every 4s and 7s visible, 56s cannot become the
    // fourth meld, and the 3m chi leaves the Pure Straight two steps away,
    // as far as the closed hand was.
    let hand = types(&[
        Tile::M1,
        Tile::M2,
        Tile::M4,
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::M8,
        Tile::P2,
        Tile::P2,
        Tile::P7,
        Tile::S5,
        Tile::S6,
        Tile::Z3,
    ]);
    let mut config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    config.yaku_calls = Some(YakuCallStyle::Broad);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::South, hand));
    for (player, tile) in [(Wind::West, Tile::S4), (Wind::North, Tile::S7)] {
        for _ in 0..4 {
            client.handle_event(&ServerEvent::TileDiscarded {
                player,
                tile: Tile::new(tile),
                is_tsumogiri: true,
                hand_index: None,
            });
        }
    }
    let action = client.handle_event(&ServerEvent::CallAvailable {
        tile: Tile::new(Tile::M3),
        discarder: Wind::East,
        calls: vec![AvailableCall::Chi {
            options: vec![[Tile::new(Tile::M1), Tile::new(Tile::M2)]],
        }],
    });
    assert!(
        !matches!(action, Some(ClientAction::Chi { .. })),
        "{action:?}"
    );
}

#[test]
fn test_broad_yaku_passes_on_a_chi_whose_straight_and_fourth_meld_share_a_tile() {
    // Review of #443: after the 3m chi, the straight lacks 9m and the
    // second 78m needs it too, with every 6m gone. Only one 9m is left.
    let hand = types(&[
        Tile::M1,
        Tile::M2,
        Tile::M4,
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::M7,
        Tile::M8,
        Tile::M8,
        Tile::P2,
        Tile::P2,
        Tile::P7,
        Tile::Z3,
    ]);
    let mut config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    config.yaku_calls = Some(YakuCallStyle::Broad);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::South, hand));
    for (player, tile) in [(Wind::West, Tile::M6), (Wind::North, Tile::M9)] {
        for _ in 0..3 {
            client.handle_event(&ServerEvent::TileDiscarded {
                player,
                tile: Tile::new(tile),
                is_tsumogiri: true,
                hand_index: None,
            });
        }
    }
    let action = client.handle_event(&ServerEvent::CallAvailable {
        tile: Tile::new(Tile::M3),
        discarder: Wind::East,
        calls: vec![AvailableCall::Chi {
            options: vec![[Tile::new(Tile::M1), Tile::new(Tile::M2)]],
        }],
    });
    assert!(
        !matches!(action, Some(ClientAction::Chi { .. })),
        "{action:?}"
    );
}

#[test]
fn test_broad_yaku_passes_on_a_chi_that_brings_no_winnable_hand_closer() {
    // Review of #443: after the 3m chi, discarding West leaves a shape
    // tenpai on 6m and 9m with no yaku, and the Pure Straight still lacks
    // 4m and 9m. The hand is no closer to a hand it can win.
    let hand = types(&[
        Tile::M1,
        Tile::M2,
        Tile::M5,
        Tile::M6,
        Tile::M7,
        Tile::M7,
        Tile::M8,
        Tile::P2,
        Tile::P2,
        Tile::S5,
        Tile::S6,
        Tile::S7,
        Tile::Z3,
    ]);
    let mut config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    config.yaku_calls = Some(YakuCallStyle::Broad);
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::South, hand));
    let action = client.handle_event(&ServerEvent::CallAvailable {
        tile: Tile::new(Tile::M3),
        discarder: Wind::East,
        calls: vec![AvailableCall::Chi {
            options: vec![[Tile::new(Tile::M1), Tile::new(Tile::M2)]],
        }],
    });
    assert!(
        !matches!(action, Some(ClientAction::Chi { .. })),
        "{action:?}"
    );
}

// --- #401: aiming for a yaku ---

/// 123m 789p 12s White White 5m 4p 5s: one middle tile from a Half Outside
/// Hand.
fn leaning_outside_hand() -> Vec<Tile> {
    [
        Tile::M1,
        Tile::M2,
        Tile::M3,
        Tile::P7,
        Tile::P8,
        Tile::P9,
        Tile::S1,
        Tile::S2,
        Tile::Z5,
        Tile::Z5,
        Tile::M5,
        Tile::P4,
        Tile::S5,
    ]
    .map(Tile::new)
    .to_vec()
}

fn first_discard(config: CpuConfig, drawn: u32) -> (CpuClient, Option<Tile>) {
    let mut client = CpuClient::new(config);
    client.handle_event(&game_started_event(Wind::South, leaning_outside_hand()));
    let action = client.handle_event(&draw_event(drawn));
    (client, discarded_tile(&action))
}

#[test]
fn test_aimed_hand_keeps_the_honour_its_yaku_can_use() {
    // #401: with the group on, a strong CPU aims for the Half Outside Hand
    // and lets a middle tile go before the West; by default it has no aim
    // and the guest wind goes first.
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let (client, tile) =
        first_discard(strong.clone().with_group(HeuristicGroup::YakuAim), Tile::Z3);
    assert_eq!(
        client.state.aim,
        Some(aim::Aim::Yaku(aim::TargetYaku::OutsideHand))
    );
    let tile = tile.expect("the drawn West should stay").get();
    assert!([Tile::M5, Tile::P4, Tile::S5].contains(&tile), "{tile}");

    let (client, tile) = first_discard(strong, Tile::Z3);
    assert_eq!(client.state.aim, None);
    assert_eq!(tile, None, "the drawn West should go");
}

#[test]
fn test_aim_is_strong_only_and_reset_each_hand() {
    // #401: below strong no aim is chosen, even with the group on.
    let normal = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::YakuAim);
    let (client, _) = first_discard(normal, Tile::Z3);
    assert_eq!(client.state.aim, None);

    // The next hand starts without one.
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced)
        .with_group(HeuristicGroup::YakuAim);
    let (mut client, _) = first_discard(strong, Tile::Z3);
    assert!(client.state.aim.is_some());
    client.handle_event(&game_started_event(Wind::West, leaning_outside_hand()));
    assert_eq!(client.state.aim, None);
}

#[test]
fn test_new_with_rules_carries_the_score_tier_rules() {
    // #399: the riichi judgement compares score tiers, which depend on
    // mangan rounding up and counted yakuman.
    let config = CpuConfig::new(CpuLevel::Normal, CpuPersonality::Balanced);
    let cpu = CpuClient::new_with_rules(config.clone(), &Settings::new(), 0);
    assert!(cpu.state.kiriage_mangan);
    assert!(cpu.state.counted_yakuman);

    let rules = Settings {
        kiriage_mangan: false,
        counted_yakuman: false,
        ..Settings::new()
    };
    let cpu = CpuClient::new_with_rules(config, &rules, 0);
    assert!(!cpu.state.kiriage_mangan);
    assert!(!cpu.state.counted_yakuman);
}

/// What South, a strong CPU, discards of `hand` and `drawn` when West, or East
/// and West, are in riichi.
fn discard_against_riichis(
    hand: &str,
    drawn: u32,
    remaining_tiles: usize,
    riichis: &[(usize, &str)],
    scores: [i32; 4],
) -> u32 {
    let of = |tiles: &str| Hand::from(tiles).tiles().to_vec();
    let strong = CpuConfig::new(CpuLevel::Strong, CpuPersonality::Balanced);
    let mut client = CpuClient::new(strong);
    client.handle_event(&game_started_event(Wind::South, of(hand)));
    client.state.scores = scores;
    client.state.dora_indicators = types(&[Tile::Z1]);
    client.state.riichi_sticks = riichis.len();
    for &(player, river) in riichis {
        client.state.all_discards[player] = of(river);
        client.state.player_riichi[player] = true;
    }
    let action = client.handle_event(&late_draw_event(drawn, remaining_tiles, true));
    thrown_tile(&action, drawn).expect("a discard")
}

#[test]
fn test_a_tenpai_that_passed_on_its_riichi_is_worth_its_damaten() {
    // PR #480 review. 234m 68m 456p 22s 456s waits on the 7m alone. The 5p
    // keeps it, but without a riichi the hand wins too little for that risk.
    let river = "23m4p346s1234z";
    let discard = discard_against_riichis(
        "23468m456p22456s",
        Tile::P5,
        36,
        &[(0, river), (2, river)],
        [40000, 25000, 30000, 3000],
    );
    assert_eq!(discard, Tile::P4);
}

#[test]
fn test_points_at_risk_leave_the_last_discard_of_the_wall_alone() {
    // PR #480 review. One step from tenpai, the hand accepts 16 tiles without
    // White, but none will come. 1m is genbutsu.
    let discard = discard_against_riichis(
        "123456m2388p45s5z",
        Tile::Z6,
        0,
        &[(2, "1m134z")],
        [30000, 25000, 24000, 20000],
    );
    assert_eq!(discard, Tile::M1);
}
