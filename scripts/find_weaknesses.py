"""Finds the situations where the CPU loses the most value to a Mortal model.

Usage:
    python scripts/find_weaknesses.py --libriichi DIR --model MODEL.onnx --version 4 decisions.jsonl...

Reads what `cargo run -p mahjong-mjai --release --example decision_export`
wrote with `--all`. At each of the CPU's decisions, Mortal gives a value to
every legal action. The loss is the value of Mortal's own choice minus that of
the CPU's play, so it is zero where they agree. The script adds the losses up
by situation and prints one tab-separated line for each, the largest first.

See `score_decisions.py` for the model, what it needs, and its limits. As there,
the values assume that Mortal plays the rest of the game. A large loss is a
place to look, not proof of a mistake: confirm a change with
`heuristic_ablation`.

A situation is the kind of play (the CPU's and then Mortal's), the CPU's
shanten before it (a drawn tile included, 3 for three or more), whether the
CPU's hand is open, and whether an opponent has declared riichi.

Columns:
    seen        decisions in this situation where the CPU's kind of play was
                the one named first
    differ      those where Mortal chose the kind of play named second, and
                not the CPU's very action
    loss/game   total loss of those, per game, with its standard error over
                games
    share       share of the CPU's whole loss
    mean        mean loss of those
"""

import argparse
import collections
import json
import math

import score_decisions as scorer

HONOURS = "ESWNPFC"


def kind_of(index):
    """The kind of play behind one of Mortal's action indices."""
    if index < scorer.REACH:
        return "discard"
    name = scorer.action_name(index)
    return "chi" if name.startswith("chi") else name


def tile_order(tile):
    if tile in HONOURS:
        return (3, HONOURS.index(tile))
    return ("mps".index(tile[1]), int(tile[0]))


class Table:
    """What the deciding seat knows, followed from its mjai events."""

    def __init__(self, new_state=None):
        # `new_state(seat)` returns an object with `update(json)` and
        # `shanten`, such as libriichi's PlayerState.
        self.new_state = new_state
        self.state = self.seat = None
        self.clear()

    def clear(self):
        self.hand, self.riichi, self.turn = [], set(), 0
        self.melds = []

    def update(self, line):
        event = json.loads(line)
        kind = event["type"]
        if kind == "decision":
            return
        if kind == "start_game":
            self.seat = event["id"]
            if self.new_state is not None:
                self.state = self.new_state(self.seat)
        if self.state is not None:
            self.state.update(line)
        if kind == "start_kyoku":
            self.clear()
            self.hand = list(event["tehais"][self.seat])
        elif kind == "reach" and event["actor"] != self.seat:
            self.riichi.add(event["actor"])
        elif event.get("actor") != self.seat:
            return
        elif kind == "tsumo":
            self.hand.append(event["pai"])
            self.turn += 1
        elif kind == "dahai":
            self.hand.remove(event["pai"])
        elif kind == "kakan":
            self.hand.remove(event["pai"])
        elif kind in ("chi", "pon", "daiminkan", "ankan"):
            for tile in event["consumed"]:
                self.hand.remove(tile)
            self.melds.append(kind)

    def situation(self):
        """(shanten, open or closed, riichi or quiet)"""
        shanten = "?" if self.state is None else str(min(max(self.state.shanten, 0), 3))
        is_open = any(meld != "ankan" for meld in self.melds)
        return (
            shanten,
            "open" if is_open else "closed",
            "riichi" if self.riichi else "quiet",
        )

    def hand_text(self):
        return " ".join(sorted(self.hand, key=tile_order))


Loss = collections.namedtuple(
    "Loss", "game hand seat turn melds tiles situation cpu mortal loss"
)


