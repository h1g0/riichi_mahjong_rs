"""Scores the decisions a CPU heuristic changes with a Mortal model.

Usage:
    python scripts/score_decisions.py --libriichi DIR --model MODEL.onnx --version 4 decisions.jsonl

Reads what `cargo run -p mahjong-mjai --release --example decision_export`
wrote. At each changed decision, Mortal gives a value to every legal action;
the script compares the value of the play with the heuristic to the value of
the play without it, and prints one tab-separated line per heuristic group.

Neither Mortal nor any weights ship with this project, whose license differs
from theirs. Build `libriichi` from https://github.com/Equim-chan/Mortal and
pass the directory holding `libriichi.so` (`libriichi.pyd` on Windows), and
pass a model exported to ONNX with inputs `obs` and `mask` and the action
values as its output. `--version` is the model's observation version. Needs
numpy and onnxruntime.

Columns:
    changed   decisions the group changes
    scored    those Mortal can tell apart; the rest are `same` (both plays are
              one action to Mortal, such as two riichi discards) or `illegal`
              (Mortal does not offer one of the plays)
    d_value   mean value with the group minus without it, positive when Mortal
              prefers the heuristic, with its standard error clustered by game
    prefers   share of scored decisions where the play with the group is
              valued higher
    picks_*   share where Mortal's own choice is the play with the group,
              the play without it, or something else

Values are in the model's own unit, not points or placements, and assume that
Mortal plays the rest of the game. Compare signs between models rather than
sizes, and confirm a finding with `heuristic_ablation`.
"""

import argparse
import collections
import json
import math
import sys

TILES = [f"{n}{suit}" for suit in "mps" for n in range(1, 10)]
TILES += ["E", "S", "W", "N", "P", "F", "C", "5mr", "5pr", "5sr"]

# Mortal's action space after the 37 discards.
REACH, CHI_LOW, PON, KAN, HORA, RYUKYOKU, PASS = 37, 38, 41, 42, 43, 44, 45


def action_index(actions):
    """Mortal's index for a play, given as the mjai events declaring it."""
    first = actions[0]
    kind = first["type"]
    if kind == "dahai":
        return TILES.index(first["pai"])
    if kind == "chi":
        # Low, middle and high name where the called tile sits in the run.
        called = int(first["pai"][0])
        return CHI_LOW + sum(int(tile[0]) < called for tile in first["consumed"])
    return {
        "reach": REACH,
        "pon": PON,
        "daiminkan": KAN,
        "ankan": KAN,
        "kakan": KAN,
        "hora": HORA,
        "ryukyoku": RYUKYOKU,
        "none": PASS,
    }[kind]


Decision = collections.namedtuple("Decision", "record hand seat values")


def evaluate(lines, new_player):
    """Yields a Decision for every decision record in `lines`.

    `new_player(seat)` returns a function that takes one mjai event and
    whether to evaluate it, and returns the values of Mortal's actions (-inf
    where illegal), or None where the seat has nothing to decide.
    """
    player = seat = hand = pending = None
    values = None
    for line in lines:
        record = json.loads(line)
        if record["type"] == "decision":
            # The event is held until here so that only it is evaluated, and
            # decisions sharing it are evaluated once.
            if pending is not None:
                values = player(pending, True)
                pending = None
            yield Decision(record, hand, seat, values)
            continue
        if pending is not None:
            player(pending, False)
        pending = record
        if record["type"] == "start_game":
            seat = record["id"]
            player = new_player(seat)
        elif record["type"] == "start_kyoku":
            hand = f"{record['bakaze']}{record['kyoku']}-{record['honba']}"


