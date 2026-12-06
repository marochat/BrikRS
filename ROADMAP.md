# BrikRS ロードマップ

- 作成：2026-12-05（BrikRS 0.16.1 時点）
- 位置づけ：開発の予定と、各段階の作業範囲・完了条件。1ステップ＝1リリース（0.x.0 か 0.x.y）を目安にする。予定なので、順番・中身・版番号は進めながら変わる
- 個人使用がメインのため、OSS 向けの手厚い対応（プラグイン機構、多言語化など）は優先しない
- ファイル名・行数は 0.16.1 時点のもの。各ステップの最初に、その時点のコードで確かめ直す

---

## 全体の流れ

| 段階 | 内容 | ねらい | 版の目安 |
|---|---|---|---|
| 1 | 足場固め（閲覧権限の判定を1か所に・結合テスト・共有クレート・埋め込みの共通化） | この後の API・MCP・wasm の土台 | 0.17〜0.19 |
| 2 | wasm の最小導入（URL の検査と埋め込みの判定をサーバーと共有） | wasm の仕組みを小さく通す | 0.20 |
| 3 | API トークン | SSH なしで手元から投稿・読み出し | 0.21 |
| 4 | MCP サーバー | Claude などの AI ツールから BrikRS を使う | 0.22 |
| 4-2 | HTTP の MCP（サーバーに `/mcp`、Bearer） | 4-3 の土台。`cargo install` なしでつなぐ | 0.21 |
| 4-3 | OAuth（claude.ai・Gemini のコネクタ）と `post` 権限 | claude.ai・Gemini からの自動投稿 | 0.22 |
| 5 | wasm の発展（Markdown 変換の共有ほか） | 二重実装をなくす | 0.23〜 |
| 合間 | sitemap.xml・予約投稿（済み） | 小さくすぐ効くもの | 0.23 |

**wasm を入れる目的**

- 技術的な興味。あわせて、サーバーとブラウザで同じ判定・変換を使い、ずれをなくす
- サーバーの負荷を下げる。ただし、今サーバーで行っている処理を wasm に移しても、負荷はほとんど減らない
  - 描画・画像の縮小・Markdown の貼り付けは、すでにブラウザで行っている
  - 保存時の検査（`sanitize.rs`）や検索用テキストの抽出（`plaintext.rs`）は、ブラウザで済ませてもサーバーでやり直す必要がある（送られてくる値は信用できない）
  - OGP・Gist・X の取得は、CORS と SSRF の対策があるのでサーバーでしかできない
- 負荷の軽減は「これから足す機能を、サーバーを通さずにブラウザで完結させる」形で積み重ねる（例：5-2 の Markdown をコピー）。新しい機能を考えるときに、まず wasm でブラウザだけで済ませられないかを検討する
- 今の負荷の大きい所（全ページの一覧の読み直し、`LIKE` の全件走査）は DB 側の問題なので、段階1-1と検索の索引で対処する

**wasm を段階2に入れる理由**：段階1で、純粋なロジック（URL の検査、埋め込みの判定、Markdown 変換）を DB に依存しない共有クレートに切り出す。そうすれば、それを wasm にしてブラウザで使うのは小さな追加で済む。切り出さずに wasm を始めると、サーバーの依存（tokio・SeaORM）が wasm のビルドに混ざって進まない。

**wasm でやらないこと**：React（BlockNote）の UI を Rust の UI フレームワークに置き換えること。利点が小さく、作り直しの量が大きい。wasm は「サーバーと同じ答えを出してほしい処理」と「重い計算」に限って使う。

**守り続ける前提**

- distroless のイメージ1つ。外部サービスに頼らない
- SSRF・CSP・CSRF の方針を崩さない。保存するのは検査した値だけ（README「セキュリティ」）
- **未ログインの閲覧者に wasm を配らない**。閲覧者の JS（約270KB）を増やさない。wasm は Editor と同じく、編集者にだけ遅延読み込みする

---

## 段階1：足場固め

### 1-1 閲覧権限の判定をリクエストごとに1回だけ作る

- **目的**
  - 今は各 API が `access.rs` の `hidden_ids` などを個別に呼んでいる。リクエストごとに1回作った「見える／見えない」の結果を使い回す形にして、呼び忘れ（0.11.1 で直した、ゴミ箱からの復元・移動での漏れと同じ型）を型で起きにくくする
  - あわせて、タイムライン1回の表示で全ページの一覧（`all_summaries` 最大5回・`page_groups` 最大4回）を何度も読んでいるのを減らす
- **変更範囲**
  - `backend/src/access.rs`：`AccessContext`（仮称。Viewer と、見えないページ ID の集合を持つ）を作る関数を足す
  - `backend/src/api/` の読み取り・書き込みの各ハンドラー：axum の extractor か、ハンドラー冒頭の1行で `AccessContext` を受け取る形に揃える
  - `public.rs`（フィード・OGP）とゲスト向け API：今の決まりどおり、ログイン中でも常に `Viewer::Guest` で作る
  - `cli.rs` は今のまま（DB に直接つなぐ管理者向けの道具として扱う）
  - ついでに `api/pages.rs`（約1,560行）を、タイムライン・スレッド／設定／移動・ゴミ箱の単位で分ける
- **完了条件**
  - ページを返す・書き換える API がすべて `AccessContext` を通っている（API の一覧表を作って確認）
  - タイムライン1回の表示で、全ページの一覧の読み込みが1回になる
  - 既存の `cargo test` が通り、画面の挙動は変わらない

### 1-2 権限の結合テスト

- **目的**：「ゲスト／登録ユーザー（グループ外）／グループ内／作った人／管理者」×「主な API」の表で、見えない・編集できないことを DB ありで確かめる。今は `hidden_ids` などの関数単体のテストだけで、各 API が判定を呼んでいるかは確かめていない
- **変更範囲**
  - `backend/tests/`（新規）：テスト用の MariaDB（`compose.dev.yml` の DB に別の DB 名）を使う結合テスト。テストごとに DB を作り直すか、トランザクションで戻す
  - 対象 API：ページ取得・ツリー・検索・最近の更新・バックリンク・フィード・OGP・タイムライン・返信・リアクション・ゲストコメント・履歴・ゴミ箱（復元を含む）・移動・設定・ロック
  - ページの状態：公開・登録ユーザー・グループ・下書き・祖先が制限つき・ゴミ箱の中・ロック中
