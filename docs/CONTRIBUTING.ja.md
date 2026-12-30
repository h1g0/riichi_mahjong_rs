# コントリビューションガイド

[English version](../CONTRIBUTING.md)

このプロジェクトに興味を持っていただきありがとうございます。本プロジェクトは
Rust による日本リーチ麻雀の実装です。ルールエンジン、CPU 対戦相手、ネイティブと
ブラウザの両方で動作する Macroquad 製クライアント、そしてオンライン対戦用の
WebSocket サーバーで構成されています。

バグ報告、ルールの誤りの指摘、CPU の打ち筋の改善、翻訳、ドキュメントの修正、
いずれも歓迎します。このドキュメントでは、ビルド・テストの方法と変更の出し方を
説明します。コードベースの全体像は
[docs/architecture.ja.md](./architecture.ja.md) を参照してください。

## 目次

- [環境の準備](#環境の準備)
- [ビルド・実行・テスト](#ビルド実行テスト)
- [コミット前に](#コミット前に)
- [ブランチ・コミット・プルリクエスト](#ブランチコミットプルリクエスト)
- [コーディング規約](#コーディング規約)
- [Good first issue](#good-first-issue)
- [質問する場所](#質問する場所)

## 環境の準備

最新の stable な Rust ツールチェインが必要です。未インストールの場合は
[rustup](https://rustup.rs) から導入してください。

```sh
rustc --version
cargo --version
```

リポジトリを取得します。

```sh
git clone https://github.com/h1g0/riichi_mahjong_rs.git
cd riichi_mahjong_rs
```

ネイティブクライアントと各サーバーはこれだけで動きます。ブラウザ（WASM）版の
ビルドにはさらに WASM ターゲットと、標準的な Unix コマンドが揃った Bash、および
Python 3 が必要です。

```sh
rustup target add wasm32-unknown-unknown
```

### Codex の設定

プロジェクト内の [`.codex/config.toml`](../.codex/config.toml) は、開発用モデルに
GPT-6 Astra、推論強度に `xhigh` を指定します。Codex がプロジェクト設定を読み込む
のは、信頼済みのプロジェクトだけです。タスクや CLI での明示的な指定が既定値を
上書きする場合があるため、タスク開始時に選択されたモデルと推論強度を確認して
ください。詳細は公式の
[設定ガイド](https://learn.chatgpt.com/docs/config-file/config-basic) を参照してください。

モデル設定はこのファイルに、作業指示は [AGENTS.md](../AGENTS.md) に置きます。
この設定は初期の Astra 評価基準を維持します。今後、推論強度や指示を変更する前に、
同じ依頼と開始コミットを別々のチェックアウトで比較してください。題材は、ルール・
mjai の回帰修正、オンライン同期の変更、WASM で動く日英 UI の変更です。正しさ、
必須チェックの結果、不要な確認による中断、範囲外の変更、所要時間、取得できる場合は
利用量を記録します。問題があれば戻せるよう、開始時の設定と指示を残してください。
既存のゲームのテストが通るだけでは、エージェントの振る舞いが改善したとはいえません。

## ビルド・実行・テスト

### テスト

```sh
cargo test
```

作業は 1 つのクレートに閉じることが多く、対象を絞ったほうがはるかに高速です。

```sh
cargo test -p mahjong-core
```

```sh
cargo test -p mahjong-server
```

CI では `cargo test --workspace --all-targets --all-features --locked` を実行して
います。ローカルでデフォルトのフラグのまま通っていても、example や結合テストを
壊していると CI で落ちる点に注意してください。

### ネイティブクライアント

```sh
cargo run -p mahjong-client
```

`F12` を押すと `screenshots/` に PNG のスクリーンショットが保存されます。

### ブラウザクライアント

```sh
bash scripts/vercel-build.sh
```

```sh
python -m http.server 8080 --directory public
```

ブラウザで <http://127.0.0.1:8080> を開きます。

このスクリプトは `mahjong-client` を `wasm32-unknown-unknown` 向けにビルドし、
`Cargo.lock` が解決した Macroquad のバージョンから `mq_js_bundle.js` をコピーし、
一式を `public/` に組み立てます。`public/` は生成物なので直接編集せず、
`assets/web/` 側を編集してください。

WASM まわりには意図的な制約が 2 つあり、いずれも気づかずに壊しやすい箇所です。

- `.cargo/config.toml` で `getrandom_backend="custom"` を指定しています。Miniquad
  の WASM ローダーが wasm-bindgen を使わないためで、バックエンドの実装は
  `crates/mahjong-client/src/wasm_rng.rs` にあります。
- **wasm-bindgen への依存を追加しないでください。** ブラウザ API へのアクセスは、
  Web アセットに同梱している手書きの JavaScript グルーコード経由で行っています。

### オンラインサーバー

```sh
cargo run -p mahjong-net-server
```

`PORT`（デフォルト `8080`）で待ち受け、WebSocket のエンドポイントは `/ws`、
ヘルスチェックは `GET /healthz` です。ネイティブクライアントから接続するには
次のようにします。

```sh
MAHJONG_SERVER_URL=ws://127.0.0.1:8080/ws cargo run -p mahjong-client
```

なお `ALLOWED_ORIGINS`（および旧設定の `ALLOWED_ORIGIN`）が設定されていると、
`Origin` ヘッダーを送らないネイティブクライアントは HTTP 403 で拒否されます。
ローカル開発ではどちらも未設定のままにしてください。サーバーの環境変数の一覧は
[README](../README.md#online-multiplayer-server) にあります。

### CPU シミュレーション

CPU AI に手を入れたときは、1 局ではなくまとまった局数で確認してください。

```sh
cargo run -p mahjong-server --release --example cpu_simulation -- 100 42 2>/dev/null
```

引数は「対局数」と「基準シード」です。シードと依存クレートが同じであれば結果は
決定的なので、変更の前後で和了率・放銃率・平均着順を比較すればリグレッション
チェックとして機能します。プルリクエストには変更前後の数値を記載してください。

1 つのセオリーがどれだけ効いているかを見るには、そのセオリーだけを外した CPU と
完全な CPU を対戦させます。セオリーは
`crates/mahjong-server/src/cpu/heuristics.rs` の `HeuristicGroup` でまとめられて
おり、`CpuConfig::without_group` で 1 グループだけを外せます。

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 NoYakuCall GoodShapeRiichi
```

引数は「対局ペア数」「シード」「スレッド数」と、測りたいグループです。`+` で
つないだグループはまとめて外し、`all` はすべてのセオリーを外します。各ペアは
同じ牌山を席を入れ替えて 2 回打つので、配牌やツモの運は打ち消し合います。
それでも、平均着順で数百分の 1 程度の差を見分けるには数千ペアが必要です。

対局は東風戦です。スレッド数の直後に `--hanchan` を書くと、半荘戦（東南戦）で
打ちます。1 対局の時間は約 2 倍になり、南場がある分、後半やオーラスの判断をする
定石の出番が増えます。

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 1000 3 8 --hanchan NoYakuCall
```

グループを外すと、同じ打ち方をする元のロジック（`should_pon` の役牌のポンなど）も
止まるので、外した CPU はその打ち方自体をしなくなります。それでも 2 つのグループが
同じ打ち方をすることはあり、その場合はどちらか 1 つだけを外しても、打ち方が効いて
いるのに差がほとんど出ません。まとめて外して測るか（`Mawashi+Keishiki`）、
`--base` で一方を両方の CPU から外してください。

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 --base Mawashi Keishiki
```

あるグループの一部だけを受け持つグループもあります。`RouteLock` は
`preferred_form` が選んだルートに沿って切らせますが、そのルートを決める
ルールごとにもグループがあります。`FewPairsStandard`（#154）、
`CompositeStandard`（#155）、`StiffSevenPairs`（#156）です。どれか 1 つを外すと、
そのルールによる一般形か七対子かの選択だけがなくなります。そのルールがルートを
決めた手は、一般形と七対子の近い方で切り、ルートではない国士無双を追う打牌は
これまでどおり減点されます。`RouteLock` を外すと、すべての手で縛りがなくなります。
`RouteAcceptance` は、受け入れ枚数を一番近い形ではなくそのルートに沿って数える
グループで、`RouteLock` を外すと何もしません。
`FewPairsStandard`、`CompositeStandard`、`RouteAcceptance` は既定で無効なので
（次の段落を参照）、測るときは `on=` で有効にします。

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 1000 3 8 --hanchan --base on=CompositeStandard CompositeStandard StiffSevenPairs
```

外した CPU より弱くなったグループは、既定で無効にしてコードに残せます。周りの
ロジックが変わったときに測り直すためです。`HeuristicGroup::OFF_BY_DEFAULT` に
加えて、計測値と issue 番号をコメントに書き、グループの doc コメントには既定で
無効であることを書いてください。テストは、`CpuConfig::with_group` で有効にした
状態と、既定の CPU で無効になっていることの両方を書きます。このグループは
`CpuConfig::allows_base_play` で元のロジックを止めてはいけません。止めると、既定の
CPU がその打ち方をしなくなるためです。計測では `on=<グループ>` で有効にできるので、
次のようにすると、ほかのグループと同じ符号で測れます。

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 --base on=KeepSafeTile KeepSafeTile
```

グループ名の代わりに `calls=<鳴き方>` を書くと、性格のほかの値はそのままで、
鳴き方だけを変えられます。`closed` は一切鳴かず、`value` は役牌のポンだけをし、
`closer` は向聴数が下がる鳴きをすべてし、`wider` は向聴数が同じでも受け入れが
広がる鳴きもします。`NoYakuCall` などの鳴きの制限は、どの鳴き方でもそのまま
使います。2 つの鳴き方を対戦させるには、一方を `--base` で両方の CPU に指定し、
ほかを測る対象として書きます。

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 --base calls=closer calls=closed calls=value calls=wider
```

`yaku=<種類>` は、鳴きが頼りにしてよい役を決めます。`settled` は鳴いた時点で役が
確定している鳴き（役牌の刻子、中張牌だけの手、染め手）だけをし、`kuitan` は
么九牌が 2 枚まで残る喰いタンも認め、`prospect` は今と同じく役の見込みがあれば
鳴き、`broad` は三色同順と一気通貫も見込みに数えて、鳴いた後はその牌を残します。

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 yaku=settled yaku=kuitan yaku=broad
```

`chase=<方針>` は、他家のリーチを受けて門前で聴牌したときに、追っかけリーチを
かけるかダマにするかを決めます。`always` は常にリーチし、`damaten` は常にダマに
します。`mangan` はリーチするとどの待ちでも満貫以上になるときにリーチし、
`not-top` は単独トップでなければリーチし、`last` は単独ラスのときだけリーチします。
`good-shape` は見えていない待ち牌が 6 枚以上でリーチし、`shape-or-mangan` は
6 枚以上か満貫のときにリーチします。どの方針でも、リーチしないと役がない聴牌は
リーチし、待ち牌が残っていないかツモが残っていない聴牌はダマのままです。

```sh
cargo run -p mahjong-server --release --example heuristic_ablation -- 2000 3 8 chase=always chase=damaten chase=mangan
```

もう 1 つの example は、グループごとに、判断に関わった回数（`applied`）と、
外すと判断が変わる回数（`changed`）を数えます。一度も関わらないグループは出番が
なく、よく関わるのに判断をあまり変えないグループはほかのロジックと重なっています。
そのため、差が 0 に近くても、それだけでは効いていないとは言えません。既定で無効の
グループは数えません。

```sh
cargo run -p mahjong-server --release --example heuristic_probe -- 200 11 8
```

### mjai ツール

CPU 対戦相手は [mjai](https://mjai.app) のボットとして動かせます。また、対局を
mjai 形式のログとして書き出し、既存の検討ツールにかけることもできます。

```sh
cargo run -p mahjong-mjai --bin mjai-bot -- --level strong --name my-bot
```

```sh
cargo run -p mahjong-mjai --example mjai_export -- 42 > game.mjson
```

外部の牌譜は逆方向に流します。天鳳や雀魂の牌譜を既存のコンバータで mjai に
変換したうえで、エンジンに再生させると、各結果がログの記載と突き合わされます。

```sh
cargo run -p mahjong-mjai --bin mjai-import -- --rules tenhou game.mjson
```

翻・符・点数移動・荒牌平局のテンパイ判定のいずれかが食い違うと終了コードが
非 0 になるので、牌譜をまとめてルールエンジンの回帰チェックに使えます。mjai は
ルール設定を持たないため、`--rules` にはその牌譜が実際に打たれたルールを渡して
ください。ルール指定を誤ったときの食い違いは、バグと見分けがつきません。

より強い mjai AI に、CPU の定石を採点させることもできます。同じ牌山での対戦比較では、
小さな効果を見るのに数千ペアが必要です。こちらは、定石によって変わる判断だけを
見ます。`decision_export` は対局を行い、そうした判断を、CPU の実際の打ち方と、
そのグループがない場合の打ち方を付けて書き出します（既定で無効のグループは
`on=<グループ>` とすると、有効にした場合の打ち方と比べます）。

```sh
cargo run -p mahjong-mjai --release --example decision_export -- 20 31 4 --hanchan RouteLock IsolatedFirst > decisions.jsonl
```

引数は、対局数、シード、スレッド数、グループです。続いて
`scripts/score_decisions.py` が、[Mortal](https://github.com/Equim-chan/Mortal) の
モデルで両方の打ち方に評価値を付けます。

```sh
python scripts/score_decisions.py --libriichi path/to/dir --model model.onnx --version 4 decisions.jsonl
```

`d_value` が正なら、Mortal は定石のある打ち方を高く評価しています。判断が 1 つも
変わらなかったグループの行は出ません。各列の意味と必要なものは、スクリプトの冒頭に
書いてあります。必要なのは、Mortal のソースからビルドした `libriichi`、ONNX に
変換した Mortal のモデル、numpy、onnxruntime です。**Mortal のコードや重みを
このリポジトリにコミットしないでください。** ライセンスが本プロジェクトと異なります。

評価値は、その判断の後も Mortal が打つ前提なので、この CPU に合う打ち方とは
ずれることがあります。Mortal のモデルは半荘戦で学習したものが多いため半荘戦で測り、
2 つのモデルで符号が一致するかを見て、既定を変える前に `heuristic_ablation` で
確かめてください。

どのグループにもない弱点を探すには、すべての判断を書き出し、
`scripts/find_weaknesses.py` で Mortal 自身の選択と比べます。失った評価値を場面ごとに
合計し、大きい順に並べます。`--details` を付けると、個々の判断を手牌つきで書き出します。

```sh
cargo run -p mahjong-mjai --release --example decision_export -- 12 51 4 --hanchan --all > decisions.jsonl
python scripts/find_weaknesses.py --libriichi path/to/dir --model model.onnx --version 4 --details losses.tsv decisions.jsonl
```

## コミット前に

実装中は、まず対象クレートや回帰テストに絞って実行します。変更の完了報告や
コミットの前には、リポジトリのルートで次のチェックを 1 コマンドずつ実行し、
それぞれの終了コードを確認してください。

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

Cargo のコマンドは CI のネイティブ向けチェックに対応し、`--all-targets` では
実行されないドキュメントテストも追加しています。整形チェックが失敗した場合は
`cargo fmt --all` を実行してから再確認してください。必須チェックが通った後の
再実行や検証範囲の拡大は、その後の変更、失敗、未解決の懸念がある場合に行います。
環境や権限に起因する失敗は、コードの失敗と区別して報告してください。

変更する振る舞いに応じて、次の検証を追加します。

| 変更 | 追加の検証 |
|---|---|
| WASM コード、WASM から使う共通コード、Web アセット、Web ビルドツール | 下記の WASM 向け Clippy と `bash scripts/vercel-build.sh` を実行し、`public/` を配信して影響するブラウザ操作を確認します。 |
| UI・表示文言 | 影響する操作を日本語と英語で確認し、ブラウザ版を含めて変更前後のスクリーンショットを撮ります。 |
| オンラインプロトコル・接続・同期 | ローカルサーバーで、影響するルーム操作、再接続、操作拒否、再同期の動作を確認します。 |
| CPU 戦略 | [CPU シミュレーション](#cpu-シミュレーション)で、同じシードと依存クレートを使って比較します。 |
| ドキュメント・設定 | リンク、翻訳版、設定の構文、実際に適用される設定を確認します。ドキュメントの文章をなぞるだけの Rust テストは追加しません。 |

```sh
cargo clippy -p mahjong-client --target wasm32-unknown-unknown --all-targets --locked -- -D warnings
```

CI はすべてのプルリクエストで Web クライアントもビルドします。ローカルでの
ネイティブ向けチェックだけでは、WASM ビルドやブラウザ動作の成功は確認できません。

加えて、

- **新しい機能にはテストを追加してください。** ユニットテストは対象コードの
  そばに置きます（同一ファイル内の `mod tests`、または隣接する `*_tests.rs`）。
- **バグ修正には必ずリグレッションテストを追加してください。** 何を守るための
  テストなのか次の読み手に伝わるよう、テスト名かコメントに issue 番号を書きます。
- **まず `mahjong-core` を確認してください。** `mahjong-server` や
  `mahjong-client` にゲームロジックを追加する前に、同じものが core クレートに
  すでにないか調べます。シャンテン数、役、符、点数計算は呼び出し側ではなく core
  に置きます。

## ブランチ・コミット・プルリクエスト

ブランチ名は `{type}/{issue-number}-{english-branch-name}` の形式です。

- `fix` — バグ修正
- `feat` — 新機能
- `misc` — その他（ドキュメント、リファクタリング、ツール類）

例: `fix/#87-hide-dora-on-draw-result`

コミットメッセージとプルリクエストの説明は、ドメイン用語の多くが日本語由来で
あっても **英語** で記述してください。「何をしたか」はコードが語るので、
**なぜ** その変更が必要なのかを書きます。

良いプルリクエストとは、

- `main` に向いていて、1 つの issue に絞られている
- 対応する issue にリンクしている
- どう確認したかが書いてある（実行したテスト、手動確認の手順、CPU 変更なら
  シミュレーションの数値）
- UI が変わるならスクリーンショットが付いている

ものです。

## コーディング規約

### 用語

リーチ麻雀の用語は
[ユビキタス言語集](./glossary.ja.md)（[英語版](./glossary.md)）で確定させて
います。英語名は World Riichi Championship (WRC) Rules 2025 に準拠します。
コード・コメント・ドキュメントではこの用語を使い、集に載っていない用語を導入
する場合は用語集も更新してください。

認識の助けになる場合は、括弧書きで日本語を添えます:
`liability payment (pao / 包)`

### コメント

本プロジェクトは次の指針に従います。**How はコード**、**What はテスト**、
**Why はコミットログ**、そして **Why not はコードコメント**。

- 通常のコメント（`//`）には、制約・採用しなかった単純な代替案・回避している
  バグのいずれかを書きます。バグの場合は `#294` のように issue 番号を添えて
  ください。コードを読めば分かることを言い換えただけのコメントは削除します。
- ドキュメンテーションコメント（`///`、`//!`）には API の説明を書きます。目的、
  不変条件、単位、エッジケースなど。短くても残してください。すべてのモジュール
  先頭に `//!` を置くのが本プロジェクトの慣習で、これがコードベースを追える
  ようにしています。
- コメントはすべて英語で書きます。
- **文字列リテラル内の日本語は翻訳・改変しないでください。** UI 文言、i18n の
  文字列、テストデータは「注釈」ではなく「内容」です。

### ユーザーに見える文字列

クライアント UI は多言語対応（日本語・英語）です。固定文言は
`crates/mahjong-client/src/i18n/mod.rs` の `Key` enum に定義します。キーごとに
すべての言語を埋める必要があるため、訳し忘れは暗黙のフォールバックではなく
コンパイルエラーになります。レンダラー側に表示文字列を直接書かないでください。

## Good first issue

[`good first issue`](https://github.com/h1g0/riichi_mahjong_rs/labels/good%20first%20issue)
ラベルの付いた issue は、触るファイルが少なく、ルールエンジン全体を把握して
いなくても取り組める内容です。`documentation` や `help wanted` も見てみて
ください。

該当するラベルの issue が無い場合は、取り組みたい内容を issue として立てて
ください。他の人が着手していないかを確認する意味でも、それが確実です。プル
リクエストを出す前に、対象の issue にコメントして着手を宣言してください。

## 質問する場所

- **バグ・機能要望**:
  [issue](https://github.com/h1g0/riichi_mahjong_rs/issues/new/choose) を立てて
  ください。
- **コードベース、ルールの解釈、実装方針についての質問**: `question` ラベルを
  付けて issue を立てるか、作業中の issue で質問してください。日本語でも英語でも
  構いません。英語で書く必要があるのは、リポジトリに残る成果物（コミット
  メッセージ、プルリクエストの説明、コード中のコメント）だけです。

コントリビューションを行った時点で、その内容が本プロジェクトの
[MIT License](../LICENSE) の下でライセンスされることに同意したものとみなします。