class Tally:
    """Results for one heuristic group."""

    def __init__(self):
        self.changed = self.same = self.illegal = 0
        self.prefers = self.picks_with = self.picks_without = 0
        self.by_game = collections.defaultdict(list)

    def add(self, decision):
        """Counts a decision; returns its row for `--details`, or None."""
        record, values = decision.record, decision.values
        self.changed += 1
        cpu = action_index(record["cpu"])
        alternative = action_index(record["alternative"])
        # `on=` compares with a CPU that has the group, the rest with one
        # that lacks it.
        if record["variant"].startswith("on="):
            with_group, without = alternative, cpu
        else:
            with_group, without = cpu, alternative
        if with_group == without:
            self.same += 1
            return None
        if values is None or not all(
            math.isfinite(values[index]) for index in (with_group, without)
        ):
            self.illegal += 1
            return None
        difference = float(values[with_group]) - float(values[without])
        best = max(range(len(values)), key=lambda index: values[index])
        self.by_game[record["game"]].append(difference)
        self.prefers += difference > 0
        self.picks_with += best == with_group
        self.picks_without += best == without
        return [with_group, without, best, difference]

    def scored(self):
        return sum(len(differences) for differences in self.by_game.values())

    def mean_and_error(self):
        """Mean difference and its standard error.

        Decisions in one game share its hands, so games are the independent
        unit; treating each decision as one would understate the error.
        """
        count = self.scored()
        if count == 0:
            return math.nan, math.nan
        mean = sum(map(sum, self.by_game.values())) / count
        games = len(self.by_game)
        if games < 2:
            return mean, math.nan
        spread = sum((sum(d) - mean * len(d)) ** 2 for d in self.by_game.values())
        return mean, math.sqrt(spread * games / (games - 1)) / count

    def row(self):
        mean, error = self.mean_and_error()
        scored = self.scored()
        share = lambda count: f"{count / scored:.3f}" if scored else "nan"
        neither = scored - self.picks_with - self.picks_without
        return [
            f"changed={self.changed}",
            f"scored={scored}",
            f"same={self.same}",
            f"illegal={self.illegal}",
            f"d_value={mean:+.4f}",
            f"se={error:.4f}",
            f"prefers={share(self.prefers)}",
            f"picks_with={share(self.picks_with)}",
            f"picks_without={share(self.picks_without)}",
            f"picks_other={share(neither)}",
        ]


def action_name(index):
    if index < len(TILES):
        return TILES[index]
    names = ["reach", "chi_low", "chi_mid", "chi_high", "pon", "kan", "hora"]
    return (names + ["ryukyoku", "none"])[index - REACH]


def mortal_player_factory(libriichi, model, version, threads):
    """Players backed by a Mortal ONNX model, for `evaluate`."""
    sys.path.insert(0, libriichi)
    import numpy
    import onnxruntime
    from libriichi.mjai import Bot

    options = onnxruntime.SessionOptions()
    options.intra_op_num_threads = threads
    session = onnxruntime.InferenceSession(
        model, options, providers=["CPUExecutionProvider"]
    )

    class Engine:
        engine_type = "mortal"
        name = "score_decisions"
        is_oracle = False
        # Quick evaluation answers some decisions without values.
        enable_quick_eval = False
        enable_rule_based_agari_guard = False

        def __init__(self):
            self.version = version
            self.values = None

        def react_batch(self, observations, masks, _invisible):
            masks = numpy.stack(masks).astype(bool)
            inputs = {
                "obs": numpy.stack(observations).astype(numpy.float32),
                "mask": masks,
            }
            values = session.run(None, inputs)[0]
            values = numpy.where(masks, values, -numpy.inf)
            # Where a quad is possible, the choice of its tile comes first
            # and the decision itself last.
            self.values = values[-1]
            return (
                values.argmax(-1).tolist(),
                values.tolist(),
                masks.tolist(),
                [True] * len(masks),
            )

    def new_player(seat):
        engine = Engine()
        bot = Bot(engine, seat)

        def react(event, evaluate_it):
            engine.values = None
            bot.react(json.dumps(event), can_act=evaluate_it)
            return engine.values

        return react

    return new_player


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("decisions", help="output of decision_export")
    parser.add_argument("--libriichi", required=True, metavar="DIR")
    parser.add_argument("--model", required=True, metavar="ONNX")
    parser.add_argument("--version", required=True, type=int, choices=[1, 2, 3, 4])
    parser.add_argument("--threads", type=int, default=0, help="0 uses every core")
    parser.add_argument(
        "--details", metavar="TSV", help="also write every scored decision here"
    )
    args = parser.parse_args()

    new_player = mortal_player_factory(
        args.libriichi, args.model, args.version, args.threads
    )
    tallies = collections.defaultdict(Tally)
    details = []
    with open(args.decisions, encoding="utf-8") as lines:
        for decision in evaluate(lines, new_player):
            variant = decision.record["variant"]
            row = tallies[variant].add(decision)
            if row is not None:
                *actions, difference = row
                details.append(
                    [variant, decision.record["game"], decision.hand, decision.seat]
                    + [action_name(index) for index in actions]
                    + [f"{difference:+.4f}"]
                )
    for variant, tally in tallies.items():
        print("\t".join([variant] + tally.row()))
    if args.details:
        header = "variant game hand seat with without mortal d_value".split()
        with open(args.details, "w", encoding="utf-8") as out:
            for row in [header] + details:
                print(*row, sep="\t", file=out)


if __name__ == "__main__":
    main()