- **完了条件**
  - テーブル駆動のテストで全組み合わせが通る
  - 0.11.1 で直した2件（ゴミ箱から子だけ戻すと制限が外れる、他人のページを自分の下書きの下へ移せる）を、修正前のコードに戻すと落ちることを一度確かめる
  - 実行手順を README の「起動方法 B. 開発モード」の近くに1段落で書く

### 1-3 共有クレート `brikrs-core` の切り出し

- **目的**：DB にもサーバーにも依存しない純粋なロジックを1つのクレートにまとめる。段階2以降で、これをそのまま wasm にする
- **変更範囲**
  - `backend/` を根にした Cargo workspace にし、`backend/crates/brikrs-core/` をメンバーにする（`Cargo.lock`・`target/`・`backend/Cargo.toml` の場所は変えない。Vite の設定・デプロイと版番号のスクリプトがそこを読むため。Dockerfile は `crates/` の COPY を足すだけ）
  - 移すもの（0.16.1 時点で、どれも `serde_json`・`url` 程度にしか依存していない）
    - `sanitize.rs`（URL の検査）、`plaintext.rs`（検索用テキスト）、`refs.rs`（ページリンク・画像の参照）
    - `youtube.rs`・`gmaps.rs`・`tweet.rs` の URL 解析と値の検査
    - `markdown.rs`（Markdown ⇔ ブロック JSON）。ブロック ID の生成に `auth::random_token` を使っているので、ID を作る関数を引数で受け取る形にする
  - `brikrs-core` の依存は `serde`・`serde_json`・`pulldown-cmark`・`url` 程度に抑える。`tokio`・`sea-orm`・`chrono` は入れない（日時が要る所は文字列か整数で受け渡す）
  - `cargo build --target wasm32-unknown-unknown -p brikrs-core` が通ることを確かめる手順を足す（この段階では wasm はまだ使わない）
- **完了条件**
  - backend が `brikrs-core` を使う形で、既存のテストがすべて通る
  - `cargo test -p brikrs-core` で、移したモジュールのテストが走る
  - wasm32 向けのビルドが通る
  - Windows（`push-image.sh`）と Mac（`push-host-image.sh`）の両方でイメージが作れる

### 1-4 埋め込みの共通化

- **目的**：埋め込みを1つ足すたびに、専用のブロック・保存時の検査（`sanitize.rs`）・CSP の `frame-src`（`main.rs` に直書き）・Markdown の書き出しと取り込み・検索の対象を、それぞれの場所に書いている。これを1か所にまとめる
- **変更範囲**
  - `brikrs-core` に「埋め込みの登録表」を置く。1つの埋め込み＝次の組
    - 受け付ける URL の形 → 保存する値（検査済み）への変換
    - 保存した値の検査
    - 表示用 URL の組み立て（iframe の src など）
    - Markdown への書き出し（`page get`）と、URL だけの段落からの取り込み（`page post`）
    - 検索用テキストに入れる値
    - 必要な CSP の `frame-src`
  - 既存の YouTube・Google マップ・X を登録表に移す。サーバーで取得する Gist・Web ブックマーク（`ogp.rs`）は、取得の部分は backend に残し、保存する値の検査だけを登録表に寄せる
  - CSP の `frame-src` は登録表から組み立てる
  - フロント（BlockNote のブロック定義、`BlockView`、`youtube.ts`・`gmaps.ts`・`tweet.ts` の URL 解析）は、この段階では今のまま。判定は段階2で wasm に寄せる
- **完了条件**
  - 保存済みの埋め込みが、そのまま表示・書き出しできる（DB のマイグレーションは不要のはず）
  - 新しい埋め込みを足すときに触る所が「登録表の1項目＋フロントのブロック定義」だけになる。その手順を README の「設計メモ」に書く
  - 各埋め込みの「受け付ける URL／断る URL」のテスト用データが `brikrs-core` にある（段階2でも使う）
- **実施（0.16.6）**：`brikrs-core/src/embed.rs` の `EMBEDS`（YouTube・Google マップ・X・Gist・Web ブックマーク・リンクカード）。保存時の検査・`frame-src`・Markdown の書き出しと取り込み・検索用テキストを表から引く。テスト用データは `URL_CASES`（2-2 で `testdata/urls.json` に移した）
  - 表示用 URL の組み立ては、今はフロント（`youtube.ts`・`gmaps.ts`・`tweet.ts`）にしか無いので表に入れていない。段階2でフロントの判定を wasm に寄せるときに足す

---

## 段階2：wasm の最小導入

### 2-1 wasm のビルドと読み込みの仕組み

- **目的**：`brikrs-core` をブラウザで使えるようにする。仕組みだけを小さく通す
- **変更範囲**
  - `backend/crates/brikrs-core-wasm/`（新規、薄いラッパー）：`wasm-bindgen` で JS から呼ぶ関数だけを出す。本体の `brikrs-core` には `wasm-bindgen` を入れない
  - ビルド：`wasm-pack build --target web` か `wasm-bindgen-cli`（下の「先に決めること」）。出力を `frontend/src/wasm/` などに置き、Vite から読み込む
  - **遅延読み込み**：Editor と同じく、編集画面を開いたときだけ読み込む。閲覧者のバンドルに入らないことを確かめる
  - **Dockerfile**：wasm をビルドするステージを足す。wasm は CPU に依存しないので、このステージは `FROM --platform=$BUILDPLATFORM` で動かす（Mac の buildx で QEMU を通さず、ビルド時間を増やさないため）
  - 開発モード：`npm run dev` の前に wasm をビルドする npm スクリプトを足す
  - CSP：wasm の実行には `script-src` に `'wasm-unsafe-eval'` が要る（今は `script-src 'self'`）。足すのはこれだけにする（`'unsafe-eval'` は入れない）
- **完了条件**
  - 編集画面で wasm の関数（例：版番号を返すだけの関数）が呼べる
  - 閲覧者が読む JS のサイズが変わらない（README「実測」の「フロントの JS（閲覧者が読む分）」と比べる）
  - イメージのサイズの増え方を README「実測」に記録する
  - Mac の `push-host-image.sh` でのビルド時間が大きく増えない
