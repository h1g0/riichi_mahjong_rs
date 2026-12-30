"""Tests for the weakness finder, with a stand-in for Mortal."""

import json
import math
import types
import unittest

import find_weaknesses as finder
import score_decisions as scorer

HAND = ["1m", "1m", "3m", "7m", "1p", "3p", "4p", "8p", "1s", "1s", "E", "S", "C"]


def event(kind, **fields):
    return json.dumps({"type": kind, **fields})


def dahai(actor, pai):
    return event("dahai", actor=actor, pai=pai, tsumogiri=False)


def decision(*cpu, game=0):
    return event("decision", game=game, cpu=list(cpu))


def start(seat=1):
    hidden = ["?"] * 13
    hands = [HAND if other == seat else hidden for other in range(4)]
    return [
        event("start_game", id=seat),
        event("start_kyoku", bakaze="E", kyoku=1, honba=0, tehais=hands),
    ]


def discard(pai):
    return {"type": "dahai", "actor": 1, "pai": pai, "tsumogiri": False}


def values(**by_name):
    """Values by action name with an underscore in front; the rest illegal."""
    names = [scorer.action_name(index) for index in range(46)]
    out = [-math.inf] * 46
    for name, value in by_name.items():
        out[names.index(name[1:])] = value
    return out


def loss(cpu, mortal, amount, game=0, situation=("1", "closed", "quiet")):
    names = [scorer.action_name(index) for index in range(46)]
    return finder.Loss(
        game, "E1-0", 0, 1, 0, "", situation, names.index(cpu), names.index(mortal), amount
    )


class TableTests(unittest.TestCase):
    def follow(self, lines):
        table = finder.Table()
        for line in lines:
            table.update(line)
        return table

    def test_the_hand_follows_draws_discards_and_calls(self):
        table = self.follow(
            start()
            + [
                event("tsumo", actor=1, pai="5mr"),
                dahai(1, "E"),
                event("tsumo", actor=2, pai="?"),
                dahai(2, "1m"),
                event("pon", actor=1, target=2, pai="1m", consumed=["1m", "1m"]),
            ]
        )
        self.assertEqual(table.hand_text(), "3m 5mr 7m 1p 3p 4p 8p 1s 1s S C")
        self.assertEqual(table.turn, 1)
        self.assertEqual(table.situation(), ("?", "open", "quiet"))

    def test_a_closed_quad_keeps_the_hand_closed(self):
        lines = start() + [
            event("ankan", actor=1, consumed=["1m", "1m", "1s", "1s"]),
        ]
        table = self.follow(lines)
        self.assertEqual(table.melds, ["ankan"])
        self.assertEqual(table.situation()[1], "closed")

    def test_only_an_opponents_riichi_counts_and_only_in_its_hand(self):
        own = start() + [event("reach", actor=1)]
        self.assertEqual(self.follow(own).situation()[2], "quiet")
        other = start() + [event("reach", actor=3)]
        self.assertEqual(self.follow(other).situation()[2], "riichi")
        self.assertEqual(self.follow(other + start()).situation()[2], "quiet")

    def test_shanten_comes_from_the_state_and_is_grouped(self):
        for shanten, expected in [(-1, "0"), (0, "0"), (2, "2"), (5, "3")]:
            state = types.SimpleNamespace(shanten=shanten, update=lambda line: None)
            table = finder.Table(lambda seat: state)
            for line in start():
                table.update(line)
            self.assertEqual(table.situation()[0], expected)


class LossesTests(unittest.TestCase):
    def run_losses(self, lines, by_event):
        def new_player(seat):
            def react(event, evaluate_it):
                return by_event.get(event["type"]) if evaluate_it else None

            return react

        return list(finder.losses(lines, new_player, finder.Table()))

    def test_the_loss_is_against_mortals_choice_at_the_decision(self):
        lines = start() + [
            event("tsumo", actor=1, pai="9s"),
            decision(discard("1m")),
            dahai(1, "1m"),
            event("reach", actor=2),
        ]
        out = self.run_losses(lines, {"tsumo": values(_1m=0.5, _E=2.0, _9s=1.0)})
        self.assertEqual(len(out), 1)
        self.assertAlmostEqual(out[0].loss, 1.5)
        self.assertEqual(scorer.action_name(out[0].mortal), "E")
        # The table is as the CPU saw it, before the discard and the riichi.
        self.assertEqual(out[0].tiles.split().count("1m"), 2)
        self.assertEqual(out[0].situation[2], "quiet")

    def test_decisions_mortal_cannot_value_are_left_out(self):
        lines = start() + [
            event("tsumo", actor=1, pai="9s"),
            decision(discard("1m")),
        ]
        self.assertEqual(self.run_losses(lines, {}), [])
        self.assertEqual(self.run_losses(lines, {"tsumo": values(_E=1.0)}), [])


class SummaryTests(unittest.TestCase):
    def test_losses_add_up_by_situation_over_every_game(self):
        summary = finder.Summary()
        # Two games lose 3 and 1 on discards, and a third agrees throughout.
        summary.add("a", loss("1m", "E", 3.0, game=0))
        summary.add("b", loss("1m", "2m", 1.0, game=0))
        summary.add("b", loss("1m", "1m", 0.0, game=1))
        summary.add("a", loss("pon", "none", 1.0, game=0))
        rows = summary.rows()
        self.assertEqual([row[0] for row in rows], ["discard>discard", "pon>none"])
        play, *situation, seen, differ, mean, error, share, each = rows[0]
        self.assertEqual(situation, ["1", "closed", "quiet"])
        self.assertEqual((seen, differ), (3, 2))
        self.assertAlmostEqual(mean, 4 / 3)
        # Losses 3, 1 and 0: sample variance 7/3, over three games.
        self.assertAlmostEqual(error, math.sqrt(7 / 9))
        self.assertAlmostEqual(share, 0.8)
        self.assertAlmostEqual(each, 2.0)

    def test_situations_are_kept_apart(self):
        summary = finder.Summary()
        summary.add("a", loss("1m", "E", 1.0))
        summary.add("a", loss("1m", "E", 2.0, situation=("1", "closed", "riichi")))
        summary.add("a", loss("chi_low", "none", 3.0))
        summary.add("a", loss("chi_high", "none", 3.0))
        rows = summary.rows()
        self.assertEqual([row[0] for row in rows][0], "chi>none")
        self.assertEqual(rows[0][5], 2)
        self.assertEqual(len(rows), 3)


if __name__ == "__main__":
    unittest.main()
