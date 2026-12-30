# Contributing to Riichi Mahjong RS

[日本語版はこちら](./docs/CONTRIBUTING.ja.md)

Thanks for taking an interest in this project. It is a Japanese Riichi Mahjong
implementation in Rust: a rules engine, a CPU opponent, a Macroquad client that
runs natively and in the browser, and a WebSocket server for online play.

Bug reports, rule corrections, CPU-strategy improvements, translations, and
documentation fixes are all welcome. This document covers how to build, test,
and submit changes. For a map of the codebase, read
[docs/architecture.md](docs/architecture.md).

## Table of contents

- [Getting set up](#getting-set-up)
- [Build, run, and test](#build-run-and-test)
- [Before you commit](#before-you-commit)
- [Branches, commits, and pull requests](#branches-commits-and-pull-requests)
- [Coding conventions](#coding-conventions)
- [Good first issues](#good-first-issues)
- [Where to ask questions](#where-to-ask-questions)

## Getting set up

You need a recent stable Rust toolchain. Install it with
[rustup](https://rustup.rs) if you do not have one.

```sh
rustc --version
cargo --version
```

Clone the repository:

```sh
git clone https://github.com/h1g0/riichi_mahjong_rs.git
cd riichi_mahjong_rs
```

The native client and the servers need nothing else. For the browser (WASM)
build you also need the WASM target, plus Bash with the standard Unix utilities
and Python 3:

```sh
rustup target add wasm32-unknown-unknown
```

### Codex configuration

The project-local [`.codex/config.toml`](.codex/config.toml) selects GPT-6 Astra
with `xhigh` reasoning effort for development. Codex loads project configuration
only for trusted projects. Explicit task or CLI choices can override defaults;
check the selected model and effort when starting a task. See the official
[configuration guide](https://learn.chatgpt.com/docs/config-file/config-basic).

Keep model settings in that file and working instructions in [AGENTS.md](AGENTS.md).
The configuration preserves the initial Astra baseline. Before changing effort
or instructions further, compare the same task and starting commit in separate
checkouts: a rules/mjai regression, an online synchronization change, and a
Japanese/English UI change that runs in WASM. Record correctness, required-check
results, unnecessary clarification pauses, out-of-scope changes, elapsed time,
and usage when available. Keep the starting settings and instructions so a
regression can be rolled back. Existing passing game tests alone do not establish
an improvement in agent behavior.

## Build, run, and test

### Tests

```sh
cargo test
```

Most work happens in one crate at a time, and a scoped run is much faster:

```sh
cargo test -p mahjong-core
cargo test -p mahjong-server
```

CI runs `cargo test --workspace --all-targets --all-features --locked`, so a
change that passes locally with the default flags can still fail there if it
breaks an example or an integration test.

### The native client

```sh
cargo run -p mahjong-client
```

Pressing `F12` saves a PNG screenshot to `screenshots/`.

### The browser client

```sh
bash scripts/vercel-build.sh
```

```sh
python -m http.server 8080 --directory public
```

Then open <http://127.0.0.1:8080>.

The script builds `mahjong-client` for `wasm32-unknown-unknown`, copies
`mq_js_bundle.js` from the Macroquad version that `Cargo.lock` resolved, and
assembles everything under `public/`. `public/` is generated output — do not
hand-edit it; edit `assets/web/` instead.

Two WASM constraints are deliberate and easy to break by accident:

- `.cargo/config.toml` sets `getrandom_backend="custom"`, because Miniquad's
  WASM loader does not use wasm-bindgen.
  `crates/mahjong-client/src/wasm_rng.rs` supplies that backend.
- **Do not add a wasm-bindgen dependency.** Browser APIs are reached through
  hand-written JavaScript glue shipped with the web assets.

### The online server

```sh
cargo run -p mahjong-net-server
```

It listens on `PORT` (default `8080`), serves the WebSocket endpoint at `/ws`,
and answers `GET /healthz`. To point a native client at it:

```sh
MAHJONG_SERVER_URL=ws://127.0.0.1:8080/ws cargo run -p mahjong-client
```

Note that when `ALLOWED_ORIGINS` (or the legacy `ALLOWED_ORIGIN`) is set, native
clients are rejected with HTTP 403, because they send no `Origin` header. Leave
both unset for local development. The full list of server environment variables
is in the [README](README.md#online-multiplayer-server).

### CPU simulations

Changes to the CPU AI should be checked against a batch of games rather than a
single one:

```sh
cargo run -p mahjong-server --release --example cpu_simulation -- 100 42 2>/dev/null
```

The arguments are the number of games and the base seed. Results are
deterministic for a given seed and dependency set, so running this before and
after a heuristics change and comparing win rates, deal-in rates, and average
placement works as a regression check. Quote the before/after numbers in the
pull request.

To see what one heuristic contributes, play the full CPU against a copy with
that heuristic switched off. Heuristics are grouped by `HeuristicGroup` in
`crates/mahjong-server/src/cpu/heuristics.rs`, and
`CpuConfig::without_group` switches off one group:

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 NoYakuCall GoodShapeRiichi
```

The arguments are the number of game pairs, the seed, the number of threads,
and the groups to measure. Groups joined with `+` are switched off together,
and `all` switches off every heuristic. Each pair plays the same walls twice
with the seats swapped, so the luck of the draw cancels out; even so, effects of
a few hundredths of a placement need thousands of pairs.

Games are East-only. `--hanchan`, right after the number of threads, plays
East-South games instead. Each takes about twice as long, and the South round
gives rules about the game's second half and final hand more hands to act in:

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 1000 3 8 --hanchan NoYakuCall
```

A group that is switched off also stops base logic that makes the same play,
such as the value-honour pon in `should_pon`, so the CPU without it lacks the
play itself. Two groups can still make the same play, and then switching off
either one alone shows little even when the play matters. Measure them together
(`Mawashi+Keishiki`), or switch one off in both CPUs with `--base`:

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 --base Mawashi Keishiki
```

A group can also cover part of another. `RouteLock` keeps discards to the
route `preferred_form` chooses, and each rule that chooses it has a group of
its own: `FewPairsStandard` (#154), `CompositeStandard` (#155) and
`StiffSevenPairs` (#156). Switching one of them off lifts only that rule's
choice between the standard form and seven pairs: the hands it decides discard
by the closer of the two, and a Thirteen Orphans hand that is not the route
still costs. Switching `RouteLock` off lifts the route lock from every hand.
`RouteAcceptance` counts the tiles a discard can draw along that route rather
than toward the nearest form, and does nothing with `RouteLock` off.
`FewPairsStandard`, `CompositeStandard` and `RouteAcceptance` are off by
default (see below), so switch them on with `on=` to measure them:

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 1000 3 8 --hanchan --base on=CompositeStandard CompositeStandard StiffSevenPairs
```

A group that plays weaker than the CPU without it can stay in the code,
switched off by default, so that it can be measured again when the logic around
it changes. List it in `HeuristicGroup::OFF_BY_DEFAULT` with the measurement
and the issue number in a comment, say in its doc comment that it is off by
default, and test it switched on with `CpuConfig::with_group` as well as off in
the default CPU. Such a group must not stop base logic through
`CpuConfig::allows_base_play`, or the default CPU would lose that play. In the
measurement, `on=<group>` switches it on, so this measures it with the same
sign as the other groups:

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 --base on=KeepSafeTile KeepSafeTile
```

In place of a group, `calls=<style>` changes only how a CPU calls and keeps the
rest of its personality: `closed` never calls, `value` makes only value-honour
pons, `closer` makes every call that brings tenpai closer, and `wider` also
makes calls that keep the distance but leave more tiles to draw. Call
restrictions such as `NoYakuCall` apply in every style. To play two styles
against each other, give one to both CPUs with `--base` and measure the others:

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 --base calls=closer calls=closed calls=value calls=wider
```

`yaku=<style>` sets which yaku a call may rely on. `settled` makes only calls
whose yaku is settled when made (a value-honour triplet, simples only, or a
flush), `kuitan` also allows All Simples with up to two terminals or honours
still to discard, `prospect` calls on any yaku prospect as the CPU does now,
and `broad` also counts Mixed Triple Sequence and Pure Straight prospects and
keeps their tiles after the call:

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 yaku=settled yaku=kuitan yaku=broad
```

`chase=<style>` sets how a closed tenpai answers an opponent's riichi: with a
chasing riichi or dama. `always` always declares and `damaten` never does.
`mangan` declares when riichi makes every wait mangan or better, `not-top`
declares unless in first place alone, and `last` only in last place alone.
`good-shape` declares with six or more live waits, and `shape-or-mangan` with
six or more live waits or a mangan. A tenpai with no yaku but riichi still
declares, and one with no live wait or no draw left stays dama, in every style:

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 chase=always chase=damaten chase=mangan
```

A second example counts, for each group, the decisions it has a say in
(`applied`) and the decisions that switching it off changes (`changed`). A
group that never applies had no chance; one that applies often but changes
little overlaps other logic. A difference near zero therefore does not by
itself show that a group is useless. Groups that are off by default are left
out:

```sh
cargo run -p mahjong-server --release --example heuristic_probe -- 200 11 8
```

### mjai tooling

The CPU opponent can be run as an [mjai](https://mjai.app) bot, and games can be
exported as mjai logs for review by existing tools:

```sh
cargo run -p mahjong-mjai --bin mjai-bot -- --level strong --name my-bot
```

```sh
cargo run -p mahjong-mjai --example mjai_export -- 42 > game.mjson
```

Games from elsewhere go the other way. Convert a Tenhou or Mahjong Soul record
into mjai with one of the existing converters, then replay it through the
engine, which compares every result with the one the log reports:

```sh
cargo run -p mahjong-mjai --bin mjai-import -- --rules tenhou game.mjson
```

It exits non-zero when the log and this project disagree on han, minipoints,
payments, or who was ready at an exhaustive draw, so a batch of logs works as a
regression check on the rules engine. Because mjai carries no rule set, pass the
`--rules` the log was actually played under; a disagreement caused by the wrong
rule set looks exactly like a bug.

A stronger mjai AI can also judge the CPU's heuristics. Duplicate games need
thousands of pairs to show a small effect; this looks only at the decisions a
heuristic changes. `decision_export` plays games and writes out those
decisions, with the play the CPU made and the play it would have made without
the group (`on=<group>`: with it, for a group that is off by default):

```sh
cargo run -p mahjong-mjai --release --example decision_export -- 20 31 4 --hanchan RouteLock IsolatedFirst > decisions.jsonl
```

The arguments are the number of games, the seed, the number of threads, and the
groups. `scripts/score_decisions.py` then has a
[Mortal](https://github.com/Equim-chan/Mortal) model put a value on both plays:

```sh
python scripts/score_decisions.py --libriichi path/to/dir --model model.onnx --version 4 decisions.jsonl
```

A positive `d_value` means that Mortal prefers the play with the heuristic. A
group that changed no decision has no line. The script's header explains every
column and what it needs: `libriichi` built from Mortal's source, a Mortal model
exported to ONNX, numpy, and onnxruntime. **Never commit Mortal's code or
weights here**; their licenses differ from this project's.

The values assume that Mortal plays on after the decision, so they can be wrong
about what suits this CPU. Use hanchan, since Mortal models are usually trained
on them; compare the sign between two models; and confirm the finding with
`heuristic_ablation` before changing a default.

To look for weaknesses that no group covers, export every decision and let
`scripts/find_weaknesses.py` compare each with Mortal's own choice. It adds the
lost value up by situation, the largest loss first, and `--details` lists the
plays with their hands:

```sh
cargo run -p mahjong-mjai --release --example decision_export -- 12 51 4 --hanchan --all > decisions.jsonl
python scripts/find_weaknesses.py --libriichi path/to/dir --model model.onnx --version 4 --details losses.tsv decisions.jsonl
```

## Before you commit

During implementation, run the relevant crate or regression tests first. Before
reporting a change complete or committing it, run the following checks from the
repository root, one command at a time, and check each exit status:

```sh
cargo fmt --all -- --check
```

```sh
cargo build --workspace --locked
```

```sh
cargo test --workspace --all-targets --all-features --locked
```

```sh
cargo test --workspace --doc --all-features --locked
```

```sh
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
```

```sh
git diff --check
```

The Cargo commands match CI's native checks and additionally cover doc tests,
which `--all-targets` does not run. If formatting fails, run `cargo fmt --all`,
then check it again. Once the required checks pass, repeat or broaden them only
when a later change, a failure, or an unresolved concern justifies it. Report
environment or permission failures separately from code failures.

Add verification appropriate to the changed behavior:

| Change | Additional verification |
|---|---|
| WASM code, shared code used by WASM, browser assets, or web build tooling | Run the WASM Clippy command below and `bash scripts/vercel-build.sh`; serve `public/` and exercise the affected browser flow. |
| UI or displayed text | Check the affected flow in Japanese and English and capture before/after screenshots, including the browser client. |
| Online protocol, connection, or synchronization | Exercise the affected room, reconnect, rejected-action, or resync flow with the local server. |
| CPU strategy | Compare the same seeds and dependency set using [CPU simulations](#cpu-simulations). |
| Documentation or configuration | Check links, translated editions, configuration syntax, and effective settings; add no Rust tests that merely duplicate document text. |

```sh
cargo clippy -p mahjong-client --target wasm32-unknown-unknown --all-targets --locked -- -D warnings
```

CI also builds the web client for every pull request; a local native check is not
evidence that the WASM build or browser behavior passed.

Also:

- **Add tests for new functionality.** Unit tests live next to the code they
  cover (a `mod tests` in the same file, or a sibling `*_tests.rs`).
- **Add a regression test for every bug fix**, and mention the issue number in
  the test name or a comment so the next reader knows what it guards.
- **Check `mahjong-core` first.** Before adding game logic to `mahjong-server`
  or `mahjong-client`, make sure it does not already exist in the core crate.
  Shanten, yaku, fu, and score calculation belong there, not in the callers.

## Branches, commits, and pull requests

Branch names follow `{type}/{issue-number}-{english-branch-name}`:

- `fix` — a bug fix
- `feat` — a new feature
- `misc` — anything else (docs, refactors, tooling)

For example, `fix/#87-hide-dora-on-draw-result`.

Commit messages and pull request descriptions must be written in **English**,
even though much of the domain vocabulary is Japanese. Explain **why** the
change is being made; the code already says what it does.

A good pull request:

- targets `main` and stays focused on one issue,
- links the issue it addresses,
- says how it was verified (which tests, which manual steps, and simulation
  numbers for CPU changes),
- includes a screenshot for anything that changes the UI.

## Coding conventions

### Terminology

Riichi Mahjong terms are fixed by the
[Ubiquitous Language Glossary](docs/glossary.md)
([Japanese edition](docs/glossary.ja.md)). English names follow the World Riichi
Championship (WRC) Rules 2025. Use those names in code, comments, and
documentation, and extend the glossary if you introduce a term it does not
cover.

Where recognition is helped by it, append the Japanese in parentheses:
`liability payment (pao / 包)`.

### Comments

The project follows one maxim: code says **how**, tests say **what**, commit
logs say **why**, and code comments say **why not**.

- Non-doc comments (`//`) must carry a constraint, a rejected simpler
  alternative, or a bug being avoided — cite the issue number, e.g. `#294`.
  Comments that restate what the code plainly does get deleted.
- Doc comments (`///`, `//!`) document the API: purpose, invariants, units, and
  edge cases. Keep them even when they are short. A `//!` header on every module
  is the convention here, and it is what makes the codebase navigable.
- Write all comments in English.
- **Do not translate or alter Japanese inside string literals** — UI text, i18n
  strings, and test data are content, not commentary.

### User-visible text

The client UI is multilingual (Japanese and English). Fixed strings live in the
`Key` enum in `crates/mahjong-client/src/i18n/mod.rs`, which requires every
language to be filled in per key, so a missing translation is a compile error
rather than a silent fallback. Do not hard-code a display string in the
renderer.

## Good first issues

Issues labelled
[`good first issue`](https://github.com/h1g0/riichi_mahjong_rs/labels/good%20first%20issue)
are self-contained: they touch a small number of files and do not require
knowing the rules engine as a whole. `documentation` and `help wanted` are worth
a look too.

If nothing is labelled at the moment, open an issue describing what you would
like to work on — that is also the best way to check that nobody else has
started. Please claim an issue by commenting on it before opening a pull request
for it.

## Where to ask questions

- **Bugs and feature requests**: open an
  [issue](https://github.com/h1g0/riichi_mahjong_rs/issues/new/choose).
- **Questions about the codebase, a rules interpretation, or how to approach a
  change**: open an issue with the `question` label, or ask in the issue you are
  working on. Japanese and English are both fine — the maintainer reads both.
  Only committed artefacts (commit messages, pull request descriptions, comments
  in code) have to be in English.

By contributing, you agree that your contributions are licensed under this
project's [MIT License](LICENSE).