- **実施（0.17.0）**：`backend/crates/brikrs-core-wasm/`（`version`・`frameSrc` の2つだけを出す）、`frontend/scripts/build-wasm.mjs`（`npm run wasm`、`npm run dev` の前にも走る）、`frontend/src/coreWasm.ts`（Editor からだけ読み込む）、Dockerfile の wasm ステージ、CSP の `'wasm-unsafe-eval'`
  - 道具は wasm-bindgen-cli（下の「先に決めること」1）。版は Cargo.lock に既にあった wasm-bindgen 0.2.129 に `=` で固定し、Dockerfile の `WASM_BINDGEN_VERSION` と揃っているかを `npm run wasm` が確かめる
  - wasm 専用のプロファイル `[profile.wasm]`（サイズ優先・LTO・strip）。サーバーのリリースビルドには影響しない
  - 実測（2026-12-05、Mac）：wasm は 297KB（gzip 約128KB）。ほとんどが `url` クレート（国際化ドメイン名の Unicode の表）で、2-2 でも使う。閲覧者が読む JS（index）は 369.84KB のまま変わらない（`import * as` にすると名前空間の補助関数が index に入るので、名前を並べて import する）。イメージは 53.8MB → 54.1MB。`push-host-image.sh` と同じ buildx のビルドで、wasm ステージはビルドする機械の CPU のまま動き、backend のビルドと並行するので全体の時間はほぼ変わらない（wasm-bindgen-cli の `cargo install` は初回だけ約30秒、以後はキャッシュ）

### 2-2 URL の検査と埋め込みの判定を wasm に寄せる

- **目的**：URL の検査はサーバー（`sanitize.rs`）と表示側（`BlockView.tsx`・`DatabaseTable.tsx` の `safeUrl`）の二重、埋め込みの URL 解析もサーバー（`youtube.rs` など）とフロント（`youtube.ts`・`gmaps.ts`・`tweet.ts`）の二重になっている。編集画面ではサーバーと同じ実装で判定し、ずれをなくす
- **変更範囲**
  - 編集画面：埋め込みの URL を貼ったときの判定（受け付けるか、保存する値は何か）を wasm の関数で行う。フロントの `parseVideoId`・`parseMap` などは、編集画面からは使わなくなる
  - `safeUrl`：**閲覧画面（`BlockView`）では TS の実装を残す**（閲覧者に wasm を配らないため）。代わりに、段階1-4のテスト用データを JSON に書き出し、TS の `safeUrl` と Rust の両方を同じデータでテストする。フロントにはテストの仕組みがまだ無いので、vitest を足す
- **完了条件**
  - 編集画面の埋め込みの判定がサーバーと同じ実装になっている
  - 同じテスト用データで、Rust（`cargo test`）と TS（vitest）の両方が通る
  - サーバー側の検査はそのまま残す（wasm の判定は使い勝手のためで、安全はサーバーで守る）
- **実施（0.17.1）**：
  - 登録表に `from_input`（ダイアログの入力：URL のほか、YouTube の動画 ID・`https://` を省いた URL、Google マップの埋め込みコード、X の投稿の ID）と `frame_url`（iframe の URL）を足した。wasm から `embedFromInput` を呼び、YouTube・Google マップ・X のダイアログで使う（`frontend/src/coreWasm.ts` の `useCore`）。TS の `parseVideoId`・`parseMap` は消した。X のダイアログは送る前に読み取れるかを確かめる（wasm を読み込めなければ今までどおりサーバーが判定）
  - テスト用データは `backend/crates/brikrs-core/testdata/urls.json`（`from_url`・`from_input`・`frame_url`・`safe_url`）。期待値は消す前の TS の実装から作り、Rust の答えと一致することを確かめた。vitest（`npm test`）は、TS の `safeUrl`・`embedUrl` と、ビルドした wasm の `embedFromInput` を同じデータで確かめる。Rust 側は、iframe の URL が frame-src のオリジンであることも確かめる
  - `safeUrl` は `frontend/src/safeUrl.ts` に分け、サーバーの `is_safe_url` と同じ判定に揃えた。違っていたのは、TS が通して Rust が断っていた形だけ（`foo/bar:baz` のように `:` の前がスキームの形でないもの、U+0080〜U+009F の制御文字を挟んだもの、ASCII 以外の文字を含むスキーム）。保存時にサーバーが空にしているので、表示は変わらない

---

## 段階3：API トークン

- **目的**：SSH なしで、手元のスクリプトや AI ツールから投稿・読み出しをする（今は SSH でサーバーに入って `brikrs page` を使う）
- **変更範囲**
  - マイグレーション：`api_tokens`（ユーザー、名前、トークンの SHA-256、権限＝`read`／`write`、作成日時、最後に使った日時、期限（任意）、失効日時）
  - トークンの形：接頭辞つきのランダム値（例：`brk_` ＋ 256bit）。作成時に一度だけ表示し、DB にはセッションと同じく SHA-256 だけを保存する
  - 認証：`Authorization: Bearer <token>`。Cookie を使わない要求なので、トークンで認証した要求には CSRF のヘッダーを求めない。Cookie とトークンが両方ある要求は断る
  - 権限：そのユーザーの権限 ∩ トークンの権限。判定は段階1-1の `AccessContext` をそのまま使う。管理画面の API はトークンでは使えない
  - エンドポイント：`/api/v1/` の下に、今の `brikrs page` と同じことを Markdown でできるもの
    - 一覧、1ページの Markdown、スレッド、全文検索、新規作成（親・下書き・公開範囲・返信先）、移動、ゴミ箱へ
    - 本文の変換は `brikrs-core` の Markdown 変換を使う（CLI と同じ結果になる）
    - 既存ページの上書き：入れるなら版番号（`base_version`）を必須にして、編集画面と同じ衝突検知を通す
  - 回数制限：トークンごとに。認証の失敗は IP ごとにも数える
  - 画面：「アカウント」にトークンの作成・一覧（名前・権限・最後に使った日時）・失効
  - 記録（任意）：トークンでの書き込みは、編集履歴にトークン名も残す
