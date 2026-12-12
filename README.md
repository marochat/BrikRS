# BrikRS

Notion ライクな軽量 wiki / ミニブログ。

| 層 | 技術 |
|---|---|
| バックエンド | Rust / axum 0.8 / SeaORM 2.0（MariaDB / SQLite） |
| フロントエンド | Vite / React / TypeScript / BlockNote 0.56 / Bootstrap 5.3（SCSS のみ。JS は使わない） |
| DB | MariaDB 11.4（既存の MariaDB に DB を1つ足して使える）か SQLite（DB を用意せず、コンテナ1つだけで動く）。`DATABASE_URL` の書き方で切り替える |
| コンテナ | distroless（`cc-debian13:nonroot`）に実行ファイルと静的ファイルだけを置く。イメージ約64MB |

> **このプロジェクトについて**
> 個人で開発・運用している CMS を公開しているものです。0.x のあいだは、機能や設定・DB の構成が予告なく変わることがあります。
> 不具合の報告や要望は Issue で受け付けますが、対応や修正の時期・可否はお約束できません。利用は自己責任でお願いします（[LICENSE](LICENSE) のとおり無保証です）。
> コードとドキュメントの大部分は、AI のコーディング支援ツール（[Claude Code](https://claude.com/claude-code)）を使って書いています。仕様・設計の判断と、動作の確認・運用は作者が行っています。

## スクリーンショット

![閲覧画面（ログインしていない人の見え方）](docs/images/page-view.png)

| 編集（「/」でブロックを挿入） | タイムライン（ダーク表示） |
|---|---|
| ![編集画面](docs/images/editor.png) | ![タイムライン](docs/images/timeline-dark.png) |
| **管理画面（アクセス解析）** | **API トークン（スクリプト・MCP 用）** |
| ![アクセス解析](docs/images/admin-access.png) | ![API トークン](docs/images/api-tokens.png) |

画面は初期データ（サンプルページ）を入れた直後のもの。アクセス解析の数字と、タイムラインの投稿・返信・アイコン・トークンは撮影用に入れたデモのデータ。

## 起動方法

### A. コンテナで動かす（本番と同じ形）

```bash
docker compose up -d --build
docker compose exec brikrs_app /app/brikrs create-user admin --admin --name 管理者   # パスワードを入力（10文字以上）
# → http://127.0.0.1:8081
```

### B. 開発モード（ホットリロード）

```bash
docker compose -f compose.dev.yml up -d          # MariaDB（127.0.0.1:3307）
cd backend && cp -n .env.example .env
cargo run -- create-user admin --admin --name 管理者
cargo run                                         # API（127.0.0.1:8080）
cd ../frontend && npm install && npm run dev      # http://localhost:5173（/api・/uploads・フィードは 8080 へ中継）。先に編集画面の wasm を作る
# Docker のコンテナ（8081）を相手にするなら：BRIKRS_BACKEND=http://127.0.0.1:8081 npm run dev
```

編集画面の wasm：`npm run dev` は、先に `npm run wasm`（[frontend/scripts/build-wasm.mjs](frontend/scripts/build-wasm.mjs)）で `backend/crates/brikrs-core-wasm` をビルドし、`frontend/src/wasm/`（Git 管理外）に置く。初めてのときは `rustup target add wasm32-unknown-unknown` と `cargo install wasm-bindgen-cli --version 0.2.129 --locked` が要る。wasm-bindgen-cli の版は `backend/Cargo.lock` の wasm-bindgen と完全に同じでなければならず、Dockerfile の `WASM_BINDGEN_VERSION` も合わせる（食い違っていれば `npm run wasm` が止まって、入れるべき版を表示する）。`npm run build` を手元で走らせるときも、先に `npm run wasm` が要る（Docker のビルドでは wasm のステージが作る）。wasm は編集画面（Editor）を開いたときだけ読み込み、閲覧者には配らない。Rust 側を変えたら `npm run wasm` で作り直す（版番号が画面と違えばブラウザのコンソールに警告が出る）

テスト：`cargo test`（backend/）は DB の要らない単体テストだけを走らせる（共有クレート `brikrs-core` の分も含む。MCP サーバーは `cargo test -p brikrs-mcp`）。フロントは `npm test`（frontend/、vitest。先に wasm を作る）で、URL の判定と Markdown の変換がサーバーと同じ答えになるかを確かめる（例は [backend/crates/brikrs-core/testdata/urls.json](backend/crates/brikrs-core/testdata/urls.json)・[markdown.json](backend/crates/brikrs-core/testdata/markdown.json)。`cargo test` も同じファイルを読む）。`brikrs-core` は wasm にしてブラウザでも使う予定なので、DB・サーバー・乱数・日時に依存するものを入れない。`cargo build --target wasm32-unknown-unknown -p brikrs-core`（`rustup target add wasm32-unknown-unknown` が要る）が通ることを確かめる。閲覧権限の結合テスト（[backend/tests/access_matrix.rs](backend/tests/access_matrix.rs)）は、「ゲスト／グループ外／グループ内／作った人／管理者」×「主な API」の組み合わせ（API トークンの読み取り・書き込み・失効・期限切れ、`/mcp` も）を、ビルドしたサーバーを起動して HTTP で確かめる。MariaDB 版と SQLite 版の2つがあり、`cargo test --test access_matrix -- --ignored access_matrix_sqlite` は Docker なしで走る（1分ほど）。MariaDB 版も合わせて走らせるには、上の `compose.dev.yml` を起動してから `cargo test --test access_matrix -- --ignored`。MariaDB 版はテストごとに `brikrs_test_<pid>` という DB を作り、終わったら消す（開発用の `brikrs` の DB には触れない）。接続先は `BRIKRS_TEST_DB_URL`（既定は `mysql://root:devroot@127.0.0.1:3307`）で変えられる。SQLite 版は一時フォルダに DB のファイルを作る。API を足したり公開範囲の判定を変えたりしたら、このテストにも行を足す。リリースの前は両方を走らせる。マイグレーションを足したら、`cargo test --test schema_parity -- --ignored`（MariaDB が要る）で、MariaDB と SQLite のスキーマ（列・既定値・一意・索引・外部キー）が同じかを確かめる。`brikrs db copy` は `cargo test --test db_copy -- --ignored`（`db_copy_sqlite` は Docker なし、`db_copy_mariadb` は SQLite → MariaDB → SQLite の往復）。表を足したら、`backend/src/dbcopy.rs` の `TABLES` とこのテストの表の一覧にも足す（足し忘れると `db copy` が断る）。

## 初期データ（サンプルページ）

新しく入れた DB（ユーザーもページも無い）の初回起動で、次のページを自動で作る。自由に編集・削除してよい。

- 👋 BrikRS へようこそ（子ページ：📘 使い方ガイド、🎨 書式サンプル、📐 仕様と設計、🛠️ 運用ガイド）
- 💬 つぶやき（タイムラインの例。投稿4件、1件はピン留め）
- 🗨️ 雑談掲示板（掲示板の例。スレッド1件、返信2件）
- 📝 下書きのサンプル（管理者にだけ見える。サンプルのページには作った人がいないため）

内容と画像は実行ファイルに埋め込んである（`backend/src/seed.rs`、`backend/seed/`）。`SEED_SAMPLES=false` で作らない。既存の DB に足すときは `brikrs seed`。

新しい版でサンプルの内容が変わったら、`brikrs seed --update --user <username>` で入っているサンプルを上書きできる（先に `--dry-run` で何をするか確かめられる）。

- どのページがどのサンプルかは、`seed` のときに `site_settings` の `seed_pages` に記録する。記録の無い DB（0.10.2 までに入れたもの）では、初回だけタイトルと親子関係で探して記録する
- 上書きするのは本文・タイトル・アイコンだけ。ページ番号・位置・下書きかどうかは変えない。前の本文は編集履歴に残る（`--user` の人の編集として）。中身が同じなら何もしない
- 自分で作ったページ・投稿には触れない。削除したサンプルは作り直さない（ゴミ箱にあるものは、戻せば次から対象になる）。新しい版で足されたサンプルは作る
- 消したサンプルへのページリンクは、タイトルの文字だけにする

## 機能

- **閲覧は公開、編集はログインした編集者のみ**。複数の編集者を管理者が追加・管理
- **管理画面**（管理者のみ。ナビバーの「管理」）：「ユーザー」「アクセス解析」「ログイン監視」「不審なアクセス」などのタブ。期間は 7 / 30 / 90日
  - アクセス解析：ページビュー、ユニーク訪問者、セッション、日別の推移、よく見られているページ、参照元。ログインしている編集者の閲覧と bot（User-Agent で判定）は数えない
  - ログイン監視：試行・失敗の数、日別の失敗、IP ごとの失敗（期間内に5回以上なら「⚠ 要注意」）、最近の失敗（パスワード / 2段階認証 / 回数制限で拒否 / 承認待ちのアカウント）
  - 不審なアクセス：どの経路にも当たらないリクエストのうち、よく狙われるパス（`/.env`・`/wp-login.php`・`*.php` など）・ディレクトリをさかのぼる手口・クエリの攻撃らしい値は、index.html ではなく 404 を返し、IP と種類ごとにまとめて1分ごとに記録する（`security_events`。ログにも1行ずつ出るので fail2ban などで読める）。あわせて、同じ IP からの 401・403・404・405 が5分に30回を超えたもの、API トークン・OAuth クライアントの当て推量、CSRF トークンの不一致、ゲストの書き込みが他のサイトから来たもの、CAPTCHA の不正（答えの違い・偽のトークン・早すぎる送信）、5xx の応答、BrikRS 固有の入口（`/api/v1/`・`/mcp`・`/oauth/` など）への 4xx、1秒を超えた GET（`SECURITY_SLOW_MS`）、普通の経路に来たさかのぼり・攻撃らしい値も記録する。ブロックはしない。`.` を含む無いパスも 404（画面の経路には `.` が無い）。管理画面の「不審なアクセス」タブで、件数・日別の推移・種類・よく狙われるパス・IP ごと（同じ IP のログインの失敗・成功と突き合わせ）・最近の記録を見られる。5xx と、よく狙われるパス・さかのぼりに 2xx・3xx を返した記録は「⚠ 想定外の応答」として目立たせる。`brikrs security export` で記録のパスを書き出し、`brikrs security replay http://127.0.0.1:8080 <ファイル>` で手元のサーバーに送り直して、想定外の応答が無いかを確かめられる（送り先は localhost だけ。パスは正規化せずにそのまま送る。パスは「IP × 種類」の記録ごとに例を1つしか残さないので、送られたものすべてではない）
  - 記録は IP アドレスを含むので、定期的な掃除で古いものを消す（不審なアクセスの記録も。`LOG_RETENTION_DAYS`、既定 180日）
- **ゲストコメント・リアクション**（タイムライン）：管理画面のサイトタブで有効にし、タイムラインのページごとに「…」メニューで受け付ける。表示形式をタイムライン以外にすると、表示も受け付けもしない（データは残る）
  - ゲストコメント：ログインしていない人がタイムラインの投稿にコメントできる。管理者が「管理 › コメント」で承認するまで公開しない（却下は削除）。本文はただのテキスト（名前30文字・本文1000文字まで）。管理者は公開中のコメントに返信できる。投稿した人は自分のコメントを削除できる
  - 送信の対策：画像の CAPTCHA（このサーバーで生成、外部サービスなし。サイトタブで切り替え）、使い捨てのフォーム用トークン、ハニーポット、IP ごとの回数制限、承認待ちの総数の上限、ログインユーザーと同じ名前の禁止
  - リアクション：誰でも投稿・返信に 👍 ❤️ 😂 😮 🎉 を付けられる（件数は公開）。同じ人の重複は Cookie と IP ごとの上限で防ぐ（目安）
  - IP アドレスと User-Agent は `GUEST_IP_RETENTION_DAYS`（既定 90日）を過ぎたら消す。承認されないままのコメントも削除する
  - 承認待ちのメール通知（任意）：`SMTP_SERVER`・`SMTP_PORT`（既定 465、SMTP over SSL）・`SMTP_USER`・`SMTP_PASSWD`・`MAIL_FROM`・`COMMENT_NOTIFY_TO`（宛先、カンマ区切り）を設定すると、承認待ちが出たときに知らせる。数分ごとにまとめて1通（名前・投稿のタイトル・本文の先頭100文字・管理画面の URL。IP は入れない）、送ったあと30分は送らない。設定の確認は `brikrs mail-test`
- **サインアップ（承認制、任意）**：管理画面のサイトタブで有効にすると、ログイン画面に「アカウントを申し込む」が出る（既定はオフ）。申し込みにはユーザー名・表示名（30文字まで）・パスワード・管理者へのひとこと（任意、500文字まで）を書いてもらい、管理者が「管理 › ユーザー」で承認するまでログインできない（却下は削除）
  - 送信の対策はゲストコメントと同じ：画像の CAPTCHA（サイトタブで切り替え、既定でオン）、使い捨てのフォーム用トークン、ハニーポット、IP ごとの回数制限（受け付けは1日3件）、承認待ちの総数の上限（50件）、他のサイトからの送信を断る。ユーザー名・表示名は、ほかのユーザー（承認待ちを含む）と見分けのつかないもの（大文字・小文字、見えない文字・向きを変える文字の違いだけ）を断る。ユーザー名が使われているかは CAPTCHA を通ってから調べる
  - 承認待ちのメール通知はゲストコメントと同じ設定（`COMMENT_NOTIFY_TO` などの SMTP）で、コメントとは別の1通にまとめる。承認されないまま `GUEST_IP_RETENTION_DAYS`（既定 90日）を過ぎた申し込みは消す
  - 承認したアカウントは、管理者が作ったものと同じ編集者になる（見られるページは編集もできる）。掲示板の「投稿は書いた人だけが編集」と、変えられたくないページの🔐ロックを組み合わせて使う
  - メールアドレスは預からないので、承認の知らせは届かない。パスワードを忘れた人は管理者が再設定する
- **2段階認証**（任意）：「アカウント」で認証アプリ（Google Authenticator など）を登録すると、ログイン時に6桁のコードも求める。認証アプリを失くしたときのリカバリーコード（使い捨て10個）付き。管理者はユーザー管理から他の人の2段階認証を解除できる。管理者自身が締め出されたときは `brikrs reset-totp <username>`
- **ページ**：作成・編集、階層ツリー（ドラッグ＆ドロップで並べ替え・入れ子）、アイコン、パンくず、子ページ一覧、バックリンク（このページへリンクしているページの一覧）
- **レイアウト**：上部のナビバーと左のカード型のページツリー。スマホ幅ではナビは折りたたみ、ページツリーは左から出るパネルになる。文字は端末の標準のフォント（Web フォントは使わない）。配色は OS の設定に合わせたライト / ダーク
- **表示名**：ページの作成者・タイムラインの投稿者として出る名前。「アカウント」で自分のものを、管理者は管理画面の「ユーザー」で誰のものでも変えられる（1〜128文字）。ログインに使うユーザー名は変わらない。変えると、過去のページの作成者の表示も新しい名前になる（コメントに残した名前は変わらない）
- **アイコン**：「アカウント」で画像を選び、円の中に入る範囲（位置・大きさ）を決めて保存する。タイムラインの投稿・返信、ナビゲーション、編集履歴、ゲストコメントへの管理者の返信で名前の横に出る（無い人は頭文字の丸）。縮小と JPEG（128px）への変換はブラウザの wasm で行い、DB には data URL で保存する（サーバーでも 128×128 の JPEG・32KB 以内かを確かめる）。API 専用ユーザーのアイコンは管理画面の「ユーザー」で設定する
- **カラーテーマ**：「アカウント」の「表示」で「OS の設定に従う」「ライト」「ダーク」を選べる。アカウントに保存するので、別の端末でログインしても同じになる（ログインしていない閲覧者は OS の設定に従う）
- **閲覧画面**：未ログインの閲覧者には BlockNote を配らず、軽い自前の描画（`BlockView`）で表示する。編集者は BlockNote を後から読み込む
- **ブロック編集**：BlockNote（`/` でブロック挿入メニュー）、0.8秒後に自動保存
- **公開範囲**：ページの「…」メニューの「公開範囲・下書き…」で、公開（誰でも）・登録ユーザー（ログインしている人）・グループ（選んだグループの人と管理者）から選ぶ。子ページにも効き、祖先の範囲もすべて満たす人だけが見られる。見られない人にはツリー・検索・最近の更新・バックリンク・フィード・OGP のどこにも出ず、URL を開いても 404。タイムラインの投稿欄でも、投稿ボタンの横で選べる
- **下書き**：同じダイアログで切り替える。作った人と管理者にだけ見える（子ページも含む）。下書きを外すと、選んでおいた公開範囲になる
- **グループ**：管理画面の「グループ」タブで作成・削除し、ユーザーを入れる（1人が複数のグループに入れる。新しいユーザーはどこにも入っていない）。管理者は特別なグループの扱いで、全部のページを見られる
- 公開範囲・下書きを変えられるのは、ページを作った人と管理者だけ。管理者以外は、自分が入っているグループを1つ以上含めないと保存できない（自分も見られなくなるため）
- ページの移動で、親ページの下書き・公開範囲の制限が変わる（制限の外へ出す・制限のあるページの下へ入れる）ときも、できるのは作った人と管理者だけ。サイドバーのドラッグでは確認を出す。同じ制限の中での付け替えは誰でもできる
- **ロック**：「…」メニューの「🔐 ロック」で、作った人と管理者のほかは閲覧だけにする（本文・タイトル・設定の変更、版の復元ができない）。ロック中は作った人・管理者も移動・ゴミ箱へ移すことはできず、先にロックを外す。ロックはそのページ自身だけに効き、子ページ（返信・データベースの行）には効かない。ロックの下に子ページを作る・返信することはできる。子孫にロック中のページがあると、親ページもゴミ箱へ移せない（ロックを外せるのはそのページを作った人と管理者なので、作った人がばらばらのときは管理者が外す）。CLI の `page move`・`page trash` も同じく断る
- **最近の更新**：ナビバーから。更新の新しい順に30件（タイムラインの投稿は除く）。`/feed.atom` で Atom フィードも配信。先頭の「タイムラインの新着」に、最近7日（日数は「管理 › サイト」で変えられる。出さないこともできる）の投稿・返信の数をタイムラインごとに出す（投稿日時で数え、見えないもの・下書きは数えない。リンク先はタイムライン）。サイドバーのタイムラインには、前に開いたあとの投稿・返信の数を赤い「新着 N」で出す（自分の投稿は数えない。ログイン中はサーバーに、ゲストはブラウザに開いた時刻を残す。一度も開いていなければ最近7日、さかのぼるのは30日まで）。タイムラインの中でも、前に開いたあとの投稿・返信に「NEW」、返信の木に「新しい返信 N件」を出す
- **sitemap.xml**：`/sitemap.xml` に、ログインしていない人に見えるページの一覧（更新日時付き）を出す。下書き・予約中・公開範囲を限ったページとその子孫、ゴミ箱のページは出さない。タイムラインの投稿・返信を入れるかは「管理 › サイト」の「検索エンジン」で選ぶ（既定は入れる）。`/robots.txt` はすべて許可して sitemap.xml の場所を書く（`BRANDING_DIR` に robots.txt を置くと、そちらを返す）。ログインしていない人の `/` は、ルートの先頭のページ（`/p/<id>`）へ 302 で移す（`/` は sitemap.xml に入れない）
- **タイムライン（ミニブログ）**：「…」メニューで「タイムライン表示にする」と、子ページを投稿として新しい順に本文ごと並べる（スクロールで続きを読み込む）。編集者には上部に投稿欄が出て、書いて「投稿」（Ctrl+Enter）すると子ページになる（タイトルは本文の1行目から自動）。投稿はツリーには出さず件数だけ表示。`/p/<id>/feed.atom` でタイムラインのフィード。並びは投稿日時の順
- **予約投稿**：投稿欄の「⏰ 予約」で日時を選んで「予約投稿」すると、その日時に公開する（1年先まで）。予約中は下書きと同じく作った人と管理者だけに見え、タイムラインでは予約の日時の位置に「⏰ 予約」の印付きで並ぶ。公開は1分ごとの確認で行い、投稿日時は予約の日時になる。日時の変更・取り消しは投稿のページの「⏰ 予約投稿」の欄から、今すぐ公開するには「公開範囲を変える」で下書きを外す。予約できるのはタイムラインの直下の投稿だけ（返信は不可）。API・MCP の `publish_at`、CLI の `--publish-at` でも予約できる
- **月別アーカイブ**：タイムラインの「📅 アーカイブ」で月を選ぶと、その月の投稿だけを表示（月ごとの件数付き、ピン留めも日付順に並ぶ）。URL は `/p/<id>?month=2026-10`。月の区切りは閲覧している人のタイムゾーン
- **ピン留め**：タイムラインの投稿の「📌 固定」で先頭に固定する（複数可）
- **データベースページ**：「…」メニューで表示形式を「データベース」にすると、子ページを型付きの列（テキスト・数値・選択・日付・チェックボックス・URL）を持つ「行」として表で並べる（Notion のデータベースのような機能）。「⚙ 列を編集」で列を増減・変更、「＋ 行を追加」で行を増やす。行は普通の子ページなので開けば本文も書け、検索・最近の更新・バックリンクにも通常のページと同じように出る
- **ページテンプレート**：「…」メニューの「テンプレートにする」を付けたページは、以後どこからでも「テンプレートから作成…」で選んで、本文・アイコンをコピーした子ページを作れる
- **ブロックスニペット**：「/」メニューの「スニペットを管理」から、よく使う複数ブロックの組み合わせを名前・絵文字付きで登録しておける。「/」メニューから1回のクリックでまとめて挿入できる（ログインしている編集者なら誰でも作成・編集・削除できる）
- **数式**：「/」メニューの「数式（ブロック）」「数式（インライン）」から LaTeX を書き、KaTeX で表示する（数式を含むページを開いたときだけ KaTeX を読み込む）。文中で `$…$` と打つとインライン数式に、行頭で `$$` + 空白、または `$$…$$` だけを打つと数式ブロックになる。「$5 と $10」のような金額や、インラインコードの中では反応しない
- **YouTube**：「/」メニューの「埋め込み」→「YouTube」で動画の URL を貼ると埋め込む。最初はサムネイルだけを出し、再生ボタンを押したときに初めてプレーヤー（youtube-nocookie.com）を読み込む
- **Google マップ**：「/」メニューの「埋め込み」→「Google マップ」で、場所のページの URL、「共有」→「地図を埋め込む」のコード、マイマップの URL（または「自分のサイトに埋め込む」のコード）を貼ると地図を埋め込む。iframe は `loading="lazy"` で、画面に近づいてから読み込む。ページには地図を表す値（埋め込みコードの `pb`・マイマップの `mid`・場所の名前と座標）だけを保存し、URL は表示のたびに組み立てる。場所の URL は API キーの要らない `output=embed` で表示する（Google が公開している方法ではないので、将来使えなくなる可能性がある）。短縮 URL（maps.app.goo.gl）は使えない。マイマップは「リンクを知っている全員」に公開しておく
- **X（Twitter）の投稿**：「/」メニューの「埋め込み」→「X（Twitter）の投稿」で投稿の URL（x.com・twitter.com）を貼ると、X の oEmbed（publish.x.com、公開の API）から投稿者・本文・日付を読み込んでカードで表示する。内容はページに保存し（表示のたびに X へ取りに行かない。元の投稿が消されても残る）、編集画面の「↻」で取り直せる。画像・動画は保存せず「画像・動画あり」の印だけを出し、カードの「X で表示」を押したときに初めて公式の表示（platform.twitter.com の iframe）を読み込む。X の widgets.js は使わない。本文も検索の対象
- **GitHub Gist**：「/」メニューの「埋め込み」→「GitHub Gist」で Gist の URL を貼ると、ファイルの内容を GitHub の API から読み込んでコードとして表示する。内容はページに保存し（表示のたびに GitHub へ取りに行かない）、編集画面の「↻」で最新の内容を取り直せる。コードも検索の対象
- **目次**：見出しが2つ以上あるページで、広い画面は左のページツリーの下、狭い画面はページ上部に出す。クリックでその見出しへ移動。編集中は保存のたびに更新
- **ハッシュタグ**：本文の `#Rust` のような語をクリックすると、そのタグで検索する（閲覧画面とタイムラインで。編集画面ではふつうの文字）。URL の `#section`、数字だけの `#1` は対象外
- **共有用のタイトル・説明（OGP）**：`/p/<id>` の HTML の `<head>` に、ページのタイトル・本文の冒頭・最初の画像を入れる。X などに貼るとカードになる
- **Markdown の貼り付け**：プレーンテキスト、VS Code からコピーした Markdown、HTML 付きでも中身が明らかに Markdown のテキストは、見出し・リスト・コード・数式などの書式として貼られる（VS Code からのそれ以外の言語のコードは従来どおりコードブロック）。変換は `brikrs page post`・API・MCP の取り込みと同じ（wasm）で、YouTube・X の投稿・Google マップの URL だけの行は埋め込みになり、文中の素の URL はリンクになる
- **Markdown をコピー**：ページの「…」メニューから、本文を Markdown でクリップボードへ（先頭にタイトルの見出し）。`brikrs page get` の本文と同じ変換を、サーバーを通さずブラウザ（wasm）で行う
- **ページリンク**：本文で `@` → ページを選ぶとリンクになる。リンク先を改名しても最新のタイトルで表示される。一致するページが無ければ、その場で子ページとして作成してリンクできる
- **検索**：`Ctrl+K`（⌘K）。スペース区切りで AND 検索。タイトルと本文が対象で、ヒット箇所を強調表示
- **画像**：`/画像` からアップロード、または貼り付け。PNG / JPEG / GIF / WebP、10MBまで
  - 画像を選んで出るツールバーの「左に回り込み」「右に回り込み」で、文字を回り込ませる（幅は本文の 40%、ハンドルで変更可。スマホの幅では回り込ませない）。閲覧画面は文字が画像の下まで回り込み、エディタは段落ごと画像の横に並ぶ
  - 表のセルの中にも置ける（セルで「/」→「画像」、貼り付け、ドロップ）。大きさは列の幅に収まり、列の幅は閲覧画面でもエディタと同じ。表の左のつまみのメニューの「枠線なし」で、写真を並べるのに使える
  - 大きな画像の縮小（任意）：管理画面のサイトタブで長い辺の上限（1280〜3840 px）を選ぶと、JPEG・PNG・WebP をブラウザで縮小してから送る（Exif は残らない。GIF はそのまま）
- **編集履歴**：ページの「履歴」から過去の版を表示・復元（編集者のみ）。同じ人の15分以内の連続した編集は1つの版にまとめる。ページごとに新しい100件まで残す
- **同時編集の衝突検知**：他の人が先に保存していたら、保存せずに知らせる。「自分の変更で上書き」か「自分の変更を捨てて最新を読み込む」を選ぶ（どちらでも相手の版は履歴に残る）。タブに戻ったとき、未保存の変更が無ければ最新を読み直す
- **ゴミ箱**：「ゴミ箱へ」で子ページごと移動。ゴミ箱画面から復元・完全削除・空にする。親がゴミ箱にある状態で子だけ復元すると最上位に出る（親の下書き・公開範囲の制限を受けていたページは、制限が外れないよう下書きにして戻す）。30日経つと自動で完全に削除する
- **タイムラインの返信**：投稿の「💬 返信する」から返信でき、返信にも返信できる（返信は投稿の子ページとして保存する）。返信は投稿の下に新しい順の木で出し、「▸ 返信 N件」で畳める（返信が4件以上なら最初は畳む。開閉はブラウザに覚える）。投稿・返信の日時から開くと、元の投稿からの流れと、そのページへの返信が一緒に出る。見出しの「🗑」で、その投稿・返信を下の返信ごとゴミ箱へ移す（編集者のみ）。返信は最近の更新・フィードには出さない
- **CLI からの投稿・読み出し**（`brikrs page`）：サーバーに SSH で入ってコンテナで実行する前提で、認証なしで DB に直接つなぐ（`create-user` などと同じ扱い）。Claude Code などからの自動投稿・記事の読み出し用で、本文は Markdown で受け渡す。投稿は Web から作ったときと同じく、検索・バックリンク・編集履歴に反映される
  ```sh
  docker compose exec -T brikrs_app /app/brikrs page list                 # ツリー順の一覧（--json も可）
  docker compose exec -T brikrs_app /app/brikrs page get 12               # 1ページを Markdown で（先頭に id・タイトルなど。--json は BlockNote のまま）
  docker compose exec -T brikrs_app /app/brikrs page export > pages.json  # 全ページを JSON の配列で
  docker compose exec -T brikrs_app /app/brikrs page post --user admin --parent 5 < note.md
  #   先頭の「# 見出し」がタイトルになる（--title で指定も可）。--draft で下書き、--icon で絵文字
  #   --members でログインしている人だけ、--group <グループ名> でそのグループの人だけ（複数指定可）
  #   --publish-at 2026-12-24T09:00:00+09:00 でタイムラインへの予約投稿
  docker compose exec -T brikrs_app /app/brikrs page thread 33             # タイムラインの投稿を、返信の木ごと Markdown で
  docker compose exec -T brikrs_app /app/brikrs page post --user admin --reply-to 33 < reply.md  # 投稿・返信への返信
  docker compose exec -T brikrs_app /app/brikrs page move 40 --parent 33   # 別の親の下へ移す（トップの投稿を返信に付け替えるなど。root で最上位）
  docker compose exec -T brikrs_app /app/brikrs page trash 40 --user admin # 子ページ（返信）ごとゴミ箱へ
  ```
  扱う書式は見出し・段落・リスト・チェックリスト・引用・コード・区切り線・画像（URL のみ）・表・数式（`$$…$$`）・YouTube・Google マップ・X の投稿（URL だけの段落。X の投稿は ID だけを持つカードになり、本文は編集画面の「↻」で取る）と、太字・斜体・取り消し線・インラインコード・リンク・インライン数式（`$…$`）。段落内の改行はそのまま改行になる。CLI は新規作成だけで、既存ページの上書きは API トークン（下）で行う
- **API トークンでの投稿・読み出し**（`/api/v1/`）：SSH を使わずに、手元のスクリプトや AI ツールから `brikrs page` と同じことをする（本文は Markdown。変換は CLI と同じ）。トークンは「アカウント」の画面で作る（作るときに現在のパスワードが要る。トークンは作った直後に一度だけ表示し、サーバーには SHA-256 だけを残す）。権限は「読み取り」（GET だけ）・「投稿だけ」（読み取りと、新規作成・返信だけ。無人の自動投稿向け）・「書き込み」（上書き・移動・ゴミ箱も）で、見られる・書き換えられるページはトークンを作った人と同じ。管理画面の API は使えない。期限（30日・90日・1年・なし）を選べ、使わなくなったら「失効」させる
  - **API 専用ユーザー**：スクリプト・AI ツール・MCP だけで使うユーザーは、パスワードを持たせずに作れる（管理画面の「ユーザー」で「API 専用」、CLI なら `brikrs create-user <名前> --api-only`）。画面からはログインできず、トークンは管理者が管理画面で作る（そのとき管理者自身のパスワードが要る）。サーバーの CLI（`brikrs page --user <名前>`）はパスワードを使わないので、そのまま使える。既存のユーザーも「API 専用にする」で切り替えられ（ログイン中の端末はログアウト、2段階認証も解除）、パスワードを設定し直せば戻る。API 専用ユーザーは管理者にできない（トークンが漏れたときに、他の人の下書き・非公開のページまで読まれないように）
  - 管理画面の「ユーザー」の「トークン」で、各ユーザーのトークンの一覧（最後に使った日時など）を見て、失効させられる。管理画面でトークンを作れるのは API 専用ユーザーのものだけで、パスワードでログインする人のものは本人が作る（管理者が、他の人の名前で書き込めるトークンを作れないように）
  ```sh
  export BRIKRS=https://wiki.example.org BRIKRS_TOKEN=brk_...
  auth=(-H "Authorization: Bearer $BRIKRS_TOKEN")
  curl -s "${auth[@]}" $BRIKRS/api/v1/me                                   # トークンの持ち主と権限
  curl -s "${auth[@]}" $BRIKRS/api/v1/pages                                # 見えるページの一覧（ツリー順）
  curl -s "${auth[@]}" $BRIKRS/api/v1/pages/12                             # 1ページ（JSON。本文は markdown、上書き用の version）
  curl -s "${auth[@]}" "$BRIKRS/api/v1/pages/12?format=markdown"           # front matter 付きの Markdown だけ（brikrs page get と同じ形）
  curl -s "${auth[@]}" $BRIKRS/api/v1/pages/33/thread?format=markdown      # タイムラインの投稿を、返信の木ごと
  curl -s "${auth[@]}" "$BRIKRS/api/v1/search?q=キーワード"
  curl -s "${auth[@]}" $BRIKRS/api/v1/recent                               # 最近の更新（画面と同じ30件。タイムラインの投稿・返信は除く）
  # 作成（先頭の「# 見出し」がタイトル。title・icon・draft・visibility（public/members/groups）・groups（グループ名の配列）も指定できる）
  jq -Rs '{markdown: ., parent_id: 5}' note.md | curl -s "${auth[@]}" -H 'Content-Type: application/json' --data-binary @- $BRIKRS/api/v1/pages
  jq -Rs '{markdown: ., reply_to: 33}' reply.md | curl -s "${auth[@]}" -H 'Content-Type: application/json' --data-binary @- $BRIKRS/api/v1/pages
  # 上書き（base_version は読んだときの version。その後に誰かが保存していれば 409 になるので、読み直してからやり直す）
  jq -Rs '{markdown: ., base_version: 7}' page.md | curl -s "${auth[@]}" -X PUT -H 'Content-Type: application/json' --data-binary @- $BRIKRS/api/v1/pages/12
  curl -s "${auth[@]}" -X POST -H 'Content-Type: application/json' -d '{"parent_id":33}' $BRIKRS/api/v1/pages/40/move   # null で最上位
  curl -s "${auth[@]}" -X DELETE $BRIKRS/api/v1/pages/40                   # 子ページ（返信）ごとゴミ箱へ
  ```
  - 上書きは、画面の編集と同じく版番号で衝突を確かめ、編集履歴に残る（ロック中のページは作った人と管理者だけ）。**Markdown で表せないもの（文字の色・配置・データベースの列の値・埋め込みの細かい設定など）は、上書きすると失われる**。消えたものは編集履歴から戻せる
  - 失効・期限切れ・間違ったトークンは 401、読み取りトークンでの書き込み・投稿だけのトークンでの上書き・移動・ゴミ箱は 403、見えないページは 404。トークンごとに1分120回（`API_RATE_LIMIT`）、認証の失敗は IP ごとに15分20回（`API_AUTH_FAIL_LIMIT`）まで
  - `/api/v1/` は Cookie では使えない（Cookie とトークンを両方付けると 400）。そのため CSRF の対策は要らない。他のサイトのページから送らせることも、CORS を許していないのでできない
- **MCP サーバー**：Claude Code・Claude デスクトップなどの MCP クライアントから、BrikRS を調べる・書き込む道具として使う。つなぎ方は2通りで、道具はどちらも同じ
  - **サーバーの `/mcp`**（HTTP、`MCP_ENABLED=true` のときだけ）：手元に何も入れずに、URL と API トークンでつなぐ
    ```sh
    claude mcp add --transport http brikrs --scope user https://wiki.example.org/mcp --header "Authorization: Bearer brk_..."
    ```
    - `--scope user` は、自分だけ・どのフォルダからでも使える登録（省略すると `local`：登録したフォルダだけ）。下の stdio 版も同じ。**`--scope project` は使わない**（リポジトリの `.mcp.json` にトークンが書かれ、コミットすると漏れる）
    - 中では `/api/v1/` を同じプロセスの中で呼ぶので、見える範囲・回数制限・ログは `/api/v1/` と同じ。セッションを持たず（サーバーのメモリに何も残さない）、JSON で返す（SSE を使わない）
    - Host が `PUBLIC_URL` のホストの要求だけを受け付ける（未設定なら localhost だけ）。`Origin` が付いていれば、`PUBLIC_URL` と `MCP_ALLOWED_ORIGINS`（カンマ区切り）に無いものは 403（ブラウザからの DNS リバインディング対策）。Cookie が付いていれば 400、トークンが無い・使えなければ 401。無効のときは 404
    - **claude.ai・Gemini のコネクタ**（OAuth。`PUBLIC_URL` も要る）：BrikRS が OAuth の認可サーバーになる。クライアントは管理画面の「OAuth」で事前に登録する（動的登録は無い）
      - つなぎ方は下の「[claude.ai・Gemini からつなぐ](#claudeaigemini-からつなぐ)」
      - 発行するトークンは「アカウント」（API 専用ユーザーなら管理画面の「ユーザー」）のトークンの一覧に「OAuth：<クライアント名>」として出て、そこで失効させられる。アクセストークンは1時間、リフレッシュトークンは90日（使うたびに延びる）
      - 認可コード＋PKCE（S256 だけ）。コードは5分・1回だけで、使い回されたら1回目で出したトークンを失効させる。戻り先の URI は完全一致で比べ、一致しなければ戻り先へは送らない。クライアントを無効にすると、そのクライアントのトークンはすべて失効する。クライアントの権限を狭めると、発行済みのトークンも狭まる
      - ページの内容は Anthropic・Google のサーバーを通ってやり取りされる。自動投稿には、見せてよい範囲だけが見える API 専用ユーザーを使うのがよい
      - 手元で試すときは、Claude Code の `claude mcp add --transport http brikrs-dev http://localhost:5173/mcp --client-id <ID> --client-secret --callback-port 33418`（戻り先は `http://localhost:33418/callback`。開発時は `PUBLIC_URL=http://localhost:5173` で、Vite が /mcp・/.well-known・/oauth/token を中継する）
  - **手元の stdio のプログラム**（`brikrs-mcp`）：手元の PC で動く小さなプログラムで、上の API トークンで `/api/v1/` を呼ぶだけ（サーバーの `/mcp` を有効にしなくてよい）
    ```sh
    # 入れる（Rust が要る。版はサーバーと揃える）
    cargo install --locked --git https://github.com/marochat/BrikRS --tag v0.22.1 brikrs-mcp
    # Claude Code に登録する（--scope は上と同じ）
    claude mcp add brikrs --scope user -e BRIKRS_URL=https://wiki.example.org -e BRIKRS_TOKEN=brk_... -- brikrs-mcp
    ```
    - BRIKRS_URL は https だけ（http は localhost だけ。トークンを平文で流さないため）。転送（リダイレクト）には従わない。起動時に `/api/v1/me` でトークンを確かめ、使えなければ理由を出して終わる
  - Claude デスクトップは `claude_desktop_config.json` の `mcpServers` に `{"brikrs": {"command": "<brikrs-mcp の場所>", "env": {"BRIKRS_URL": "...", "BRIKRS_TOKEN": "brk_..."}}}` を足す
  - 道具：読み取りは `search_pages`・`get_page`・`list_pages`（木の形。タイムラインの投稿は件数だけ、`include_posts` で全部）・`get_thread`・`recent_changes`。書き込みは `create_page`・`reply`・`move_page`・`trash_page` で、**書き込みトークンのときだけ出る**（読み取りトークンなら AI は書き込めない。投稿だけのトークンなら `create_page`・`reply` だけが出る）。既存ページの上書きは、Markdown で表せないものが消えるので道具にしていない
  - `trash_page` は、消すページのタイトルも渡す決まりで、今のタイトルと違えば何もしない（id の取り違え防止）。説明文で「1ページずつ利用者に確認してから」と指示している。消したものは画面のゴミ箱から戻せる
- **定期的な掃除**（6時間ごと。`brikrs maintenance` で手動実行も可）：古いゴミ箱のページ、上限を超えた履歴、どのページ・履歴・スニペットからも使われていない画像（アップロードから24時間以上経ったもの）、期限切れのセッション。日数と件数は `TRASH_RETENTION_DAYS` / `REVISION_KEEP` で変更でき、0 で無効

## claude.ai・Gemini からつなぐ

claude.ai・Gemini のカスタムコネクタから、BrikRS の `/mcp` を OAuth でつなぐ手順（2026-12-06 に両方で接続・投稿を確認）。例の URL は `https://wiki.example.org` を自分の `PUBLIC_URL` に読み替える。

**前提**：サーバーに `MCP_ENABLED=true` と `PUBLIC_URL`（https）を設定してある。起動ログに「OAuth：有効（issuer …）」と出ていれば OK。自動投稿に使うなら、管理画面の「ユーザー」で API 専用ユーザー（例：`claude`・`gemini`）を作っておくとよい（見せてよい範囲だけが見え、投稿者もそのユーザーになる）。

### claude.ai

1. **BrikRS でクライアントを作る**：管理画面の「OAuth」→「クライアントを追加」
   - 名前：`claude.ai`（トークンの一覧に「OAuth：claude.ai」と出る）
   - 戻り先の URI：`https://claude.ai/api/mcp/auth_callback`
   - 許す最大の権限：自動投稿なら「投稿だけ」
   - 「追加」で出る Client ID と Client secret を控える（**secret はこの1回しか表示されない**）
2. **claude.ai にコネクタを足す**：「設定」→「コネクタ」→「カスタムコネクタを追加」
   - URL：`https://wiki.example.org/mcp`（末尾の `/mcp` まで）
   - 「詳細設定」の OAuth Client ID・OAuth Client Secret に、1 の値を入れる
3. 「連携（接続）」を押すと、BrikRS の同意画面が開く（下の「同意画面」へ）

### Gemini

戻り先の URI が Google アカウントごとに違うので、**Gemini で URI を写す → BrikRS でクライアントを作る → Gemini に ID と secret を入れる**の順になる。

1. **Gemini で戻り先の URI を写す**：「設定」→「コネクタ」→「+ Custom」
   - URL：`https://wiki.example.org/mcp`
   - 「Additional settings」→「Show more」の「Copy redirect URI」で写す（`https://oauth-redirect.googleusercontent.com/r/…` の形）。この画面は開いたままにしておく
2. **BrikRS でクライアントを作る**：別のタブで管理画面の「OAuth」→「クライアントを追加」
   - 名前：`Gemini`、戻り先の URI：1 で写したもの、許す最大の権限：自動投稿なら「投稿だけ」
   - claude.ai 用とは別に作る（片方だけ無効にできる。トークンの一覧でどちら経由か分かる）
3. **Gemini に戻って** Client ID・Client secret を入れて保存し、接続する → BrikRS の同意画面が開く

### 同意画面（共通）

- ログインしていなければ、ログインすると同じ画面に戻る
- **誰として許可するか**：自分か、管理者なら API 専用ユーザー（自動投稿にはこちらを勧める）
- **権限**：クライアントの最大まで選べる。「投稿だけ」は読み取りと、新しいページ・投稿の作成と返信だけ（上書き・移動・ゴミ箱はできない）
- **現在のパスワード**（操作している人のもの）を入れて「許可」→ claude.ai・Gemini に戻って接続済みになる
- 自分で始めていない「接続の許可」の画面が出たら、許可しない

### つないだあと

- チャットで「BrikRS で〇〇を検索して」「ミニブログに〇〇と投稿して」のように頼む。投稿者は同意画面で選んだユーザーになる
- 発行したトークンは「アカウント」（API 専用ユーザーなら管理画面の「ユーザー」→ そのユーザーの「トークン」）に「OAuth：<クライアント名>」として出る。**接続を切るときはここで失効させる**（コネクタ側で外しただけでは、BrikRS のトークンは90日まで残る）。つなぎ直すと新しい行ができるので、古い行は失効させてよい
- クライアントを「無効にする」と、そのクライアントのトークンはすべて失効する（claude.ai・Gemini 全体を止めたいとき）
- ページの内容は Anthropic・Google のサーバーを通ってやり取りされる

### うまくいかないとき

- **「戻り先が一致しません」**：登録した戻り先の URI と、送られてきたものが一字一句違う。同意画面の URL の `redirect_uri=` の値（URL エンコードを戻したもの）を、クライアントの戻り先に足す（1行に1つ）
- **コネクタ側で認証に失敗する**：Client ID・secret の写し間違い。secret が分からなくなったら、クライアントを作り直す
- **「このクライアントは登録されていないか、無効です」**：管理画面でクライアントが「無効」になっていないか
- どこで止まったかは、サーバーのログ（`docker logs <コンテナ>`）の `oauth:` の行で分かる（クライアントの作成 → `authorized` → `token issued` → `api: page created` の順に出る。1時間ごとに `token refreshed`、トークンの発行・リフレッシュの失敗は `token request failed` と理由）

## 設計メモ

- **配色は Bootstrap の変数に集約**：`frontend/src/styles/theme.scss` で Bootstrap の色を決め、アプリ側の CSS（`--bg`、`--text` など）はそれを参照する。ライト / ダークは `<html data-bs-theme>` で切り替え、値は `src/theme.ts` が決める（選んだ設定は localStorage とアカウントに保存）。描画前の色は `public/theme-init.js` が決めるので、読み込み直しても一瞬違う色が見えることはない。テーマを増やすときは `[data-bs-theme='名前']` で変数を上書きする
- **アイコンはサイトごとに差し替えられる**：同梱しているのは汎用の BrikRS アイコン（`frontend/scripts/default-icon.py` で描いたもの）。`BRANDING_DIR`（コンテナでは `/data/branding`）に favicon.ico・icon-192.png・icon-512.png・apple-touch-icon.png・manifest.webmanifest を同じ名前で置くと、そちらを優先する（置いたものだけが置き換わる）。一式は `python frontend/scripts/make-icons.py <正方形の元画像> <出力先>` で作れる（不透明な画像なら背景を自動で透明にする）。ナビバーのロゴと、本文に画像の無いページの共有カード（OGP）も同じアイコンを使う
- **サイトのタイトルは管理画面で**：ロゴ・タブ・フィード・共有カード（OGP）のサイト名は `site_settings` 表に保存し、起動時に読んでメモリに持つ（HTML を返すたびに DB を引かない）。index.html の `<title>` はサーバーが差し替える。管理画面で一度も保存していなければ環境変数 `SITE_NAME`（無ければ BrikRS）を使う

- **検索を LIKE にした理由**：MariaDB の FULLTEXT は日本語の分かち書きができない（ngram パーサーは MySQL 専用、Mroonga は追加のプラグインが必要）。保存時に本文からプレーンテキストを抜き出して `pages.search_text` に入れ、`LIKE` で検索する。`%` `_` `\` はエスケープし、`ESCAPE '\'` を付ける（SQLite には既定のエスケープ文字が無い）。個人・身内用の規模（数千ページ程度）なら十分速い
- **ページの削除**：InnoDB の `ON DELETE CASCADE` は入れ子15段までしか辿らないので、完全削除のときは子孫を自前で集めて深い方から消す
- **履歴を残すのは保存後の状態**：版を復元すると、その操作も新しい版として残る（直前の編集が上書きされないよう、復元時は必ず新しい版にする）
- **衝突検知は版番号で行う**：`pages.version` を保存のたびに1つ増やす。クライアントは元にした版を `base_version` で送り、違えば 409 と最新のページを返す。確認と加算の間に他の保存が割り込まないよう、行ロック（`SELECT ... FOR UPDATE`）を取る（SQLite には行ロックが無いので、接続を1本にして書き込みを1つずつにしている。下の「SQLite」）。クライアントは保存を1つずつ順に送る（並行して送ると自分の保存同士が衝突する）
- **バックリンクはリンク表で持つ**：保存時に本文から `pageLink` と `/p/<id>` へのリンクを抜き出して `page_links` を作り直す。リンク先は削除済みでも行を残す（復元すればまた出る）
- **未使用の画像の判定**：ゴミ箱を含む全ページ・全履歴・全スニペットの本文から `/uploads/<保存名>` を集め、どこにも出てこない画像を消す。履歴の上限で古い版が消えれば、その版だけが使っていた画像も消える
- **buildx でビルドしたイメージはクラシックビルドのイメージとレイヤーを共有しない**：`docker buildx build --platform ...`（`push-host-image.sh`）はベースイメージ（distroless など）のレイヤーを再パッケージするため、同じ内容でも `docker build`（`push-image.sh`）で作った過去イメージとは digest が変わり、サーバー上で重複排除されない。動作への影響は無いが、ベースレイヤー分（数十MB程度）だけディスク使用量が余分に増える。以後 buildx 側に統一すれば、buildx どうしでは重複排除される

- **MariaDB と SQLite の両方に対応**（0.32.0）：1つの実行ファイル・イメージで、`DATABASE_URL` が `sqlite:` で始まれば SQLite を使う
  - **マイグレーション**：MariaDB は今までの積み重ね（`Migrator`）、SQLite は 0.31 時点のスキーマを一度に作るベースライン（`SqliteMigrator`、`m20261211_000001_sqlite_baseline`）から始める。MariaDB の古いマイグレーションには、SQLite で動かない書き方（1つの `alter_table` に複数の操作、既存の表への外部キーの追加）があるため。**これから足すマイグレーションは両方の Migrator に入れ、両方で動く書き方にする**：`alter_table` 1回につき操作は1つ、外部キーは `create_table` の中で作る、生の SQL は避ける。足したら `tests/schema_parity.rs` で両方のスキーマを比べる
  - **接続は1本**：SQLite の普通のトランザクションは、読んでから書くときに他の書き込みとぶつかると、待たずに失敗する（busy_timeout も効かない）。`SELECT ... FOR UPDATE` も無い。接続を1本にして、書き込みを1つずつにする。トランザクションの中で `txn` でなく `state.db` を使うと、接続が空かずに止まるので注意（結合テストを SQLite で流すと見つかる）。設定は WAL・synchronous=NORMAL・busy_timeout 5秒・外部キー有効
  - **大文字・小文字**：MariaDB の照合順序（`_ci`）では `Admin` と `admin` は同じ値。SQLite ではユーザー名・グループ名の列を `COLLATE NOCASE` にして合わせている（ASCII の範囲）
  - **検索の当たり方は少し違う**：MariaDB の `utf8mb4_unicode_ci` は「は」と「ば」・全角と半角を同じ文字として当てるが、SQLite の LIKE が同じに扱うのは ASCII の大文字・小文字だけ
  - **日時**：SQLite は日時を文字列で持ち、文字列として比べる。生の SQL で日時を渡すときは、列と同じ `DateTime<Utc>` で渡す（`NaiveDateTime` だと書式が違って比べられない）。日付で区切る式は DB ごとに書き分ける（`api/monitor.rs` の `local_date`）
  - **文字数の上限**：SQLite は `varchar(64)` などの長さを見ない。入力の長さはサーバーで確かめる（MariaDB でも、長すぎる値は保存のときのエラーになるだけ）
  - **バックアップ**：動いている最中の DB ファイル（WAL）をそのままコピーすると、書きかけの状態を取りうる。`brikrs backup <出力先>`（`VACUUM INTO`）で1つのファイルに書き出す
  - **DB の移し替え**（`brikrs db copy`、`dbcopy.rs`）：エンティティで表ごとに読み、id を保ったまま1つのトランザクションで入れる。ページは親の id が子より大きいことがある（移動したとき）ので、写すあいだは外部キーの検査を止める（MariaDB は `FOREIGN_KEY_CHECKS = 0`、SQLite は `defer_foreign_keys` で commit のときに検査）。自動で振る番号の続き（`AUTO_INCREMENT`・`sqlite_sequence`）も写す。SQLite から MariaDB へ写すと、日時の秒より細かい部分は落ちる（MariaDB の `DATETIME` は秒まで）
- **タイムラインは「子ページ = 投稿」**：投稿用の別のデータは作らない。検索・履歴・ゴミ箱・リンク・画像がそのまま使える。表示形式は `pages.layout`（page / timeline）
- **公開範囲の判定**（`backend/src/access.rs`）：見ている人（`Viewer`：ゲスト／ユーザー・管理者か・所属グループ）ごとに、自分か祖先のどれかが見られなければ非公開。下書き（`is_draft`）と公開範囲（`pages.visibility`、`page_groups`）は別の列で持つ。読み取りの API・フィード・OGP はすべて同じ関数（`hidden_for`）で絞り込む
  - 書き込みの API（更新・設定・移動・ゴミ箱・履歴・子ページの作成）も、見えないページは 404。ログインしていても、見えないページは編集できない
  - 祖先で範囲を限ったページを別の親へ移すと見える人が増えることがあるので、親を変えられるのはそのページを作った人と管理者だけ。見えないページ（他の人の下書きなど）を子孫に含むページは、ゴミ箱へ移せない・完全に削除できない（管理者は除く）
  - 公開範囲を限ったページの画像は、URL を知っていれば見られる（保存名は推測できないランダム。下書きと同じ）
- **ロック**（`pages.is_locked`）：見られる人は編集もできる、という今までの決まりの例外。編集の判定は `ensure_editable`（本文の更新・設定・版の復元）、移動・ゴミ箱の判定は `ensure_unlocked`（`move_to`・`trash_page` の中なので API と CLI の両方に効く）。ロックしたページはゴミ箱に入らないので、ゴミ箱の復元・完全な削除では見ない
- **埋め込みの登録表**（`backend/crates/brikrs-core/src/embed.rs` の `EMBEDS`）：埋め込みの種類ごとに、保存時に検査する値（props のキーと検査関数）、CSP の `frame-src` に足す宛先、URL だけの段落から作るブロック（Markdown の取り込み）、Markdown への書き出し、検索用テキストを1か所に持つ。sanitize・plaintext・markdown とサーバーの CSP はこの表を引く。Gist・Web ブックマークの取得（GitHub API・OGP）はサーバー側（`backend/src/api`）に残し、表には値の扱いだけを置く
  - 編集画面のダイアログ（YouTube・Google マップ・X）の入力の読み取りは、表の `from_input` を wasm から呼ぶ（サーバーと同じ実装）。iframe の URL（`frame_url`）は、閲覧画面では TS（`youtube.ts` などの `embedUrl`）が組み立てる（閲覧者に wasm を配らないため）。両方が同じ答えになることと、iframe の URL が `frame-src` に入っていることを、`testdata/urls.json` の例でテストする（`cargo test` と `npm test`）
  - 埋め込みを足すときは、`EMBEDS` に1行（と URL の解析・値の検査の関数）、例を `testdata/urls.json` に、フロントエンドのブロック定義（`frontend/src/components/Editor.tsx`・`BlockView.tsx`）と、iframe で出すなら `src/urls.test.ts` の組み立ての対応を足す。props のキーと種類の名前は、すべての埋め込みで重ならないようにする（テストで確かめている）
  - リンク・画像の URL の検査は、保存時のサーバー（`sanitize.rs` の `is_safe_url`）と閲覧画面（`frontend/src/safeUrl.ts`）の2か所にある。同じ例でテストして、答えを揃えている

## セキュリティ

- パスワード：argon2id。存在しないユーザーでもダミーの検証を行い、応答時間でユーザーの有無が分からないようにする
- セッション：256bit のランダムなトークンを HttpOnly / SameSite=Lax の Cookie に入れ、DB には SHA-256 だけを保存。有効期限は14日
- CSRF：変更系のリクエストには `X-CSRF-Token` ヘッダーが必須
- API トークン（`/api/v1/` だけ）：`brk_` ＋ 256bit のランダム値。DB には SHA-256 だけを保存。作るときに現在のパスワードを求める（Cookie を盗まれても長く使えるトークンを作られないように）。Cookie では `/api/v1/` を使えず、トークンでは Cookie の API（管理画面を含む）を使えない。失効・期限切れ・存在しないトークンは区別せずに 401。パスワードを変えてもトークンは失効しない（スクリプトを止めないため。GitHub などの個人用トークンと同じ扱い）ので、心当たりの無いトークンは「アカウント」の一覧から失効させる（管理者は管理画面から全員のものを失効させられる）。API 専用ユーザーは password_hash が空で、ログインはどのパスワードでも通らない（応答時間は普通のユーザーの失敗と同じ）
- ログイン失敗の回数制限：IP 単位とユーザー名単位で、それぞれ15分に10回まで（2段階認証のコードの失敗も数える）
- 2段階認証（TOTP, RFC 6238）：HMAC-SHA1・6桁・30秒、時計のずれは前後30秒まで許容。同じ区間のコードは一度しか通らない（最後に使った区間を記録）。パスワードが通った後のコード待ちは5分・5回まで。リカバリーコードは SHA-256 だけを保存し、条件付きの UPDATE で消費するので同時に二重使用できない。有効にするときは現在のパスワードも求め、他の端末のセッションを無効にする。秘密鍵は DB に平文で入る（パスワードハッシュと同じく DB のバックアップの扱いに注意）
- XSS：本文は BlockNote の JSON として保存し、表示は BlockNote か自前の `BlockView`（React の要素として組み立てる）が行う（生の HTML は解釈しない）。保存時に `href` / `url` / `src` を検査し、`http(s)`・`mailto`・相対パス以外は空にする。`BlockView` も表示時に同じ検査をし、色は決まった色名のクラスにだけ変換する
- アップロード：形式は拡張子ではなくファイル先頭のバイト列で判定する。SVG は拒否。保存名はランダム（128bit）で、置き場所は静的ファイルとは別のディレクトリ。`nosniff` を付けて配信する
- SSRF（Web ブックマーク・Gist・X の投稿の取得）：http(s) の 80・443 番だけ。名前解決した IP がすべてグローバルなアドレスであることを確かめ、リダイレクトの行き先ごとに同じ検査をする。システムのプロキシは使わない。さらに、このサーバー自身のグローバル IP（`OGP_DENY_IPS`、未設定なら `PUBLIC_URL` のホスト）にも接続しない。コンテナから自分のグローバル IP へつなぐと、リバースプロキシには Docker の内部 IP からの接続として届くため、プロキシに「内部 IP なら許可」の設定があるとそこを覗けてしまう。`PUBLIC_URL` が CDN の後ろにあるときは、`OGP_DENY_IPS` にサーバーの IP を直接書く（CDN の IP を拒否すると、同じ CDN の他のサイトが取れなくなる）
- ヘッダー：CSP（`script-src 'self' 'wasm-unsafe-eval'`。`'wasm-unsafe-eval'` は編集画面の wasm のためで、JS の `eval` は許さない。iframe は `frame-src` で youtube-nocookie.com・www.google.com・platform.twitter.com だけ）、`X-Frame-Options: DENY` など
- コンテナ：distroless・nonroot で動かし、シェルは入れない。ヘルスチェックは `brikrs healthcheck` で行う

## バージョンとリリース

バージョンはシステム全体で1つ。`backend/Cargo.toml` が正本で、`frontend/package.json` も同じ番号にする（食い違うとフロントのビルドが止まる）。変更点は [CHANGELOG.md](CHANGELOG.md)。

- 確認：`brikrs --version`、起動時のログ、「アカウント」画面（ログイン中のみ。画面とサーバーの版が違えば再読み込みを促す）
- 番号（0.x 系）：機能追加・DB のマイグレーションを含む → `0.x.0`、不具合の修正だけ → `0.x.y`

リリースの手順：

```bash
scripts/bump-version.sh 0.2.0          # Cargo.toml / Cargo.lock / package.json / package-lock.json を更新
# CHANGELOG.md に 0.2.0 の変更点を書く
git commit -am "BrikRS 0.2.0" && git tag -a v0.2.0 -m "BrikRS 0.2.0"
deploy/push-image.sh myserver          # brikrs:0.2.0 と brikrs:latest を作ってサーバー（ssh 先）へ転送
```

前の版に戻すときはサーバーで `BRIKRS_TAG=0.1.0 docker compose up -d`（DB のマイグレーションを含む版をまたぐときは DB のバックアップも戻す）。

## サーバーへのデプロイ

リバースプロキシ（nginx など）と既存の MariaDB があるサーバーに、イメージだけを持ち込む形（サーバー上ではビルドしない）。

1. 開発機で `deploy/push-image.sh <ssh 先>` を実行（`brikrs:<バージョン>` と `brikrs:latest` を作り、`docker save | ssh <ssh 先> docker load` で転送）。開発機が amd64 でない場合（Apple Silicon の Mac など）は `deploy/push-host-image.sh <ssh 先>` を使う（buildx で `linux/amd64` を明示してビルドする。ローカルのタグは `brikrs-amd64:<バージョン>` にして、ローカル確認用の `brikrs:latest`（ネイティブ architecture）と区別する）
2. サーバーに [deploy/compose.example.yml](deploy/compose.example.yml) を `compose.yml` として置き、`.env` に `DATABASE_URL` を書く
3. MariaDB に `brikrs` データベースとユーザーを作る（文字コードは utf8mb4）。DB のバックアップの対象にも加える
4. リバースプロキシで公開するドメインを BrikRS（コンテナの 8080 番）へ中継し、HTTPS の証明書を用意する
5. `docker compose up -d` → `docker compose exec -it brikrs_app /app/brikrs create-user admin --admin --name 管理者`
6. アップロード画像の置き場所（`./data`）は DB とは別にバックアップする

## SQLite で動かす（コンテナ1つだけ）

MariaDB を用意せず、BrikRS のコンテナ1つだけで動かす形。DB のファイルをアップロード画像と同じ `./data` に置く（ひな形：[deploy/compose.sqlite.example.yml](deploy/compose.sqlite.example.yml)）。

1. サーバーに `compose.sqlite.example.yml` を `compose.yml` として置く。`DATABASE_URL=sqlite:///data/brikrs.db?mode=rwc`（`mode=rwc` で、無ければ作る）
2. `mkdir data && sudo chown -R 65532:65532 data`（コンテナの実行ユーザーが DB のファイルを作れるように）
3. `docker compose up -d` → `docker compose exec -it brikrs_app /app/brikrs create-user admin --admin --name 管理者`

- **バックアップ**：`docker compose exec brikrs_app /app/brikrs backup /data/backup-20261211.db`（動いている最中でよい。出力先がすでにあれば断る）。書き出したファイルと `./data/uploads`・`./data/branding` を取っておく。`./data/brikrs.db` をそのままコピーするのは、止めているときだけにする
- **戻す**：`docker compose down` → `./data/brikrs.db` をバックアップのファイルで置き換え、`./data/brikrs.db-wal`・`./data/brikrs.db-shm` があれば消す → `docker compose up -d`
- 同時に書き込む人が多いと待ちが出る（書き込みは1つずつ）。個人・身内用の規模を想定している
- 検索の当たり方が MariaDB と少し違う（設計メモの「MariaDB と SQLite の両方に対応」）

**MariaDB から SQLite へ移す**（逆も同じ）：`brikrs db copy` で、DB の中身を id を保ったまま写す。写し先は空の DB でなければ断る。画像は `/data` のまま使える

```bash
docker compose stop brikrs_app                     # 写すあいだは書き込みを止める
docker compose run --rm brikrs_app db copy --to 'sqlite:///data/brikrs.db?mode=rwc'   # --from を省くと DATABASE_URL（今の MariaDB）
# compose.yml の DATABASE_URL を sqlite:///data/brikrs.db?mode=rwc に変えてから
docker compose up -d
```

- 写したあと、表ごとの行数を写し元と比べる（合わなければエラー）。自動で振る番号の続きも写し元に合わせる（削除したページの id を使い回さない）
- 写し元はこの版のマイグレーションが当たっていること（古ければ先に `brikrs migrate`）。写し元には書き込まない
- ログインのセッションもそのまま写るので、ログインし直す必要はない

## 複数の BrikRS を動かす

テーマごとの wiki、掲示板専用のサイトなど、BrikRS をホスト名を分けていくつも動かせる。同じイメージのまま、インスタンスごとに **データベース・`PUBLIC_URL`・`./data`** を分ける（ひな形：[deploy/compose.multi.example.yml](deploy/compose.multi.example.yml)）。

1. MariaDB に、インスタンスごとのデータベースとユーザーを作る（例：`brikrs_wiki`・`brikrs_bbs`）。`.env.wiki`・`.env.bbs` にそれぞれの `DATABASE_URL` を書く
2. リバースプロキシで、ホスト名ごとにそれぞれのコンテナの 8080 番へ中継する
3. `docker compose up -d` のあと、インスタンスごとに管理者を作る（`docker compose exec -it brikrs_bbs /app/brikrs create-user admin --admin --name 管理者`）
4. 掲示板専用にするなら、そのインスタンスの管理画面の「サイト」で「サイトの形」を「掲示板」にする

- 1つのインスタンスで約 128MB のメモリを使う
- ログインの Cookie はホスト名ごとなので、同じブラウザで両方にログインしても混ざらない
- バックアップは、インスタンスごとのデータベースと `./data` の両方

**管理者をまとめる（親の管理者でログイン）**：1つの BrikRS（親）の管理者が、ほかの BrikRS（子）にも管理者としてログインできる。子のログイン画面に「<親のホスト名> の管理者でログイン」のボタンが出て、親でログインしていればそのまま子に入れる（パスワードは親のものだけ）。

1. 親：OAuth を使えるようにする（`/mcp` を使っているならそのまま。使わないなら `OAUTH_ENABLED=true`）
2. 親：管理画面の「OAuth」で子をクライアントとして登録する。権限は「本人の確認だけ」、「信頼済み」にチェック、戻り先は `https://<子のホスト名>/auth/parent/callback`。表示される client_id と secret を控える
3. 子：次の環境変数を設定して起動し直す（`PUBLIC_URL` も要る）

| 環境変数 | 内容 |
|---|---|
| `PARENT_URL` | 親の URL（`https://wiki.example.org`。http は localhost だけ） |
| `PARENT_CLIENT_ID` | 2 の client_id |
| `PARENT_CLIENT_SECRET` | 2 の secret（`.env` に書く） |
| `PARENT_CHECK_SECS` | 親に「まだ管理者か」を確かめる間隔（秒、既定 900） |

- 子には、親のユーザー名で管理者のユーザーができる（同じ名前のユーザーが子にもういれば `<名前>-parent`）。表示名・アイコンは親のものを写し、ログインのたびと定期的な確認のときに更新する。子では表示名・アイコン・パスワード・2段階認証を変えられない（親で変える）。子のパスワードを持たないので、子で API トークンを作ったり、MCP などの接続を許可したりはできない（それは子のユーザーで行う）
- 親で管理者でなくなった・削除された・親の「トークン」で失効させたときは、次の確認（既定15分以内）で子でも管理者でなくなり、ログアウトされる。親に24時間つながらなければ、そのあいだもログアウトされる（管理者の印はそのまま、親に戻れば次のログインで入れる）
- 子の管理画面の「ユーザー」には「親」の印が付く。子の管理者は削除だけできる（次に親の管理者でログインすれば、また作られる。止めたいなら親でクライアントを無効にする）
- 親の管理者が乗っ取られると、すべての子の管理者も乗っ取られるので、親の管理者には2段階認証を勧める
- 子は子だけの管理者を持ってもよい（親が止まっているときも、子だけの管理者で管理できる）。親の普通のユーザーは子に入れない（子のユーザーは子で作る。子の管理画面で作るか、子でサインアップ（承認制）を有効にする）

## 実測（2026-10-25、ローカル WSL2）

| 項目 | 値 |
|---|---|
| イメージサイズ | 約64MB |
| コンテナのメモリ使用量（`docker stats`） | 約5.4MiB（E2E テストの実行直後） |
| リリースビルドの RSS | 約12MB（ピーク約29MB。ログイン時の argon2 の計算で一時的に増える） |
| フロントの JS（閲覧者が読む分） | 約270KB（gzip 約83KB）。BlockNote を分けた後（2026-10-25）。分ける前は約1.2MB（gzip 約370KB） |
| フロントの CSS（閲覧者が読む分） | 約205KB（gzip 約30KB）。Bootstrap を含む |
| フロントの JS（編集者が追加で読む Editor） | 約990KB（gzip 約300KB） |
| 編集画面の wasm（brikrs-core、編集者だけが読む） | 約297KB（gzip 約128KB）。2026-12-05、Mac。イメージは約0.3MB 増える。0.24 でアイコンの JPEG 化を足して約346KB、Markdown の変換（pulldown-cmark）を足して約585KB（gzip 約242KB）（2026-12-06） |

## ディレクトリ

```
Dockerfile, compose.yml      本番と同じ形でのローカル実行
compose.dev.yml              開発用 MariaDB
deploy/                      サーバー用 compose のひな形、イメージ転送スクリプト
backend/src/
  main.rs                    CLI（serve / migrate / maintenance / seed / create-user / reset-totp / page / backup / db copy / security / healthcheck）、ルーター
  dbcopy.rs                  brikrs db copy（DB の中身を MariaDB ⇔ SQLite で写す）
  cli.rs                     brikrs page（投稿・読み出し）
  pagemd.rs                  ページと Markdown の受け渡し（CLI と /api/v1/ で共用）
  apitoken.rs                API トークンでの認証（/api/v1/ だけ）
  access.rs                  公開範囲（誰がどのページを見られるか）の判定
  auth.rs                    パスワード、セッション、CSRF、回数制限
  totp.rs                    2段階認証のコード計算、QR コード、リカバリーコード
  maintenance.rs             定期的な掃除
  seed.rs                    初期データ（サンプルページ）。画像は backend/seed/
  public.rs                  Atom フィードと、OGP を差し込んだ HTML
  entity/, migration/        SeaORM のエンティティとマイグレーション
  api/                       pages/（作成・編集、設定、タイムライン、移動など）, revisions, trash, search, uploads, session, users,
                             tokens（トークンの作成・失効）, v1（トークンで使う API）
backend/crates/brikrs-core/  DB にもサーバーにも依存しない処理（サーバーとブラウザの wasm で共有する予定）
  sanitize.rs, plaintext.rs  ブロック JSON の URL 検査、検索用テキストの抽出
  refs.rs, markdown.rs       本文からの参照（ページリンク・画像）の抽出、Markdown ⇔ ブロック JSON の変換
  embed.rs                   埋め込みの登録表（値の検査・frame-src・Markdown・検索用テキスト・ダイアログの入力・iframe の URL）
  （testdata/urls.json）     URL の判定の例（cargo test と frontend の npm test が読む）
  youtube.rs, gmaps.rs, tweet.rs  埋め込みの URL の解析と値の検査
backend/crates/brikrs-core-wasm/  brikrs-core を編集画面から呼ぶための wasm の薄いラッパー（wasm-bindgen）
backend/crates/brikrs-mcp/   MCP の道具の定義（lib。サーバーの /mcp と共用）と、手元の PC で動かす stdio のサーバー（bin）。API トークンで /api/v1/ を呼ぶ（rmcp）
backend/tests/               閲覧権限・API トークンの結合テスト（MariaDB 版と SQLite 版）、MariaDB と SQLite のスキーマの比較、db copy
frontend/src/
  api.ts, router.ts, App.tsx
  coreWasm.ts                wasm（brikrs-core）の読み込み（useCore）。wasm/ は npm run wasm で作る（Git 管理外）
  safeUrl.ts, urls.test.ts   閲覧画面の URL の検査と、サーバーと同じ答えになるかのテスト（vitest）
  components/                Sidebar, PageView, Editor（遅延読み込み）, BlockView（閲覧用の描画）, PageLink, SearchDialog, HistoryDialog, TrashPage, ...
```

## 今後の候補

- 衝突したときの差分表示・自動マージ（今は「上書き」か「捨てる」の二択）
- 閲覧画面のさらなる軽量化：最初の描画をサーバー側で行う（SEO、JS なしでの閲覧）
- データベースページの複数ビュー（保存された絞り込み・並び替え）、選択肢列の複数選択

## ライセンス

[Apache License 2.0](LICENSE)。画面に組み込んでいる BlockNote（MPL-2.0）などの表記は [NOTICE](NOTICE) を参照。
