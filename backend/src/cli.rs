//! `brikrs page ...`：サーバー上（SSH 越し）からページを投稿・読み出すコマンド。
//!
//! DB に直接つなぐので認証はしない（`create-user` などと同じく、コンテナで実行できる人は管理者とみなす）。
//! Claude Code などからの自動投稿を想定し、本文は Markdown で受け渡す。

use std::{
    collections::HashMap,
    io::{ErrorKind, Read, Write},
};

use anyhow::{Context, bail};
use sea_orm::{DatabaseConnection, EntityTrait, QueryFilter, ColumnTrait, QueryOrder};
use serde_json::{Value, json};

use crate::{
    access,
    api::{self, pages},
    entity::page,
    markdown, pagemd,
};

pub const USAGE: &str = "\
使い方:
  brikrs page list [--json]                     ページの一覧（ツリー順。ゴミ箱は除く、下書き・公開範囲を限ったページも含む）
  brikrs page get <id> [--json]                 ページを Markdown で表示（--json は BlockNote のデータのまま）
  brikrs page export [--json]                   全ページを JSON の配列で出力（本文は Markdown。--json は BlockNote のまま）
  brikrs page thread <id>                       タイムラインの投稿・返信を含むスレッド全体を Markdown で表示
  brikrs page post --user <username> [--parent <id> | --reply-to <id>] [--title <タイトル>] [--icon <絵文字>] [--draft]
                   [--members | --group <グループ名>...] [--publish-at <日時>]
                                                標準入力の Markdown でページを作る。--title が無く、
                                                先頭が「# 見出し」ならそれをタイトルにする。
                                                --reply-to はタイムラインの投稿・返信への返信（その子ページとして作る。
                                                投稿・返信でない id はエラー）
                                                --members はログインしている人だけ、--group はそのグループの人
                                                （と管理者）だけに公開する（--group は複数指定できる）
                                                --publish-at はタイムラインへの予約投稿（RFC 3339 の日時。
                                                それまでは下書き）
  brikrs page move <id> --parent <id|root>      ページを別の親の下（末尾）へ移す。投稿を返信に付け替えるときなど
  brikrs page trash <id> --user <username>      ページを子ページ（返信）ごとゴミ箱へ移す（Web のゴミ箱から復元できる）";

pub async fn page(db: &DatabaseConnection, args: &[String]) -> anyhow::Result<()> {
    let json = args.iter().any(|a| a == "--json");
    match args.first().map(String::as_str) {
        Some("list") => list(db, json).await,
        Some("get") => {
            let id = args.get(1).and_then(|s| s.parse().ok()).context(USAGE)?;
            get(db, id, json).await
        }
        Some("export") => export(db, json).await,
        Some("thread") => {
            let id = args.get(1).and_then(|s| s.parse().ok()).context(USAGE)?;
            thread(db, id).await
        }
        Some("post") => post(db, &args[1..]).await,
        Some("move") => move_page(db, &args[1..]).await,
        Some("trash") => trash(db, &args[1..]).await,
        _ => {
            eprintln!("{USAGE}");
            bail!("不明なコマンドです")
        }
    }
}

