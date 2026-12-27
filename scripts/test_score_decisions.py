"""Tests for the decision scorer, with a stand-in for Mortal."""

import json
import math
import unittest

import score_decisions as scorer


def dahai(pai):
    return [{"type": "dahai", "actor": 0, "pai": pai, "tsumogiri": False}]


def decision(cpu, alternative, variant="RouteLock", game=0):
    return {
        "type": "decision",
        "game": game,
        "variant": variant,
        "cpu": cpu,
        "alternative": alternative,
    }


def values(**by_name):
    """Values by tile name with an underscore in front; the rest illegal."""
    out = [-math.inf] * 46
    for name, value in by_name.items():
        out[scorer.TILES.index(name[1:])] = value
    return out


def scored(record, action_values):
    return scorer.Decision(record, "E1-0", 0, action_values)


class ActionIndexTests(unittest.TestCase):
    def test_discards_tell_red_fives_apart(self):
        for pai, index in [("1m", 0), ("9s", 26), ("E", 27), ("C", 33), ("5mr", 34)]:
            self.assertEqual(scorer.action_index(dahai(pai)), index)

    def test_chi_is_named_by_where_the_called_tile_sits(self):
        for pai, consumed, index in [
            ("3p", ["4p", "5pr"], 38),
            ("4p", ["3p", "5pr"], 39),
            ("5pr", ["3p", "4p"], 40),
        ]:
            chi = [{"type": "chi", "pai": pai, "consumed": consumed}]
            self.assertEqual(scorer.action_index(chi), index)

    def test_a_riichi_is_the_declaration_not_its_discard(self):
        self.assertEqual(
            scorer.action_index([{"type": "reach", "actor": 0}] + dahai("1m")), 37
        )

    def test_every_index_has_a_name(self):
        names = [scorer.action_name(index) for index in range(46)]
        self.assertEqual(len(set(names)), 46)
        self.assertEqual(names[37], "reach")
        self.assertEqual(names[45], "none")


class EvaluateTests(unittest.TestCase):
    def test_only_the_answered_event_is_evaluated_and_only_once(self):
        seen = []

        def new_player(seat):
            def react(event, evaluate_it):
                seen.append((event["type"], evaluate_it))
                return ["values"] if evaluate_it else None

            return react

        start = {"type": "start_kyoku", "bakaze": "S", "kyoku": 2, "honba": 1}
        records = [
            {"type": "start_game", "id": 3},
            start,
            {"type": "tsumo", "actor": 3, "pai": "1m"},
            decision(dahai("1m"), dahai("2m"), "A"),
            decision(dahai("1m"), dahai("3m"), "B"),
            {"type": "dahai", "actor": 3, "pai": "1m"},
            {"type": "dahai", "actor": 0, "pai": "2m"},
            decision([{"type": "none"}], [{"type": "pon"}], "A"),
        ]
        out = list(scorer.evaluate(map(json.dumps, records), new_player))

        self.assertEqual([d.record["variant"] for d in out], ["A", "B", "A"])
        self.assertTrue(all(d.values == ["values"] for d in out))
        self.assertEqual({(d.hand, d.seat) for d in out}, {("S2-1", 3)})
        self.assertEqual(
            seen,
            [
                ("start_game", False),
                ("start_kyoku", False),
                ("tsumo", True),
                ("dahai", False),
                ("dahai", True),
            ],
        )


class TallyTests(unittest.TestCase):
    def test_the_difference_is_with_the_group_minus_without_it(self):
        q = values(_1m=0.5, _2m=0.2, _3m=0.9)
        off = scorer.Tally()
        off.add(scored(decision(dahai("1m"), dahai("2m")), q))
        self.assertAlmostEqual(off.mean_and_error()[0], 0.3)
        # With `on=`, the alternative is the CPU that has the group.
        on = scorer.Tally()
        on.add(scored(decision(dahai("1m"), dahai("2m"), "on=KeepSafeTile"), q))
        self.assertAlmostEqual(on.mean_and_error()[0], -0.3)

    def test_plays_that_cannot_be_compared_are_counted_apart(self):
        tally = scorer.Tally()
        q = values(_1m=0.5, _2m=0.2)
        reach = [{"type": "reach", "actor": 0}]
        tally.add(scored(decision(reach + dahai("1m"), reach + dahai("2m")), q))
        tally.add(scored(decision(dahai("1m"), dahai("9m")), q))
        tally.add(scored(decision(dahai("1m"), dahai("2m")), None))
        tally.add(scored(decision(dahai("1m"), dahai("2m")), q))
        self.assertEqual(
            (tally.changed, tally.same, tally.illegal, tally.scored()), (4, 1, 2, 1)
        )

    def test_the_error_is_clustered_by_game(self):
        def tally(games):
            out = scorer.Tally()
            for game, difference in games:
                q = values(_1m=difference, _2m=0.0)
                out.add(scored(decision(dahai("1m"), dahai("2m"), game=game), q))
            return out

        # Repeating each game's result adds no information.
        once = tally([(0, 1.0), (1, 3.0)])
        twice = tally([(0, 1.0), (0, 1.0), (1, 3.0), (1, 3.0)])
        self.assertAlmostEqual(once.mean_and_error()[0], 2.0)
        self.assertAlmostEqual(once.mean_and_error()[1], 1.0)
        self.assertAlmostEqual(twice.mean_and_error()[1], 1.0)

    def test_mortals_own_choice_is_counted(self):
        tally = scorer.Tally()
        record = decision(dahai("1m"), dahai("2m"))
        tally.add(scored(record, values(_1m=0.9, _2m=0.2)))
        tally.add(scored(record, values(_1m=0.1, _2m=0.2)))
        tally.add(scored(record, values(_1m=0.3, _2m=0.2, _3m=0.8)))
        self.assertEqual((tally.picks_with, tally.picks_without), (1, 1))
        self.assertEqual(tally.prefers, 2)
        self.assertIn("picks_other=0.333", tally.row())


if __name__ == "__main__":
    unittest.main()
