import { useEffect, useMemo, useState, type FormEvent } from 'react'
import { api, ApiError, SCOPE_LABELS, type OAuthAuthorizeInfo, type OAuthScope } from '../api'
import { useApp } from '../AppContext'

const SCOPE_NOTES: Record<OAuthScope, string> = {
  identity: 'ユーザー名・表示名・アイコンと、管理者かどうかだけ（ページは読めない）',
  read: 'ページを読むだけ',
  post: '読むのと、新しいページ・投稿の作成と返信（上書き・移動・ゴミ箱はできない）',
  write: '上書き・移動・ゴミ箱もできる',
}

/**
 * OAuth の同意画面（/oauth/authorize）。claude.ai・Gemini のコネクタをつなぐときに開く。
 * 誰として（自分か、管理者なら API 専用ユーザー）・どの権限で許可するかを選び、現在のパスワードで確かめる。
 * 許可・拒否したら、サーバーが返した戻り先の URL へ移る（フォームの送信で外へ移ると CSP の form-action に止められるので、fetch の後に移る）。
 * 信頼済みのクライアント（子の BrikRS）は同意を出さずに、本人として「本人の確認だけ」を許可してすぐ戻る
 */
export default function OAuthConsent() {
  const { me } = useApp()
  const query = location.search.replace(/^\?/, '')
  const params = useMemo(() => Object.fromEntries(new URLSearchParams(query)), [query])
  const [info, setInfo] = useState<OAuthAuthorizeInfo | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [scope, setScope] = useState<OAuthScope>('post')
  const [userId, setUserId] = useState<number | null>(null)
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)

  useEffect(() => {
    if (!me) return
    api
      .oauthAuthorize(query)
      .then((r) => {
        // 要求に問題があり、戻り先へ返すように言われた
        if ('redirect' in r) return location.replace(r.redirect)
        if (r.trusted) {
          // 信頼済み：本人として、そのまま許可して戻る（パスワードは要らない）
          return api
            .oauthApprove(params, { grant_scope: r.scope, user_id: me.id })
            .then((a) => location.replace(a.redirect))
        }
        setInfo(r)
        setScope(r.scope)
        setUserId(r.users[0]?.id ?? null)
      })
      .catch((e) => setError((e as Error).message))
  }, [me, query, params])

  if (!me) {
    const next = encodeURIComponent(`/oauth/authorize?${query}`)
    return (
      <div className="message">
        外部のサービスに BrikRS への接続を許可するには、ログインしてください
        <div className="mt-3">
          <a className="btn btn-primary" href={`/login?next=${next}`}>
            ログイン
          </a>
        </div>
      </div>
    )
  }
  if (error && !info) return <div className="message error">{error}</div>
  if (!info) return <div className="loading">読み込み中…</div>
  // 親のサイトから来た管理者はこのサイトのパスワードを持たないので、パスワードの要る接続は許可できない
  if (me.from_parent && !info.trusted)
    return (
      <div className="message">
        親のサイトの管理者としてログインしているため、このサイトで接続（{info.client_name}）を許可することはできません。
        このサイトのユーザー（パスワードでログインする人）で許可してください。
      </div>
    )

  const go = async (fn: () => Promise<{ redirect: string }>) => {
    setBusy(true)
    setError(null)
    try {
      const r = await fn()
      location.assign(r.redirect)
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e))
      setBusy(false)
    }
  }

  const approve = (e: FormEvent) => {
    e.preventDefault()
    if (userId === null) return
    go(() => api.oauthApprove(params, { grant_scope: scope, user_id: userId, password }))
  }

  return (
    <form className="card shadow-sm form-panel" onSubmit={approve}>
      <div className="card-header text-center brand-font fs-5">接続の許可</div>
      <div className="card-body vstack gap-3">
        <p className="m-0">
          <strong>{info.client_name}</strong>（<code>{info.redirect_host}</code>）が、BrikRS への接続を求めています。
        </p>
        <p className="muted small m-0">
          許可すると、選んだユーザーとして、そのユーザーが見られるページを読めるようになります（選んだ権限なら書き込みも）。
          取り消すときは「アカウント」（API 専用ユーザーなら管理画面の「ユーザー」）のトークンの一覧で失効させます。
        </p>
        {info.users.length > 1 && (
          <label className="form-label mb-0">
            誰として許可するか
            <select className="form-select mt-1" value={userId ?? ''} onChange={(e) => setUserId(Number(e.target.value))}>
              {info.users.map((u) => (
                <option key={u.id} value={u.id}>
                  {u.label}
                </option>
              ))}
            </select>
          </label>
        )}
        <fieldset className="vstack gap-1">
          <legend className="form-label mb-1 fs-6">権限</legend>
          {info.scopes.map((s) => (
            <label className="form-check" key={s}>
              <input
                className="form-check-input"
                type="radio"
                name="scope"
                checked={scope === s}
                onChange={() => setScope(s)}
              />
              <span className="form-check-label">
                {SCOPE_LABELS[s]} <span className="muted small">— {SCOPE_NOTES[s]}</span>
              </span>
            </label>
          ))}
        </fieldset>
        <label className="form-label mb-0">
          あなたの現在のパスワード
          <input
            className="form-control mt-1"
            type="password"
            value={password}
            autoComplete="current-password"
            onChange={(e) => setPassword(e.target.value)}
          />
        </label>
        {error && <p className="error m-0">{error}</p>}
        <div className="hstack gap-2 justify-content-end">
          <button type="button" className="btn btn-outline-secondary" disabled={busy} onClick={() => go(() => api.oauthDeny(params))}>
            拒否
          </button>
          <button type="submit" className="btn btn-primary" disabled={busy || !password || userId === null}>
            許可
          </button>
        </div>
      </div>
    </form>
  )
}
