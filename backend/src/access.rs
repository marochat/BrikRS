//! ページの公開範囲：誰がどのページを見られるか
//!
//! - 下書き（is_draft）：作った人と管理者だけ
//! - 公開範囲（visibility）：public（誰でも）/ members（ログインしている人）/ groups（page_groups のグループの人）
//! - 管理者は全部見られる（「管理者」という特別なグループの扱い）
//! - 祖先のどれか1つでも見られなければ、そのページも見られない（下書きと同じく子孫に効く）

use std::collections::{HashMap, HashSet};

use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect};

use crate::{
    api::pages::{self, PageSummary},
    auth::CurrentUser,
    entity::{page_group, user, user_group, user_group_member},
    error::{AppError, AppResult},
};

pub const PUBLIC: &str = "public";
pub const MEMBERS: &str = "members";
pub const GROUPS: &str = "groups";
pub const VISIBILITIES: &[&str] = &[PUBLIC, MEMBERS, GROUPS];

/// ページを見ようとしている人
#[derive(Clone, Debug)]
pub enum Viewer {
    /// ログインしていない人
    Guest,
    User {
        id: i32,
        is_admin: bool,
        /// 所属グループ（管理者は使わないので読み込まない）
        groups: HashSet<i32>,
    },
}

impl Viewer {
    /// サーバー上の CLI（管理者と同じく全部見える）
    pub fn cli(user_id: i32) -> Self {
        Viewer::User { id: user_id, is_admin: true, groups: HashSet::new() }
    }

    pub fn is_admin(&self) -> bool {
        matches!(self, Viewer::User { is_admin: true, .. })
    }

    pub fn is_guest(&self) -> bool {
        matches!(self, Viewer::Guest)
    }

    pub fn user_id(&self) -> Option<i32> {
        match self {
            Viewer::User { id, .. } => Some(*id),
            Viewer::Guest => None,
        }
    }

    /// 公開範囲・下書きを切り替えられるか（作った人と管理者）
    pub fn can_manage(&self, created_by: Option<i32>) -> bool {
        self.is_admin() || (created_by.is_some() && created_by == self.user_id())
    }

    /// このページ自身の設定で見られるか（祖先は見ない）
    pub fn sees_own(&self, p: &PageSummary, page_groups: &HashMap<i32, HashSet<i32>>) -> bool {
        match self {
            Viewer::Guest => !p.is_draft && p.visibility == PUBLIC,
            Viewer::User { is_admin: true, .. } => true,
            Viewer::User { id, groups, .. } => {
                if p.is_draft {
                    return p.created_by == Some(*id);
                }
                match p.visibility.as_str() {
                    PUBLIC | MEMBERS => true,
                    GROUPS => page_groups
                        .get(&p.id)
                        .is_some_and(|g| !g.is_disjoint(groups)),
                    // 知らない値なら見せない
                    _ => false,
                }
            }
        }
    }
}

/// ログインしている人の所属グループを読み込んで Viewer にする（ハンドラーからは Access::load を使う）
async fn viewer(db: &impl ConnectionTrait, cu: Option<&CurrentUser>) -> AppResult<Viewer> {
    match cu {
        Some(cu) => user_viewer(db, &cu.user).await,
        None => Ok(Viewer::Guest),
    }
}

async fn user_viewer(db: &impl ConnectionTrait, u: &user::Model) -> AppResult<Viewer> {
    let groups = if u.is_admin { HashSet::new() } else { user_groups_of(db, u.id).await? };
    Ok(Viewer::User { id: u.id, is_admin: u.is_admin, groups })
}

/// どの範囲のページを読み込んだか
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// ゴミ箱に入っていないページ
    Live,
    /// ゴミ箱のページも含める（ゴミ箱の中のページは、削除する前の位置で判定する）
    WithTrash,
}

