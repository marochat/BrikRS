//! データベースページ：行（子ページ）の一覧と、列の値の検査

use super::*;

/// データベースページの列定義から、kind = "url" の列 id を集める
fn url_column_ids(db_schema: &Value) -> HashSet<String> {
    db_schema
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c.get("kind").and_then(Value::as_str) == Some("url"))
        .filter_map(|c| c.get("id").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// どの列が url 型か分からないとき、どれが不正かも判断できないので全ての文字列値を保守的に空文字にする
fn blank_strings(obj: &mut serde_json::Map<String, Value>) {
    for v in obj.values_mut() {
        if v.is_string() {
            *v = json!("");
        }
    }
}

/// url 型の列の値を、許可したスキームだけを通すように検査する（不正なら空文字に）。
/// row の親は必ず database ページのはずだが、その不変条件が崩れていて列定義が分からない場合は
/// fail-closed にし、どの列が url 型か判断できない以上すべての文字列値を空文字にする
pub(super) async fn sanitize_properties(
    db: &impl ConnectionTrait,
    parent_id: Option<i32>,
    mut properties: Value,
) -> AppResult<Value> {
    let Some(obj) = properties.as_object_mut() else {
        return Ok(properties);
    };
    let schema = 'schema: {
        let Some(parent_id) = parent_id else { break 'schema None };
        let Some(parent) = page::Entity::find_by_id(parent_id).one(db).await? else { break 'schema None };
        parent.db_schema.and_then(|s| serde_json::from_str::<Value>(&s).ok())
    };
    let Some(schema) = schema else {
        blank_strings(obj);
        return Ok(properties);
    };
    let url_ids = url_column_ids(&schema);
    for id in url_ids {
        if let Some(v) = obj.get_mut(&id) {
            if let Some(s) = v.as_str() {
                if !sanitize::is_safe_url(s) {
                    *v = json!("");
                }
            }
        }
    }
    Ok(properties)
}

#[derive(FromQueryResult)]
struct RowRecord {
    id: i32,
    parent_id: Option<i32>,
    title: String,
    icon: String,
    sort_order: i32,
    is_draft: bool,
    properties: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    created_by: Option<i32>,
    is_locked: bool,
}

/// データベースページの行（子ページ）を sort_order 順に、列の値付きで返す
pub async fn rows(
    State(st): State<AppState>,
    MaybeUser(cu): MaybeUser,
    Path(id): Path<i32>,
) -> AppResult<Json<Vec<Value>>> {
    let acc = Access::load(&st.db, cu.as_ref()).await?;
    let records = visible_children(id, &acc)?
        .select_only()
        .columns([
            page::Column::Id,
            page::Column::ParentId,
            page::Column::Title,
            page::Column::Icon,
            page::Column::SortOrder,
            page::Column::IsDraft,
            page::Column::Properties,
            page::Column::CreatedAt,
            page::Column::UpdatedAt,
            page::Column::CreatedBy,
            page::Column::IsLocked,
        ])
        .order_by_asc(page::Column::SortOrder)
        .order_by_asc(page::Column::Id)
        .into_model::<RowRecord>()
        .all(&st.db)
        .await?;
    Ok(Json(
        records
            .into_iter()
            .map(|r| {
                let properties = r
                    .properties
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or_else(|| json!({}));
                json!({
                    "id": r.id,
                    "parent_id": r.parent_id,
                    "title": r.title,
                    "icon": r.icon,
                    "sort_order": r.sort_order,
                    "is_draft": r.is_draft,
                    "properties": properties,
                    "created_at": r.created_at,
                    "updated_at": r.updated_at,
                    "is_locked": r.is_locked,
                    // ロック中の行は、作った人と管理者だけが編集できる
                    "can_edit": !r.is_locked || acc.viewer.can_manage(r.created_by),
                })
            })
            .collect(),
    ))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_strings_clears_strings_but_keeps_other_types() {
        let mut v = json!({"a": "keep-out", "b": 1, "c": null, "d": true});
        let Value::Object(obj) = &mut v else { unreachable!() };
        blank_strings(obj);
        assert_eq!(v, json!({"a": "", "b": 1, "c": null, "d": true}));
    }
}