def losses(lines, new_player, table):
    """Yields a Loss for every decision that Mortal can value."""

    def followed():
        for line in lines:
            # `evaluate` yields a decision before it reads past it, so the
            # table then stands exactly where the CPU decided.
            table.update(line)
            yield line

    for decision in scorer.evaluate(followed(), new_player):
        values = decision.values
        if values is None:
            continue
        cpu = scorer.action_index(decision.record["cpu"])
        if not math.isfinite(values[cpu]):
            continue
        best = max(range(len(values)), key=lambda index: values[index])
        yield Loss(
            decision.record["game"],
            decision.hand,
            decision.seat,
            table.turn,
            len(table.melds),
            table.hand_text(),
            table.situation(),
            cpu,
            best,
            float(values[best]) - float(values[cpu]),
        )


class Summary:
    """Losses added up by situation."""

    def __init__(self):
        self.games = set()
        self.seen = collections.Counter()
        self.differ = collections.Counter()
        self.by_game = collections.defaultdict(collections.Counter)

    def add(self, source, loss):
        # Files number their games from zero, so the file tells them apart.
        game = (source, loss.game)
        self.games.add(game)
        cpu = kind_of(loss.cpu)
        self.seen[(cpu,) + loss.situation] += 1
        if loss.cpu != loss.mortal:
            key = (cpu, kind_of(loss.mortal)) + loss.situation
            self.differ[key] += 1
            self.by_game[key][game] += loss.loss

    def total(self):
        return sum(sum(games.values()) for games in self.by_game.values())

    def rows(self):
        """One row for each situation, by falling loss."""
        count, total = len(self.games), self.total()
        out = []
        for key, games in self.by_game.items():
            loss = sum(games.values())
            mean = loss / count
            # Games without the situation lost nothing in it.
            squares = sum((value - mean) ** 2 for value in games.values())
            squares += (count - len(games)) * mean**2
            error = math.sqrt(squares / (count - 1) / count) if count > 1 else math.nan
            cpu, mortal, *situation = key
            out.append(
                [
                    f"{cpu}>{mortal}",
                    *situation,
                    self.seen[(cpu, *situation)],
                    self.differ[key],
                    mean,
                    error,
                    loss / total if total else math.nan,
                    loss / self.differ[key],
                ]
            )
        return sorted(out, key=lambda row: -row[6])


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("decisions", nargs="+", help="output of decision_export --all")
    parser.add_argument("--libriichi", required=True, metavar="DIR")
    parser.add_argument("--model", required=True, metavar="ONNX")
    parser.add_argument("--version", required=True, type=int, choices=[1, 2, 3, 4])
    parser.add_argument("--threads", type=int, default=0, help="0 uses every core")
    parser.add_argument(
        "--details", metavar="TSV", help="also write every decision that differs here"
    )
    args = parser.parse_args()

    new_player = scorer.mortal_player_factory(
        args.libriichi, args.model, args.version, args.threads
    )
    from libriichi.state import PlayerState

    summary = Summary()
    details = []
    for path in args.decisions:
        with open(path, encoding="utf-8") as lines:
            for loss in losses(lines, new_player, Table(PlayerState)):
                summary.add(path, loss)
                if loss.cpu != loss.mortal:
                    details.append((path, loss))

    header = "play shanten hand riichi seen differ loss/game se share mean".split()
    print(*header, sep="\t")
    for *names, seen, differ, mean, error, share, each in summary.rows():
        numbers = [f"{mean:.3f}", f"{error:.3f}", f"{share:.3f}", f"{each:.3f}"]
        print(*names, seen, differ, *numbers, sep="\t")
    if args.details:
        header = "file game hand seat turn shanten open riichi melds cpu mortal loss tiles"
        with open(args.details, "w", encoding="utf-8") as out:
            print(*header.split(), sep="\t", file=out)
            for path, loss in sorted(details, key=lambda row: -row[1].loss):
                print(
                    path,
                    loss.game,
                    loss.hand,
                    loss.seat,
                    loss.turn,
                    *loss.situation,
                    loss.melds,
                    scorer.action_name(loss.cpu),
                    scorer.action_name(loss.mortal),
                    f"{loss.loss:.4f}",
                    loss.tiles,
                    sep="\t",
                    file=out,
                )


if __name__ == "__main__":
    main()