/// 1つのリクエストでの閲覧権限の判定結果。
/// ページの一覧・グループの対応を1回だけ読み、「見える／見えない」を作って使い回す。
/// ページを見せる・書き換える処理は、これを受け取って判定する（判定の呼び忘れと、一覧の読み直しを防ぐ）
pub struct Access {
    pub viewer: Viewer,
    scope: Scope,
    all: Vec<PageSummary>,
    /// ページ id → 見られるグループ（ゲストと管理者には要らないので空）
    page_groups: HashMap<i32, HashSet<i32>>,
    hidden: HashSet<i32>,
}

impl Access {
    /// ログインしている人（いなければゲスト）の、ゴミ箱を除いたページについての判定
    pub async fn load(db: &impl ConnectionTrait, cu: Option<&CurrentUser>) -> AppResult<Self> {
        Self::for_viewer(db, viewer(db, cu).await?, Scope::Live).await
    }

    /// ゴミ箱のページも含めた判定（ゴミ箱の一覧・復元・完全な削除、削除したページの版を見るとき）
    pub async fn load_with_trash(db: &impl ConnectionTrait, cu: Option<&CurrentUser>) -> AppResult<Self> {
        Self::for_viewer(db, viewer(db, cu).await?, Scope::WithTrash).await
    }

    /// API トークンで認証した人の判定（Cookie のセッションが無い要求）
    pub async fn for_user(db: &impl ConnectionTrait, u: &user::Model, scope: Scope) -> AppResult<Self> {
        Self::for_viewer(db, user_viewer(db, u).await?, scope).await
    }

    /// ゲストとしての判定（フィード・OGP・ゲストコメントは、ログインしていても常にこれ）
    pub async fn guest(db: &impl ConnectionTrait) -> AppResult<Self> {
        Self::for_viewer(db, Viewer::Guest, Scope::Live).await
    }

    pub async fn for_viewer(db: &impl ConnectionTrait, viewer: Viewer, scope: Scope) -> AppResult<Self> {
        let page_groups = match viewer {
            Viewer::User { is_admin: false, .. } => page_groups(db).await?,
            _ => HashMap::new(),
        };
        Self::build(db, viewer, scope, page_groups).await
    }

    async fn build(
        db: &impl ConnectionTrait,
        viewer: Viewer,
        scope: Scope,
        page_groups: HashMap<i32, HashSet<i32>>,
    ) -> AppResult<Self> {
        let all = match scope {
            Scope::Live => pages::all_summaries(db).await?,
            Scope::WithTrash => pages::summaries_with_trash(db).await?,
        };
        let hidden = hidden_ids(&all, &page_groups, &viewer);
        Ok(Self { viewer, scope, all, page_groups, hidden })
    }