- **完了条件**
  - 段階1-2の結合テストに「読み取りトークン／書き込みトークン／失効したトークン」の列を足して通る
  - 失効・期限切れは 401、読み取りトークンでの書き込みは 403
  - 手元から `curl` で投稿・読み出しをする手順を README に書く
  - リリース前に、認証まわりを第三者の視点で見直す（0.8.3・0.10.5 のときと同じ形）。小さな改善（2段階認証を有効にするときに現在のパスワードを求める など）も、このときにまとめて行う
- **実施**：
  - `api_tokens` 表（マイグレーション m20261205）、認証は `backend/src/apitoken.rs`（`TokenUser`）。`/api/v1/` は Cookie では使えず（Cookie が付いていれば 400）、トークンでは Cookie の API を使えない。判定は `Access::for_user`
  - エンドポイント：`me`・`pages`（一覧・作成）・`pages/{id}`（取得・上書き・ゴミ箱）・`pages/{id}/thread`・`pages/{id}/move`・`search`。取得は JSON（本文は `markdown`）か `?format=markdown`（CLI の `page get` と同じ front matter 付き）。Markdown の受け渡しは CLI と共用の `pagemd.rs`
  - 上書きは base_version 必須（無ければ 400、違えば 409。409 では版・更新した人・日時だけを返す）。画面の API と同じ `update_page`（行ロック・ロック中の判定・編集履歴）を通る。移動・ゴミ箱も画面と同じ `move_checked`・`trash_checked`
  - 画面：「アカウント」に API トークンの欄（作成には現在のパスワード、期限 30日・90日・1年・なし、一覧・失効）。閲覧者の JS に入れないよう遅延読み込み
  - 回数制限：トークンごとに1分120回、認証の失敗は IP ごとに15分20回（環境変数で変えられる）
  - 結合テストに、4人の読み取り・書き込みトークンでの読み出し・子ページの作成・上書き（版の衝突を含む）・移動・ゴミ箱と、失効・期限切れ・無いトークン・Cookie との併用の行を足した
  - 見直しで足したもの：2段階認証を有効にするときに現在のパスワードを求める（0.8.3 の指摘7）。`Bearer` の大文字小文字を区別しない
  - パスワードを変えてもトークンは失効させない（2026-12-05 に決定。スクリプトを止めないため。心当たりの無いトークンは一覧から失効させる）
  - しなかったもの：編集履歴へのトークン名の記録（任意の項目。サーバーのログには、トークンの id と操作を残す）

---

## 段階4：MCP サーバー

- **目的**：Claude Code・Claude デスクトップなどの MCP クライアントから、BrikRS を調べる・書き込む道具として使う
- **形**：まずは**手元で動く stdio の MCP サーバー**にする。段階3の API をトークンで呼ぶだけの小さなプログラムで、サーバー側に新しい入口を増やさない。サーバー側に HTTP の MCP の入口を置く形は、必要になってから考える（→ claude.ai・Gemini からの自動投稿のために、4-2・4-3 で行う）
- **変更範囲**
  - `backend/crates/brikrs-mcp/`（新規）：Rust の MCP SDK（公式の `rmcp` が候補。版と API は作業時に確認）で stdio サーバーを作る。設定は環境変数（`BRIKRS_URL`・`BRIKRS_TOKEN`）
  - 道具（tool）
    - 読み取り：`search_pages`、`get_page`（Markdown）、`list_pages`（ツリー）、`get_thread`、`recent_changes`
    - 書き込み：`create_page`、`reply`、`move_page`、`trash_page`（書き込みトークンのときだけ出す）
  - 配布：`cargo install` で入れる形を基本にし、必要なら GitHub のリリースに実行ファイルを置く。MCP クライアントへの登録手順を README に書く
- **完了条件**
  - MCP クライアントから「検索 → ページを読む → 返信する」が通る
  - 読み取りトークンのときは書き込みの道具が出ない
  - `trash_page` の説明文に「元に戻すにはゴミ箱から復元」と書く。確認なしで連続して消さないようにする
- **実施**：
  - `backend/crates/brikrs-mcp/`：rmcp 3.12（chrono を外すため既定の機能を切り、`macros`・`server`・`transport-io` だけ）。HTTP は reqwest＋rustls（ring・webpki-roots。サーバーと同じ組み合わせ）。workspace の一員だが `default-members` には入れない（Docker のビルドに入らない）
  - 起動時に `/api/v1/me` でトークンと権限を確かめ、読み取りトークンなら書き込みの道具を道具の表から外す（MCP の tools/list を通したテストで確認）
  - `recent_changes` のために `/api/v1/recent` を足した（画面の「最近の更新」と同じ処理を共用。結合テストで画面の API と一致することを確認）
  - `trash_page` は、今のタイトルも渡させて一致しなければ断る（id の取り違え防止）。説明文と、接続時の指示（instructions）で「1ページずつ利用者に確認」と書いた。注釈は destructive_hint
  - BRIKRS_URL は https（http は localhost だけ）、転送に従わない。エラーは、AI が次の手を決められる文にして返す（401・404・409・429 など）
  - 開発用 DB で、実物の `brikrs-mcp` を標準入出力でつないで「検索 → 読む → スレッド → 返信」、作成・ゴミ箱、読み取りトークンで書き込みの道具が出ないことを確認
  - しなかったもの：既存ページの上書きの道具（Markdown で表せないものが消えるため。`/api/v1/` の PUT は使える）、GitHub のリリースへの実行ファイルの配置（`cargo install --git` で入れる）

### 4-2 HTTP の MCP（サーバーに `/mcp`、Bearer）

- **目的**
  - claude.ai・Gemini から自動投稿する（4-3）ための土台。両方とも**リモートの MCP（HTTP）だけ**を受け付ける（手元の stdio はつなげない）
  - 先に Bearer（今の API トークン）で通しておき、4-3 では認証の部分だけを足せばよい形にする
  - あわせて、Claude Code などのヘッダーを指定できるクライアントは、`cargo install` なしで URL とトークンだけでつなげるようになる