/// 標準出力に書く。`| head` などでパイプが先に閉じられても異常終了にしない
fn emit(s: &str) -> anyhow::Result<()> {
    match std::io::stdout().lock().write_all(s.as_bytes()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

fn err(e: crate::error::AppError) -> anyhow::Error {
    anyhow::anyhow!("{e:?}")
}

async fn list(db: &DatabaseConnection, json: bool) -> anyhow::Result<()> {
    let all = pages::all_summaries(db).await.map_err(err)?;
    if json {
        return emit(&(serde_json::to_string_pretty(&all)? + "\n"));
    }
    let mut kids: HashMap<Option<i32>, Vec<&pages::PageSummary>> = HashMap::new();
    for s in &all {
        kids.entry(s.parent_id).or_default().push(s);
    }
    fn walk(
        parent: Option<i32>,
        depth: usize,
        kids: &HashMap<Option<i32>, Vec<&pages::PageSummary>>,
        out: &mut String,
    ) {
        for s in kids.get(&parent).into_iter().flatten() {
            let mut flags = Vec::new();
            if s.layout != "page" {
                flags.push(s.layout.as_str());
            }
            if s.is_draft {
                flags.push("下書き");
            }
            match s.visibility.as_str() {
                access::MEMBERS => flags.push("登録ユーザー"),
                access::GROUPS => flags.push("グループ"),
                _ => {}
            }
            if s.is_template {
                flags.push("テンプレート");
            }
            let flags = if flags.is_empty() { String::new() } else { format!("  [{}]", flags.join(", ")) };
            let icon = if s.icon.is_empty() { String::new() } else { format!("{} ", s.icon) };
            out.push_str(&format!("{:>5}  {}{icon}{}{flags}\n", s.id, "  ".repeat(depth), s.title));
            walk(Some(s.id), depth + 1, kids, out);
        }
    }
    let mut out = String::new();
    walk(None, 0, &kids, &mut out);
    emit(&out)
}

async fn get(db: &DatabaseConnection, id: i32, json: bool) -> anyhow::Result<()> {
    let p = pages::find_live_page(db, id)
        .await
        .map_err(|_| anyhow::anyhow!("ページ {id} はありません（ゴミ箱に入っているかもしれません）"))?;
    if json {
        let d = pages::detail(db, p).await.map_err(err)?;
        return emit(&(serde_json::to_string_pretty(&d)? + "\n"));
    }
    let names = pages::user_names(db, [p.created_by, p.updated_by]).await.map_err(err)?;
    let all = pages::all_summaries(db).await.map_err(err)?;
    let thread = pagemd::thread_info(&all, id);
    let titles = all.into_iter().map(|s| (s.id, s.title)).collect();
    let md = markdown::from_blocks(&pagemd::content_of(&p), &titles);
    emit(&(pagemd::front_matter(&p, &names, thread.as_ref()) + &md))
}

/// スレッド全体（元の投稿と、その下の返信すべて）を、投稿された順の木として Markdown で出す
async fn thread(db: &DatabaseConnection, id: i32) -> anyhow::Result<()> {
    let all = pages::all_summaries(db).await.map_err(err)?;
    let t = pagemd::thread_info(&all, id).with_context(|| format!("ページ {id} はタイムラインの投稿・返信ではありません"))?;
    let pairs: Vec<(i32, Option<i32>)> = all.iter().map(|p| (p.id, p.parent_id)).collect();
    let ids: Vec<i32> = pages::subtree_levels(&pairs, t.root).into_iter().flatten().collect();
    let rows = page::Entity::find()
        .filter(page::Column::Id.is_in(ids))
        .filter(page::Column::DeletedAt.is_null())
        .order_by_asc(page::Column::Id)
        .all(db)
        .await?;
    let names = pages::user_names(db, rows.iter().map(|p| p.created_by)).await.map_err(err)?;
    let titles: HashMap<i32, String> = all.iter().map(|s| (s.id, s.title.clone())).collect();
    let out = pagemd::thread_markdown(&rows, &names, &titles, &t, id, "返信するには --reply-to <id>")
        .context("元の投稿が見つかりません")?;
    emit(&out)
}

async fn trash(db: &DatabaseConnection, args: &[String]) -> anyhow::Result<()> {
    let id: i32 = args.first().and_then(|s| s.parse().ok()).context(USAGE)?;
    let username = match (args.get(1).map(String::as_str), args.get(2)) {
        (Some("--user"), Some(u)) => u,
        _ => bail!("{USAGE}"),
    };
    let user = api::find_user(db, username)
        .await
        .map_err(err)?
        .with_context(|| format!("ユーザー {username} はいません"))?;
    let all = pages::all_summaries(db).await.map_err(err)?;
    let count = pages::trash_page(db, &all, id, user.id).await.map_err(|e| match e {
        crate::error::AppError::BadRequest(m) => anyhow::anyhow!("{m}"),
        _ => anyhow::anyhow!("ページ {id} はありません（もうゴミ箱に入っているかもしれません）"),
    })?;
    println!("ページ {id} をゴミ箱へ移しました（子ページを含めて {count} 件）");
    Ok(())
}

async fn move_page(db: &DatabaseConnection, args: &[String]) -> anyhow::Result<()> {
    let id: i32 = args.first().and_then(|s| s.parse().ok()).context(USAGE)?;
    let parent_id = match (args.get(1).map(String::as_str), args.get(2).map(String::as_str)) {
        (Some("--parent"), Some("root")) => None,
        (Some("--parent"), Some(p)) => Some(p.parse().ok().context("--parent にはページの id か root を指定します")?),
        _ => bail!("{USAGE}"),
    };
    let all = pages::all_summaries(db).await.map_err(err)?;
    pages::move_to(db, &all, id, parent_id, None).await.map_err(|e| match e {
        crate::error::AppError::BadRequest(m) => anyhow::anyhow!("移動できませんでした: {m}"),
        e => anyhow::anyhow!("移動できませんでした: {e:?}"),
    })?;
    match parent_id {
        Some(p) => println!("ページ {id} を {p} の下へ移しました"),
        None => println!("ページ {id} を最上位へ移しました"),
    }
    Ok(())
}

async fn export(db: &DatabaseConnection, json: bool) -> anyhow::Result<()> {
    let all = page::Entity::find()
        .filter(page::Column::DeletedAt.is_null())
        .order_by_asc(page::Column::Id)
        .all(db)
        .await?;
    let titles: HashMap<i32, String> = all.iter().map(|p| (p.id, p.title.clone())).collect();
    let names = pages::user_names(db, all.iter().flat_map(|p| [p.created_by, p.updated_by]))
        .await
        .map_err(err)?;
    let name = |id: Option<i32>| id.and_then(|i| names.get(&i).cloned());
    let out: Vec<Value> = all
        .iter()
        .map(|p| {
            let content = pagemd::content_of(p);
            let mut v = json!({
                "id": p.id,
                "parent_id": p.parent_id,
                "title": p.title,
                "icon": p.icon,
                "layout": p.layout,
                "is_draft": p.is_draft,
                "is_template": p.is_template,
                "db_schema": p.db_schema.as_deref().and_then(|s| serde_json::from_str::<Value>(s).ok()),
                "properties": p.properties.as_deref().and_then(|s| serde_json::from_str::<Value>(s).ok()),
                "created_at": p.created_at,
                "created_by": name(p.created_by),
                "updated_at": p.updated_at,
                "updated_by": name(p.updated_by),
            });
            if json {
                v["content"] = content;
            } else {
                v["markdown"] = markdown::from_blocks(&content, &titles).into();
            }
            v
        })
        .collect();
    emit(&(serde_json::to_string_pretty(&out)? + "\n"))
}

async fn post(db: &DatabaseConnection, args: &[String]) -> anyhow::Result<()> {
    let mut username = None;
    let mut parent_id = None;
    let mut title = None;
    let mut icon = None;
    let mut is_draft = false;
    let mut visibility = access::PUBLIC;
    let mut group_names: Vec<String> = Vec::new();
    let mut reply = false;
    let mut publish_at = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--user" => username = it.next().cloned(),
            "--parent" => {
                parent_id = Some(it.next().and_then(|s| s.parse().ok()).context("--parent にはページの id を指定します")?)
            }
            "--reply-to" => {
                let id = it.next().and_then(|s| s.parse().ok()).context("--reply-to には投稿の id を指定します")?;
                parent_id = Some(id);
                reply = true;
            }
            "--title" => title = it.next().cloned(),
            "--icon" => icon = it.next().cloned(),
            "--draft" => is_draft = true,
            "--publish-at" => {
                let v = it.next().context("--publish-at には日時（RFC 3339、例：2026-12-24T09:00:00+09:00）を指定します")?;
                publish_at = Some(
                    chrono::DateTime::parse_from_rfc3339(v)
                        .with_context(|| format!("--publish-at の日時を読めません：{v}"))?
                        .with_timezone(&chrono::Utc),
                );
            }
            "--members" => visibility = access::MEMBERS,
            "--group" => {
                visibility = access::GROUPS;
                group_names.push(it.next().cloned().context("--group にはグループ名を指定します")?);
            }
            _ => bail!("{USAGE}"),
        }
    }
    let username = username.context("--user で投稿者のユーザー名を指定してください")?;
    let user = api::find_user(db, &username)
        .await
        .map_err(err)?
        .with_context(|| format!("ユーザー {username} はいません"))?;

    if let (true, Some(pid)) = (reply, parent_id) {
        let all = pages::all_summaries(db).await.map_err(err)?;
        pagemd::check_reply_target(&all, pid)
            .map_err(|m| anyhow::anyhow!("{}", m.replace("親（parent）に ", "--parent ").replace("親（parent）", "--parent")))?;
    }

    let mut src = String::new();
    std::io::stdin().read_to_string(&mut src)?;
    let (title, content) = pagemd::post_content(&src, title).map_err(|m| anyhow::anyhow!(m))?;
    let group_ids = pagemd::group_ids(db, &group_names).await.map_err(|m| anyhow::anyhow!(m))?;

    let acc = access::Access::for_viewer(db, access::Viewer::cli(user.id), access::Scope::Live)
        .await
        .map_err(err)?;
    let p = pages::create_page(
        db,
        &acc,
        pages::CreateReq {
            parent_id,
            title,
            content: Some(content),
            is_draft,
            icon,
            layout: None,
            db_schema: None,
            from_template: false,
            visibility: Some(visibility.into()),
            group_ids,
            publish_at,
        },
    )
    .await
    .map_err(err)?;
    let base = std::env::var("PUBLIC_URL").unwrap_or_default();
    println!("作成しました: id={} {}/p/{}", p.id, base.trim_end_matches('/'), p.id);
    Ok(())
}