    /// 書き込んだ後に、ページの一覧を読み直して判定を作り直す（同じ人、グループの対応は使い回す）
    pub async fn reload(&self, db: &impl ConnectionTrait, scope: Scope) -> AppResult<Self> {
        Self::build(db, self.viewer.clone(), scope, self.page_groups.clone()).await
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// 読み込んだ範囲の全ページ（見えないページも含む。移動・ゴミ箱の検査など、サーバー内部の判定用）
    pub fn all(&self) -> &[PageSummary] {
        &self.all
    }

    /// 見えないページの id（自分の設定で見えないページと、その子孫）
    pub fn hidden(&self) -> &HashSet<i32> {
        &self.hidden
    }

    /// 読み込んだ範囲にあって、見えるか
    pub fn can_see(&self, id: i32) -> bool {
        !self.hidden.contains(&id) && self.all.iter().any(|p| p.id == id)
    }

    /// 見えなければ 404（無いページと区別しない。あることも知らせない）
    pub fn ensure_visible(&self, id: i32) -> AppResult<()> {
        if self.can_see(id) { Ok(()) } else { Err(AppError::NotFound) }
    }

    pub fn summary(&self, id: i32) -> Option<&PageSummary> {
        self.all.iter().find(|p| p.id == id)
    }

    /// 見えるページの一覧
    pub fn visible(&self) -> Vec<PageSummary> {
        self.all.iter().filter(|p| !self.hidden.contains(&p.id)).cloned().collect()
    }

    /// ログインしていない人に見えないページ（ゲストコメントを受け付けない投稿の判定用）。
    /// ゲストの判定にグループの対応は要らないので、読み込んだ一覧から作れる
    pub fn hidden_from_guests(&self) -> HashSet<i32> {
        if self.viewer.is_guest() {
            // ゲストに見えないページは、そもそも応答に入らない
            return HashSet::new();
        }
        hidden_ids(&self.all, &HashMap::new(), &Viewer::Guest)
    }
}

pub async fn user_groups_of(db: &impl ConnectionTrait, user_id: i32) -> AppResult<HashSet<i32>> {
    let ids: Vec<i32> = user_group_member::Entity::find()
        .select_only()
        .column(user_group_member::Column::GroupId)
        .filter(user_group_member::Column::UserId.eq(user_id))
        .into_tuple()
        .all(db)
        .await?;
    Ok(ids.into_iter().collect())
}

/// ページ id → 見られるグループ（公開範囲が groups のページの分）
pub async fn page_groups(db: &impl ConnectionTrait) -> AppResult<HashMap<i32, HashSet<i32>>> {
    let rows: Vec<(i32, i32)> = page_group::Entity::find()
        .select_only()
        .columns([page_group::Column::PageId, page_group::Column::GroupId])
        .into_tuple()
        .all(db)
        .await?;
    let mut out: HashMap<i32, HashSet<i32>> = HashMap::new();
    for (p, g) in rows {
        out.entry(p).or_default().insert(g);
    }
    Ok(out)
}

/// 1つのページの見られるグループ（id 順）
pub async fn groups_of_page(db: &impl ConnectionTrait, page_id: i32) -> AppResult<Vec<i32>> {
    let mut ids: Vec<i32> = page_group::Entity::find()
        .select_only()
        .column(page_group::Column::GroupId)
        .filter(page_group::Column::PageId.eq(page_id))
        .into_tuple()
        .all(db)
        .await?;
    ids.sort_unstable();
    Ok(ids)
}

/// viewer に見えないページの id（自分の設定で見えないページと、その子孫）。
/// ハンドラーからは直接呼ばず、Access を通す
fn hidden_ids(
    all: &[PageSummary],
    page_groups: &HashMap<i32, HashSet<i32>>,
    viewer: &Viewer,
) -> HashSet<i32> {
    if viewer.is_admin() {
        return HashSet::new();
    }
    let mut kids: HashMap<i32, Vec<i32>> = HashMap::new();
    for p in all {
        if let Some(pid) = p.parent_id {
            kids.entry(pid).or_default().push(p.id);
        }
    }
    let mut hidden = HashSet::new();
    let mut stack: Vec<i32> = all
        .iter()
        .filter(|p| !viewer.sees_own(p, page_groups))
        .map(|p| p.id)
        .collect();
    while let Some(id) = stack.pop() {
        if hidden.insert(id) {
            stack.extend(kids.get(&id).into_iter().flatten());
        }
    }
    hidden
}

/// start と、その祖先のうち、下書きか公開以外の範囲のページの id。
/// ページを start の下に置いたとき、そのページに効く祖先の制限（ページを別の親へ移すと、これが変わる）
pub fn restricting_ancestors(all: &[PageSummary], start: Option<i32>) -> HashSet<i32> {
    let by_id: HashMap<i32, &PageSummary> = all.iter().map(|p| (p.id, p)).collect();
    let mut out = HashSet::new();
    let mut cur = start;
    let mut steps = 0;
    while let Some(c) = cur {
        let Some(p) = by_id.get(&c) else { break };
        if p.is_draft || p.visibility != PUBLIC {
            out.insert(c);
        }
        steps += 1;
        if steps > all.len() {
            // 循環（move_to で防いでいるが念のため）。どこへ移しても「変わる」扱いになるようにしておく
            out.insert(i32::MIN);
            break;
        }
        cur = p.parent_id;
    }
    out
}

/// 祖先（自分は含まない）のどれかに、下書きか公開以外の範囲があるか
pub fn restricted_by_ancestors(all: &[PageSummary], id: i32) -> bool {
    let parent = all.iter().find(|p| p.id == id).and_then(|p| p.parent_id);
    !restricting_ancestors(all, parent).is_empty()
}

/// 保存しようとしている公開範囲を確かめ、グループの id を重複なしで返す。
/// 自分が入っていないグループだけにすると自分も見られなくなるので断る（管理者は全部見えるので例外）
pub async fn validate(
    db: &impl ConnectionTrait,
    viewer: &Viewer,
    visibility: &str,
    group_ids: &[i32],
) -> AppResult<Vec<i32>> {
    if !VISIBILITIES.contains(&visibility) {
        return Err(AppError::BadRequest("不明な公開範囲です".into()));
    }
    if visibility != GROUPS {
        return Ok(vec![]);
    }
    let mut ids: Vec<i32> = group_ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if !ids.is_empty() {
        let found = user_group::Entity::find()
            .filter(user_group::Column::Id.is_in(ids.clone()))
            .count(db)
            .await?;
        if found != ids.len() as u64 {
            return Err(AppError::BadRequest("存在しないグループが含まれています".into()));
        }
    }
    if let Viewer::User { is_admin: false, groups, .. } = viewer {
        if !ids.iter().any(|g| groups.contains(g)) {
            return Err(AppError::BadRequest(
                "自分が入っているグループを1つ以上選んでください（自分も見られなくなるため）".into(),
            ));
        }
    }
    Ok(ids)
}

/// ページの見られるグループを置き換える
pub async fn set_page_groups(
    db: &impl ConnectionTrait,
    page_id: i32,
    group_ids: &[i32],
) -> AppResult<()> {
    page_group::Entity::delete_many()
        .filter(page_group::Column::PageId.eq(page_id))
        .exec(db)
        .await?;
    if !group_ids.is_empty() {
        let rows: Vec<page_group::ActiveModel> = group_ids
            .iter()
            .map(|&g| page_group::ActiveModel {
                page_id: sea_orm::Set(page_id),
                group_id: sea_orm::Set(g),
            })
            .collect();
        page_group::Entity::insert_many(rows).exec(db).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(id: i32, parent_id: Option<i32>, visibility: &str, is_draft: bool, created_by: i32) -> PageSummary {
        PageSummary {
            id,
            parent_id,
            title: String::new(),
            icon: String::new(),
            sort_order: 0,
            is_draft,
            visibility: visibility.into(),
            created_by: Some(created_by),
            layout: "page".into(),
            is_template: false,
            is_locked: false,
            owner_edit_only: false,
        }
    }

    fn user(id: i32, groups: &[i32]) -> Viewer {
        Viewer::User { id, is_admin: false, groups: groups.iter().copied().collect() }
    }

    /// 1 公開 → 2 登録ユーザー → 3 公開（孫）
    /// 4 グループ10 → 5 グループ20（子）
    /// 6 下書き（ユーザー1）→ 7 公開（子・ユーザー2）→ 8 公開（孫）
    /// 9 グループ（グループ無し＝管理者だけ）
    fn tree() -> (Vec<PageSummary>, HashMap<i32, HashSet<i32>>) {
        let all = vec![
            page(1, None, PUBLIC, false, 1),
            page(2, Some(1), MEMBERS, false, 1),
            page(3, Some(2), PUBLIC, false, 1),
            page(4, None, GROUPS, false, 1),
            page(5, Some(4), GROUPS, false, 1),
            page(6, None, PUBLIC, true, 1),
            page(7, Some(6), PUBLIC, false, 2),
            page(8, Some(7), PUBLIC, false, 2),
            page(9, None, GROUPS, false, 1),
        ];
        let pg = HashMap::from([(4, HashSet::from([10])), (5, HashSet::from([20]))]);
        (all, pg)
    }

    #[test]
    fn guest_sees_only_public_without_restricted_ancestors() {
        let (all, pg) = tree();
        assert_eq!(hidden_ids(&all, &pg, &Viewer::Guest), HashSet::from([2, 3, 4, 5, 6, 7, 8, 9]));
    }

    #[test]
    fn members_and_groups_are_inherited() {
        let (all, pg) = tree();
        // グループ無し：グループのページは見えない。下書きは作った人だけ（子孫も）
        assert_eq!(hidden_ids(&all, &pg, &user(2, &[])), HashSet::from([4, 5, 6, 7, 8, 9]));
        // グループ10だけ：4 は見えるが、5（グループ20）は見えない
        assert_eq!(hidden_ids(&all, &pg, &user(2, &[10])), HashSet::from([5, 6, 7, 8, 9]));
        // グループ20だけ：親の 4 が見えないので 5 も見えない
        assert_eq!(hidden_ids(&all, &pg, &user(2, &[20])), HashSet::from([4, 5, 6, 7, 8, 9]));
        // 両方：4・5 とも見える
        assert_eq!(hidden_ids(&all, &pg, &user(2, &[10, 20])), HashSet::from([6, 7, 8, 9]));
    }

    #[test]
    fn draft_is_for_its_creator_and_admins() {
        let (all, pg) = tree();
        // 下書きを作った人には、その子孫（他の人が作ったものも）見える
        assert_eq!(hidden_ids(&all, &pg, &user(1, &[10, 20])), HashSet::from([9]));
        let admin = Viewer::User { id: 99, is_admin: true, groups: HashSet::new() };
        assert!(hidden_ids(&all, &pg, &admin).is_empty());
    }

    #[test]
    fn can_manage_only_creator_or_admin() {
        assert!(user(1, &[]).can_manage(Some(1)));
        assert!(!user(2, &[]).can_manage(Some(1)));
        assert!(!user(2, &[]).can_manage(None));
        assert!(Viewer::cli(5).can_manage(None));
        assert!(!Viewer::Guest.can_manage(None));
    }

    #[test]
    fn restricted_ancestors() {
        let (all, _) = tree();
        assert!(!restricted_by_ancestors(&all, 1));
        assert!(!restricted_by_ancestors(&all, 2)); // 親の 1 は公開
        assert!(restricted_by_ancestors(&all, 3)); // 親の 2 が登録ユーザー
        assert!(restricted_by_ancestors(&all, 5));
        assert!(restricted_by_ancestors(&all, 8)); // 祖父の 6 が下書き
        assert!(!restricted_by_ancestors(&all, 6));
    }

    #[test]
    fn restricting_ancestors_of_a_place() {
        let (all, _) = tree();
        assert!(restricting_ancestors(&all, None).is_empty());
        assert!(restricting_ancestors(&all, Some(1)).is_empty());
        assert_eq!(restricting_ancestors(&all, Some(3)), HashSet::from([2]));
        assert_eq!(restricting_ancestors(&all, Some(5)), HashSet::from([4, 5]));
        assert_eq!(restricting_ancestors(&all, Some(8)), HashSet::from([6]));
        // 5 の下 → 4 の下は、制限が減る（5 が外れる）
        assert_ne!(restricting_ancestors(&all, Some(5)), restricting_ancestors(&all, Some(4)));
        // 7 の下 → 8 の下は、どちらも 6 の下書きだけなので変わらない
        assert_eq!(restricting_ancestors(&all, Some(7)), restricting_ancestors(&all, Some(8)));
    }
}