- **変更範囲**
  - 道具の共有：`brikrs-mcp` の `tools.rs` が reqwest を直接呼んでいる所を trait（`get_json`・`post_json` など）にする
    - stdio 版：今までどおり reqwest
    - サーバー版：届いた `Authorization` を付けて `v1_router()` をプロセスの中で呼ぶ（`tower::ServiceExt::oneshot`）。トークンの認証・回数制限・`Access::for_user`・ログを `/api/v1/` と完全に共用し、権限の判定を二重に書かない
    - 道具の定義は lib にして backend から使う。reqwest まわりは feature で分け、backend には入れない
  - rmcp の `transport-streamable-http-server`（既定の機能は切る。chrono を入れない）
  - 動き方：セッションを持たない（`legacy_session_mode: false`）、JSON で返す（`json_response: true`）
    - サーバーのメモリにセッションを持たない（mem_limit 128m）
    - SSE を使わないので、リバースプロキシのバッファリング・タイムアウトの心配が無い
  - 接続時の指示（instructions）と道具の表（読み取りトークンなら書き込みの道具を外す）は、起動時の1回ではなく、要求ごとに `/me` を見て決める
  - 安全面
    - 既定は無効。環境変数（例：`MCP_ENABLED=true`）で有効にする（入口を増やすので明示して有効にする）
    - `allowed_hosts` は PUBLIC_URL のホスト（rmcp の既定は loopback だけ）
    - `Origin` が付いていて PUBLIC_URL と違う要求は断る（DNS リバインディング対策。MCP の仕様でも求められている）。`Origin` が無い要求は通す
    - Cookie が付いた要求は断る（`/api/v1/` と同じ）。失敗は 401＋`WWW-Authenticate: Bearer`
    - 本文の大きさに上限
  - README：Claude Code からの登録手順（`claude mcp add --transport http brikrs https://…/mcp --header "Authorization: Bearer brk_…"`）
- **完了条件**
  - 結合テスト：`/mcp` に JSON-RPC を送り、読み取り・書き込みトークンでの tools/list の違い、道具の呼び出し、失効したトークンの 401、他の Origin・他の Host・Cookie 付きの拒否、無効のとき 404
  - 開発用 DB で、Claude Code から HTTP でつないで「検索 → 読む → スレッド → 返信」が通る
  - stdio 版の動きが変わらない（今のテストが通る）
- **実施**：
  - `brikrs-mcp` を lib（道具の定義・`Backend` trait）と bin（stdio、feature `stdio`。既定で有効）に分けた。backend は `default-features = false` で lib だけを使う（reqwest などは入らない）
  - `backend/src/mcp.rs`：rmcp の `transport-streamable-http-server`（`NeverSessionManager`、`legacy_session_mode: false`、`json_response: true`）。入口の middleware で `apitoken::authenticate` を通し、道具は `v1_router()` を `oneshot` で呼ぶ。そのとき `PreAuthenticated` を extensions に入れて、認証（DB の照会・回数制限）を繰り返さない。read は GET だけ、の判定は extensions があっても行う
  - 道具の表は要求ごとにトークンの権限で決める。接続時の指示は initialize でトークンの持ち主と権限を入れる（initialize の無い新しい版の MCP では一般的な文）
  - Host は PUBLIC_URL のホスト（未設定なら localhost だけ）。Origin は PUBLIC_URL と `MCP_ALLOWED_ORIGINS` だけ（一覧が空でも検査する）。本文は 4MiB まで
  - 結合テスト（access_matrix）に `/mcp` の行を足した：4人×読み取り・書き込みトークンで initialize・tools/list・全フィクスチャーの get_page・search_pages、create_page、get_thread → reply、タイトル違いの trash_page、トークンなし（401・`WWW-Authenticate: Bearer`）・失効・Cookie 付き・他の Origin・他の Host、無効のとき 404
  - 開発用 DB で、実物の Claude Code から HTTP（`claude mcp add --transport http … --header "Authorization: Bearer brk_…"`）でつないで動くことを確認（2026-12-06）

### 4-3 OAuth（claude.ai・Gemini のコネクタ）と `post` 権限

- **目的**：claude.ai（Web・スマホのアプリ）と Gemini アプリのコネクタから BrikRS につなぎ、自動投稿させる
- **前提（2026-12-06 調べ）**
  - claude.ai：リモート MCP の認証は OAuth。クライアントの登録は CIMD・動的登録（DCR）・事前登録（client ID・secret をコネクタの詳細設定に入れる）のどれか。戻り先は `https://claude.ai/api/mcp/auth_callback`。401 の `WWW-Authenticate` の `resource_metadata` から認可サーバーを見つける。protected resource metadata の `resource` は、利用者が入力する URL と完全に一致させる
  - Gemini アプリ：設定 → コネクタ → 「+ Custom」に HTTPS の URL。2026年11月末に一般向けに入ったばかり。認証は OAuth で、DCR が無ければ詳細設定に client ID・secret を手で入れる。戻り先は Google アカウントごとに作られる URI（第三者の記事による。作業時に Google の公式の説明で確かめ直す）
  - 両方で使えるのは DCR か事前登録
- **決めたこと（2026-12-06）**
  - **クライアントは事前登録**にする（誰でも登録できる入口を作らない。身内規模なら十分）。DCR・CIMD は入れない
  - **`post` 権限を足す**：無人の AI に `write` を渡すと、移動・ゴミ箱・上書きまでできてしまうため
