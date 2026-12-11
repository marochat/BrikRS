import { Fragment, Suspense, lazy, useEffect, useState } from 'react'
import { api, type User } from '../api'
import { useApp } from '../AppContext'
import Avatar from './Avatar'

// 閲覧者の JS に入れないよう、トークンの欄は開いたときに読み込む
const ApiTokens = lazy(() => import('./ApiTokens'))
// wasm を使うので開いたときに読み込む
const AvatarEditor = lazy(() => import('./AvatarEditor'))

const emptyForm = { username: '', display_name: '', password: '', is_admin: false, api_only: false }

/** onChanged：承認待ちの数が変わったとき（ナビバーのバッジを数え直す） */
export default function UsersAdmin({ onChanged }: { onChanged?: () => void }) {
  const { me, setMe } = useApp()
  const [users, setUsers] = useState<User[]>([])
  const [form, setForm] = useState(emptyForm)
  const [error, setError] = useState<string | null>(null)
  // トークンの欄を開いているユーザー
  const [tokensOf, setTokensOf] = useState<number | null>(null)
  // アイコンの欄を開いている API 専用ユーザー
  const [avatarOf, setAvatarOf] = useState<number | null>(null)

  const load = () =>
    api
      .listUsers()
      .then(setUsers)
      .catch((e) => setError(e.message))
  useEffect(() => {
    load()
  }, [])

  const run = async (fn: () => Promise<unknown>) => {
    setError(null)
    try {
      await fn()
      await load()
    } catch (e) {
      setError((e as Error).message)
    }
  }

  // サインアップの申し込み（承認待ち）は、ふつうの一覧とは分けて出す
  const pending = users.filter((u) => u.is_pending)
  const active = users.filter((u) => !u.is_pending)

  const approve = (u: User) =>
    run(async () => {
      await api.updateUser(u.id, { approve: true })
      onChanged?.()
    })

  const reject = (u: User) => {
    if (confirm(`${u.display_name}（${u.username}）の申し込みを却下しますか？（アカウントは削除されます）`))
      run(async () => {
        await api.deleteUser(u.id)
        onChanged?.()
      })
  }

  const create = (e: React.FormEvent) => {
    e.preventDefault()
    run(async () => {
      await api.createUser(form)
      setForm(emptyForm)
    })
  }

  const rename = (u: User) => {
    const name = prompt(`${u.username} の表示名（1〜128文字）`, u.display_name)?.trim()
    if (!name || name === u.display_name) return
    run(async () => {
      const r = await api.updateUser(u.id, { display_name: name })
      // 自分の名前なら、ナビゲーションなどの表示もすぐ変える
      if (me && u.id === me.id) setMe({ ...me, display_name: r.display_name })
    })
  }

  const resetPassword = (u: User) => {
    const pw = prompt(
      u.api_only
        ? `${u.display_name} にパスワードを設定すると、画面からログインできるようになります（API 専用ではなくなります）。新しいパスワード（10文字以上）`
        : `${u.display_name} の新しいパスワード（10文字以上）`,
    )
    if (pw) run(() => api.updateUser(u.id, { password: pw }))
  }

  const disablePassword = (u: User) => {
    if (
      confirm(
        `${u.display_name} のパスワードを無効にして、API 専用ユーザーにしますか？\n` +
          '画面からはログインできなくなり、ログイン中の端末はログアウト、2段階認証も解除されます。' +
          'API トークンとサーバーの CLI（brikrs page）はそのまま使えます。パスワードを設定し直せば戻せます。',
      )
    )
      run(() => api.updateUser(u.id, { disable_password: true }))
  }

  const resetTotp = (u: User) => {
    if (confirm(`${u.display_name} の2段階認証を解除しますか？（ログイン中の端末もログアウトされます）`))
      run(() => api.updateUser(u.id, { reset_totp: true }))
  }

  const remove = (u: User) => {
    if (confirm(`${u.display_name}（${u.username}）を削除しますか？`)) run(() => api.deleteUser(u.id))
  }

  return (
    <div className="vstack gap-4">
      {error && <p className="error">{error}</p>}
      {pending.length > 0 && (
        <div className="card shadow-sm border-warning">
          <div className="card-header brand-font">承認待ちのアカウント（{pending.length}）</div>
          <div className="card-body vstack gap-2">
            <p className="form-text m-0">
              サインアップで申し込まれたアカウントです。承認するとログインできるようになり、ほかのユーザーと同じ編集者になります。
              却下するとアカウントは削除されます。承認しないまま保存期間（GUEST_IP_RETENTION_DAYS、既定 90 日）を過ぎたものは自動で消えます。
            </p>
            <ul className="list-group">
              {pending.map((u) => (
                <li className="list-group-item d-flex flex-wrap align-items-start gap-2" key={u.id}>
                  <div className="flex-grow-1 signup-item">
                    <div>
                      <strong>{u.display_name}</strong> <span className="muted">（{u.username}）</span>
                    </div>
                    {u.signup_note ? (
                      <div className="signup-note small">{u.signup_note}</div>
                    ) : (
                      <div className="muted small">（ひとことなし）</div>
                    )}
                  </div>
                  <div className="row-actions">
                    <button className="btn btn-sm btn-primary" onClick={() => approve(u)}>
                      承認
                    </button>
                    <button className="btn btn-sm btn-outline-danger ms-1" onClick={() => reject(u)}>
                      却下
                    </button>
                  </div>
                </li>
              ))}
            </ul>
          </div>
        </div>
      )}
      <div className="card shadow-sm">
        <div className="table-responsive">
          <table className="table table-hover align-middle mb-0 user-table">
            <thead>
              <tr>
                <th>ユーザー名</th>
                <th>表示名</th>
                <th>管理者</th>
                <th>ログイン</th>
                <th>2段階認証</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              {active.map((u) => (
                <Fragment key={u.id}>
                  <tr>
                    <td>{u.username}</td>
                    <td>
                      <Avatar url={u.avatar} name={u.display_name} size={22} className="me-2" />
                      {u.display_name}
                      {!u.from_parent && (
                        <button className="btn btn-sm btn-link py-0 px-1 align-baseline" title="表示名を変更" onClick={() => rename(u)}>
                          変更
                        </button>
                      )}
                    </td>
                    <td>
                      <input
                        className="form-check-input"
                        type="checkbox"
                        checked={u.is_admin}
                        disabled={u.id === me?.id || u.api_only || u.from_parent}
                        title={
                          u.api_only
                            ? 'API 専用ユーザーは管理者にできません'
                            : u.from_parent
                              ? '親のサイトの管理者かどうかで決まります'
                              : undefined
                        }
                        onChange={(e) => run(() => api.updateUser(u.id, { is_admin: e.target.checked }))}
                      />
                    </td>
                    <td>
                      {u.from_parent ? (
                        <span className="badge text-bg-info" title="親のサイトの管理者としてログインします">
                          親
                        </span>
                      ) : u.api_only ? (
                        <span className="badge text-bg-secondary">API 専用</span>
                      ) : (
                        'パスワード'
                      )}
                    </td>
                    <td>{u.api_only || u.from_parent ? <span className="muted">—</span> : u.totp_enabled ? '✅ 有効' : <span className="muted">無効</span>}</td>
                    <td className="row-actions">
                      <button
                        className={`btn btn-sm ${tokensOf === u.id ? 'btn-secondary' : 'btn-outline-secondary'}`}
                        onClick={() => setTokensOf(tokensOf === u.id ? null : u.id)}
                      >
                        トークン
                      </button>
                      {u.api_only && (
                        <button
                          className={`btn btn-sm ms-1 ${avatarOf === u.id ? 'btn-secondary' : 'btn-outline-secondary'}`}
                          title="API 専用ユーザーのアイコン（ログインできる人は本人が「アカウント」で設定します）"
                          onClick={() => setAvatarOf(avatarOf === u.id ? null : u.id)}
                        >
                          アイコン
                        </button>
                      )}
                      {!u.from_parent && (
                        <button className="btn btn-sm btn-outline-secondary ms-1" onClick={() => resetPassword(u)}>
                          {u.api_only ? 'パスワードを設定' : 'パスワード再設定'}
                        </button>
                      )}
                      {!u.api_only && !u.from_parent && !u.is_admin && (
                        <button className="btn btn-sm btn-outline-secondary ms-1" onClick={() => disablePassword(u)}>
                          API 専用にする
                        </button>
                      )}
                      {u.totp_enabled && u.id !== me?.id && (
                        <button className="btn btn-sm btn-outline-secondary ms-1" onClick={() => resetTotp(u)}>
                          2段階認証を解除
                        </button>
                      )}
                      {u.id !== me?.id && (
                        <button className="btn btn-sm btn-outline-danger ms-1" onClick={() => remove(u)}>
                          削除
                        </button>
                      )}
                    </td>
                  </tr>
                  {avatarOf === u.id && u.api_only && (
                    <tr>
                      <td colSpan={6} className="bg-body-tertiary">
                        <Suspense fallback={<p className="muted small m-0">読み込み中…</p>}>
                          <AvatarEditor
                            current={u.avatar}
                            name={u.display_name}
                            onSave={async (avatar) => {
                              await api.setUserAvatar(u.id, avatar)
                              await load()
                            }}
                          />
                        </Suspense>
                      </td>
                    </tr>
                  )}
                  {tokensOf === u.id && (
                    <tr>
                      <td colSpan={6} className="bg-body-tertiary">
                        <Suspense fallback={<p className="muted small m-0">読み込み中…</p>}>
                          <ApiTokens user={u} />
                        </Suspense>
                      </td>
                    </tr>
                  )}
                </Fragment>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      <form className="card shadow-sm" onSubmit={create}>
        <div className="card-header brand-font">編集者を追加</div>
        <div className="card-body row g-3">
          <label className="form-label col-md-6 mb-0">
            ユーザー名（英数字と _ - .）
            <input
              className="form-control mt-1"
              value={form.username}
              onChange={(e) => setForm({ ...form, username: e.target.value })}
            />
          </label>
          <label className="form-label col-md-6 mb-0">
            表示名
            <input
              className="form-control mt-1"
              value={form.display_name}
              onChange={(e) => setForm({ ...form, display_name: e.target.value })}
            />
          </label>
          <label className="form-label col-md-6 mb-0">
            初期パスワード（10文字以上）
            <input
              className="form-control mt-1"
              type="password"
              value={form.api_only ? '' : form.password}
              disabled={form.api_only}
              placeholder={form.api_only ? 'API 専用ユーザーには要りません' : undefined}
              autoComplete="new-password"
              onChange={(e) => setForm({ ...form, password: e.target.value })}
            />
          </label>
          <div className="col-md-6 align-self-end vstack gap-1 mb-2">
            <label className="form-check ms-2 mb-0">
              <input
                className="form-check-input"
                type="checkbox"
                checked={form.api_only}
                onChange={(e) =>
                  setForm({ ...form, api_only: e.target.checked, is_admin: e.target.checked ? false : form.is_admin })
                }
              />
              API 専用（パスワードなし。API トークン・MCP・サーバーの CLI だけで使う）
            </label>
            <label className="form-check ms-2 mb-0">
              <input
                className="form-check-input"
                type="checkbox"
                checked={form.is_admin}
                disabled={form.api_only}
                onChange={(e) => setForm({ ...form, is_admin: e.target.checked })}
              />
              管理者にする
            </label>
          </div>
          {form.api_only && (
            <p className="muted small col-12 m-0">
              追加したあと、一覧の「トークン」からこのユーザーの API トークンを作ります。
            </p>
          )}
          <div className="col-12">
            <button
              type="submit"
              className="btn btn-primary"
              disabled={!form.username || !form.display_name || (!form.api_only && !form.password)}
            >
              追加
            </button>
          </div>
        </div>
      </form>
    </div>
  )
}