- **変更範囲**
  - 権限 `post`（`read` ＜ `post` ＜ `write`）
    - できること：読み取りすべてと、新規作成・返信（`POST /api/v1/pages`）だけ。上書き・移動・ゴミ箱は 403
    - API トークン（「アカウント」・管理画面）でも選べるようにする。MCP の道具の表は `post` なら `create_page`・`reply` だけを出す
    - 結合テストの表に `post` の列を足す
  - 管理画面に「OAuth クライアント」：名前・戻り先の URI（複数可。完全一致で比べる）・許す最大の権限。作成時に client ID と secret を一度だけ表示（secret は DB にハッシュだけ）。無効化・削除
    - Gemini の戻り先 URI はアカウントごとなので、初回の登録で画面に出る URI を写して足す手間が1回かかる
  - 入口
    - `/.well-known/oauth-protected-resource`（`/mcp` 用）・`/.well-known/oauth-authorization-server`
    - `/oauth/authorize`：パラメーターを確かめてから同意画面へ。`client_id` が無い・戻り先が登録と完全一致しないときは、戻り先へ転送せずにエラー画面（オープンリダイレクトにしない）
    - `/oauth/token`：`authorization_code`（PKCE S256 は必須。`plain` は断る）と `refresh_token`。クライアントの認証は client secret
  - 同意画面（ログイン中の SPA。閲覧者の JS に入れないよう遅延読み込み）
    - 表示：クライアント名・戻り先のホスト・求められた権限（登録の最大値で頭打ち。`post` を既定に選ぶ）
    - 「誰として許可するか」：本人。管理者なら API 専用ユーザー（0.20.0）としても許可できる（例：「claude」ユーザーとして自動投稿させる。管理者が API 専用ユーザーのトークンを作れるのと同じ考え方。管理者自身のパスワードを求めるのも同じ）
    - 許可は CSRF トークン付きの `fetch` で送り、返った URL へ `location` で移る（CSP の `form-action 'self'` は、フォーム送信後の外部への転送も止めるため）
  - トークン
    - 認可コード：1回だけ・短時間（数分）。使い回されたら、そのコードから出したトークンを失効させる
    - アクセストークン：短く（1時間など）。リフレッシュトークン：使うたびに作り直し、期限は延長式（90日など）。無人の自動投稿はリフレッシュが回り続けることが前提
    - DB には SHA-256 だけ。`api_tokens` に「OAuth：<クライアント名>」として載せ、「アカウント」と管理画面の一覧から失効できる（失効するとリフレッシュトークンも使えない）。マイグレーションでクライアントとの結びつきとリフレッシュトークンを足す
    - クライアントを無効化・削除したら、そのクライアントのトークンもすべて使えなくする
  - `/mcp` の 401 に `WWW-Authenticate: Bearer resource_metadata="…"` を付ける
  - 回数制限：`/oauth/token` の失敗は IP ごとに数える（API トークンの認証の失敗と同じ扱い）
  - README：claude.ai・Gemini への登録手順（管理画面でクライアントを作る → ID・secret をコネクタの詳細設定に入れる → 同意）
- **完了条件**
  - claude.ai と Gemini アプリの両方から、コネクタでつないで「検索 → 読む → 投稿・返信」が通る。時間をおいて（アクセストークンの期限が切れたあと）もリフレッシュでつながり続ける
  - `post` のトークンで上書き・移動・ゴミ箱が 403、道具の表に出ない
  - 結合テスト：PKCE の不一致・コードの使い回し・期限切れ・戻り先の不一致・他のクライアントのコード・失効後のリフレッシュがすべて断られる
  - リリース前に、第三者の視点で見直す（redirect URI の完全一致、オープンリダイレクト、同意画面の CSRF、コードの使い回し、PKCE の強制、他人として許可できないこと）
- **運用の注意**：ページの内容は Anthropic・Google のサーバーを通ってやり取りされる。見える範囲は許可したユーザーと同じなので、自動投稿には、見せてよい範囲だけが見える API 専用ユーザーを使うのがよい
- **実施**：
  - `post` 権限：`/api/v1/` は GET と新規作成・返信だけ（上書き・移動・ゴミ箱は `require_write`）。MCP の道具の表は `create_page`・`reply` だけ。トークンの画面で選べる
  - Gemini の戻り先は `https://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-<Google のユーザー ID>-<サーバーのホスト名>` の形で、コネクタの詳細設定の「Copy redirect URI」で写せる（2026-12-06 調べ。第三者の記事）。事前登録でそのまま扱える（→ 本番で、写した URI を登録してつながった）
  - マイグレーション m20261206：`oauth_clients`（client_id・secret の SHA-256・名前・戻り先（改行区切り）・最大の権限・無効にした日時）と、`api_tokens` に `oauth_client_id`（ON DELETE CASCADE）・`refresh_hash`・`refresh_expires_at`
  - `backend/src/oauth.rs`：メタデータ（`/.well-known/oauth-protected-resource[/mcp]`・`/.well-known/oauth-authorization-server`）と `/oauth/token`（client_secret_basic・client_secret_post）。`/mcp` が有効で PUBLIC_URL があるときだけ（無ければ 404）。認可コードはメモリ（5分・1回だけ・1000個まで）。リフレッシュでは、アクセストークンとリフレッシュトークンの両方を作り直す（古いものはその場で使えなくなる）
  - `backend/src/api/oauth.rs`：同意画面の API（`/api/oauth/authorize`・`approve`・`deny`）と、管理画面のクライアント（`/api/admin/oauth-clients`）
  - 画面：同意画面 `OAuthConsent.tsx`、管理画面の「OAuth」タブ `OAuthClientsPanel.tsx`（どちらも遅延読み込み）。ログインの `?next=` で同意画面に戻る（同じサイトのパスだけ）
  - 結合テストに OAuth の行を足した（メタデータ・401 の resource_metadata・クライアントの登録・同意画面の検査・同意のパスワード／権限／誰として／CSRF・verifier 違い・secret 違い・発行・リフレッシュ・コードの使い回し・失効・API 専用ユーザーとして・クライアントの無効化）
- **確認（2026-12-06、jagha・0.22.0）**：claude.ai（API 専用ユーザー claude・投稿だけ）と Gemini アプリ（API 専用ユーザー gemini・投稿だけ）の両方で、つないで投稿できた。claude.ai はプロトコル 2026-07-28、Gemini は 2025-11-25 で、Gemini は1回のやり取りで initialize を何度も送る（セッションを持たないので問題ない）。つなぎ方は README の「claude.ai・Gemini からつなぐ」
  - 残り：時間をおいた後のリフレッシュ（ログの `oauth: token refreshed`。0.22.0 では debug でしか出ないので、ログの見直しの版から確かめる）

---

## 段階5：wasm の発展（任意。必要に応じて）

効果と手間の釣り合いがよい順に並べている。ここに挙げたもの以外も、新しい機能を足すときに「サーバーを通さずブラウザで完結できるか」を考え、できるものはここに加えていく。

### 5-1 Markdown 変換の共有

- **目的**：今、編集画面での Markdown の貼り付けは BlockNote 組み込みの変換（`Editor.tsx` の `shouldPasteAsMarkdown` で判定してから BlockNote に渡す）で、`page post` の取り込みは `markdown.rs` と、実装が別になっている。数式（`$…$`・`$$…$$`）や、埋め込みの URL だけの段落の扱いも違う。同じ実装にして、貼り付けた結果と CLI・API・MCP で入れた結果を一致させる
- **変更範囲**：貼り付けの処理で、Markdown と判定したあと、wasm の `markdown_to_blocks` を呼ぶ。先に、今の貼り付けの挙動（VS Code からのコピー、HTML 付きのコピーなど）をテスト用データにしておき、置き換えで変わる所を確かめる
- **完了条件**：テスト用データが通る。数式と埋め込みの URL の段落も、`page post` と同じ結果になる
- **実施**（2026-12-06）：
  - wasm に `markdownToBlocks`（id は貼り付けごとの接頭辞＋連番）。貼り付けを Markdown として読むかの判定は `frontend/src/pasteMarkdown.ts` に分けた：VS Code の markdown、`text/markdown`、HTML 付きで明らかに Markdown のもの（2行以上の Markdown らしい行、http(s) へのリンク・太字・インラインコード）、プレーンテキストだけのもの。BlockNote どうしのコピーとファイルは既定の処理。BlockNote 自身の「HTML より Markdown を優先する」判定（`prioritizeMarkdownOverHTML`）は切った
  - ブロックにしたあとは `blocksToFullHTML` → `pasteHTML(…, true)` で置く（BlockNote の `pasteMarkdown` も最後は同じ経路なので、置き方は変わらない）。埋め込みになる1行（YouTube の URL だけなど）を文の途中に貼ったときは、既定の処理（リンクの文字）に任せる。wasm がまだ読み込めていなければ BlockNote の変換
  - **`markdown.rs` で、文中の素の http(s) の URL をリンクにするようにした**（BlockNote の変換はリンクにしていたので、貼り付けで後退しないように。`page post`・API・MCP で入れた本文も同じになる）。URL は ASCII の文字が続く所まで、末尾の句読点・閉じていない `)` は入れない
  - テスト用データ `backend/crates/brikrs-core/testdata/markdown.json`（`to_blocks`・`from_blocks`）を、Rust（`cargo test`）と vitest（ビルドした wasm）の両方で確かめる。判定は `pasteMarkdown.test.ts`
  - 置き換える前の BlockNote の変換の結果はテスト用データにしていない（vitest に DOM が無く、BlockNote の変換を動かせないため）。分かっている違い：数式（`$…$`・`$$…$$`）が数式になる、埋め込みの URL だけの行が埋め込みになる、段落の中の改行がそのまま改行になる
  - wasm は 346KB → 585KB（gzip 約 150KB → 242KB）。ほとんどが pulldown-cmark。編集画面を開いたときだけ読み込む

### 5-2 「Markdown をコピー」をブラウザで

- **目的**：ページの「…」メニューに「Markdown をコピー」を足す。サーバーを通さず、`page get` と同じ出力を得る
- **決めたこと**（2026-12-06）：front matter は付けない。本文の Markdown の先頭に `# タイトル` を足したものにする（front matter に要る作った人の名前・スレッドの判定は backend にあり、core に移すと作業が大きくなるため。人が読む・貼るには本文で足りる）。ページリンクの名前は、画面が持っているページの一覧（見えるページだけ）から作る
- **完了条件**：同じページで `page get` の本文（front matter を除いた部分）と出力が一致する
- **実施**（2026-12-06）：wasm に `markdownFromBlocks`（ページリンクの名前は `[[id, タイトル], …]` で渡す）。「…」メニューの「Markdown をコピー」は `import('./coreWasm')` で後から読み込み、編集中の最新の本文を変換する。クリップボードへは、Safari でも操作の続きとして扱われるように Promise のまま `ClipboardItem` で渡す。閲覧者が読む JS（index）は 380.15KB → 381.19KB（メニューの処理の分。wasm を読む処理は入っていない）

### 5-3 画像の前処理（やめた。下の「やらないもの」）

### 5-4 共同編集・差分マージ（保留）

- `yrs`（Yjs の Rust 版）などの CRDT を使えば、差分マージや同時編集の土台になる（README「今後の候補」の「衝突したときの差分表示・自動マージ」）。ただし BlockNote 側の共同編集の仕組み（Yjs）とサーバーの保存形式（BlockNote の JSON）の両方を変える大きな作業になる。個人使用では必要性が低いので、困ってから考える

### やらないもの

- **埋め込みを wasm のプラグインにする**：仕組みが大きくなるわりに、埋め込みの追加は年に数回。段階1-4の登録表で十分
- **画像の前処理を wasm にする（旧 5-3）**：向きの反映と Exif を消すのは、今の canvas の縮小（`imageResize.ts`）で済んでいる。`image` クレートでも書き出せる WebP は可逆圧縮だけで、写真では JPEG より大きくなる。HEIC も読めない。wasm が数百KB 増えるのに見合う利点が無い。縮小のきれいさが気になったら、アイコンの縮小（`avatar::flatten_and_resize`）を一般化して jpeg-encoder で書き出す形を考える（2026-12-06）
- **ブラウザ内の全文検索の索引**：公開範囲ごとに索引を分ける必要があり、見えないページの内容が漏れる危険がある。今の LIKE で困ったら、サーバー側（ngram・Mroonga）を先に考える

---

## 合間に入れる小さなもの

### sitemap.xml

- **目的**：検索エンジン向け。最初の描画をサーバーで行う（SSR）より、手間がずっと小さい
- **変更範囲**：`public.rs` に `/sitemap.xml` を足す。`Viewer::Guest` で見えるページだけ、`lastmod` は更新日時。タイムラインの投稿・返信を入れるかは設定で（既定は入れる）。`robots.txt` に Sitemap の行を足す
- **完了条件**：下書き・登録ユーザー限定・グループ限定・ゴミ箱のページが出ない（段階1-2の結合テストに足す）
- **実施**（2026-12-07）：
  - `public.rs` に `/sitemap.xml`（ゲストとして判定。最上位 `/` と、見えるページの `/p/<id>`・`lastmod`。上限 50,000）と `/robots.txt`（すべて許可＋Sitemap の行。`BRANDING_DIR/robots.txt` があればそれ）
  - サイトの設定 `sitemap_posts`（on / off、既定 on）。管理画面の「サイト」に「検索エンジン」の欄
  - 結合テスト：読み取りの表の全ページについて sitemap.xml に出るか（ゲストに見えるものだけ）、ログインしていても同じ、robots.txt、`sitemap_posts` を off にすると投稿が消えてタイムライン自体は残る

### 予約投稿

- **目的**：タイムラインの投稿を、指定した日時に公開する
- **変更範囲**
  - マイグレーション：`pages.publish_at`（任意の列）
  - 予約中は下書きと同じ扱い（作った人と管理者だけ見える）
  - 定期的な掃除（`maintenance.rs`、6時間ごと）とは別に、1分ごとの軽い確認で、`publish_at` を過ぎたものの下書きを外す
  - 投稿欄に「予約」ボタン。API・MCP にも `publish_at`
- **完了条件**：予約の時刻を過ぎると、タイムライン・フィード・最近の更新に出る。予約中はどこにも出ない（結合テスト）
- **実施**（2026-12-07）：
  - マイグレーション m20261207：`pages.publish_at`（索引付き）。予約中は `is_draft = true`（公開範囲の判定は変えていない）
  - 予約できるのはタイムラインの直下の投稿だけ、未来の1年以内。予約すると投稿日時（`created_at`）を予約の日時にする
  - `scheduled.rs`：1分ごと（`PUBLISH_CHECK_INTERVAL_SECS`、テスト用）に、時刻を過ぎた予約の下書きを外し、投稿日時・更新日時を予約の日時にそろえる。ゴミ箱の中のものは触らない
  - **タイムラインとタイムラインのフィードの並びを、id の順から投稿日時の順に変えた**（予約投稿は後から作った投稿より新しい位置に並ぶため）。続きの読み込み（`before`）は (投稿日時, id) で位置を決める
  - 設定の API に `publish_at`（日時で予約、null で取り消し）。`is_draft` を変えると予約は取り消される（false なら今すぐ公開）。公開範囲のダイアログは、下書きを切り替えたときだけ `is_draft` を送る（範囲だけ変えても予約は残る）
  - ゴミ箱から最上位に戻した予約投稿は、予約を取り消す（タイムラインの外で、祖先の制限が外れて公開されないように）
  - 画面：投稿欄の「⏰ 予約」、投稿の「⏰ 予約」の印と予約の日時、投稿のページで日時の変更・取り消し。API（`/api/v1/pages`）・MCP（`create_page`）の `publish_at`、CLI の `--publish-at`
  - 結合テスト：予約中は作った人・管理者だけ（ページ・タイムライン）、フィード・sitemap.xml に出ない、時刻を過ぎるとゲストに見えてフィード・sitemap.xml に出る、並びと続きの読み込み、過去・1年より先・タイムラインでない親・返信は断る、取り消し・範囲の変更・下書きを外す、他の人は取り消せない、API トークン（post）での予約、ゴミ箱から最上位に戻すと予約が消える
  - 「最近の更新」はタイムラインの投稿をもともと出さないので、予約投稿も出ない（完了条件の「最近の更新に出る」は当てはまらない）

### ユーザーアイコン（0.24）

- **目的**：投稿者などの名前の横にアイコンを出す。画像の変換を wasm でブラウザだけで行う（「サーバーを通さずブラウザで完結させる」の例）
- **決めたこと**（2026-12-06）：表示はタイムラインの投稿・返信、ナビゲーションの自分、編集履歴、ゲストコメントへの管理者の返信。DB に data URL（埋込テキスト）で保存し、画面へは `/avatars/<id>?v=<ハッシュ>` で配信。JPEG 128px
- **実施**（2026-12-06）：
  - `brikrs-core::avatar`：白地に重ねて 128px に縮める（面積平均）、data URL の検査（JPEG のマーカーから幅・高さを読む。32KB 以内）
  - `brikrs-core-wasm` の `avatarFromRgba`：縮小と JPEG 化（jpeg-encoder）。返す前にサーバーと同じ検査を通す。画像の読み込み（形式・Exif の向き）と切り取りはブラウザの canvas
  - マイグレーション m20261208：`users.avatar_hash`（配信の URL の ?v=）と `user_avatars`（本体。users の行に入れないのは、ログインのたびに読まないため）
  - `PUT /api/me/avatar`、`PUT /api/users/{id}/avatar`（管理者、API 専用ユーザーだけ）、`GET /avatars/{id}`（ログイン不要。?v= が今のものなら immutable）
  - 応答：`PublicUser.avatar`、`PageDetail.created_by_avatar`、履歴の `created_by_avatar`、ゲストコメントの管理者の返信の `avatar`
  - 画面：`Avatar.tsx`（閲覧者にも出す。wasm は使わない）、`AvatarEditor.tsx`（円の切り取り。lazy で読み込み、そこで初めて wasm を読む）
  - 結合テスト：設定・/api/me・形式違い・大きさ違い・上限超え・ゲスト、配信（Content-Type・キャッシュ）、ページの作った人・履歴、管理者と API 専用ユーザー・ログインできる人、削除
- **注意**：`/avatars/<id>` は id を変えれば誰のものでも取れる（名前と同じく、閲覧者に見せる前提）

---

## 関連する技術的な負債

- **chrono の保守終了**（RUSTSEC-2026-0543）：段階1-3で `brikrs-core` に chrono を入れないので、移行の範囲は backend だけになる。急ぐ理由が出たら jiff か time へ
- **`api/pages.rs` の分割**：段階1-1でハンドラーを触るついでに行う

## 先に決めること

1. ~~段階2で wasm のビルドに使う道具（`wasm-pack` か `wasm-bindgen-cli` か）。Windows と Mac の両方に入れる必要がある~~ → **wasm-bindgen-cli**（2026-12-05）。ビルドのたびに外から道具を取ってこない。Windows にも `cargo install wasm-bindgen-cli --version 0.2.129 --locked` が要る
2. ~~段階3の API で、既存ページの上書きまで入れるか（今の CLI は新規作成だけ）~~ → **入れる**（2026-12-05）。base_version を必須にして、画面と同じ衝突検知を通す
3. ~~段階4の MCP サーバーの配布方法（`cargo install` だけでよいか）~~ → stdio 版は `cargo install --git` のまま。手元に入れずに使いたい場合は 4-2 の HTTP でつなぐ（2026-12-06）
4. ~~4-3 の OAuth クライアントの登録方法（事前登録か DCR か）~~ → **事前登録**（2026-12-06）。誰でも登録できる入口を作らない
5. ~~自動投稿向けに、新規作成・返信だけの権限を足すか~~ → **`post` を足す**（2026-12-06）。API トークンでも選べるようにする
