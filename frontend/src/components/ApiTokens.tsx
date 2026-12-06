import { useEffect, useState, type FormEvent } from 'react'
import { api, SCOPE_LABELS, type ApiToken, type ApiTokenScope, type User } from '../api'
import { ago } from '../time'

const EXPIRES = [
  { days: 30, label: '30日' },
  { days: 90, label: '90日' },
  { days: 365, label: '1年' },
  { days: null, label: '期限なし' },
] as const

const status = (t: ApiToken): { text: string; live: boolean } => {
  if (t.revoked_at) return { text: '失効', live: false }
  if (t.expires_at && new Date(t.expires_at).getTime() <= Date.now()) return { text: '期限切れ', live: false }
  return { text: '有効', live: true }
}

type Props = {
  /** 管理画面で、このユーザーのトークンを扱う（省略すると自分のもの） */
  user?: User
}

/** 「API トークン」欄。手元のスクリプトや AI ツールから /api/v1/ を使うためのトークン。
 *  アカウント画面（自分のもの）と、管理画面のユーザー一覧（そのユーザーのもの）で使う */
export default function ApiTokens({ user }: Props) {
  // 管理画面で作れるのは API 専用ユーザーのものだけ（パスワードでログインする人のものは本人が作る）
  const canCreate = !user || user.api_only
  const ops = user
    ? {
        create: (req: Parameters<typeof api.createApiToken>[0]) => api.createUserApiToken(user.id, req),
        revoke: (id: number) => api.revokeUserApiToken(user.id, id),
      }
    : { create: api.createApiToken, revoke: api.revokeApiToken }
  const [tokens, setTokens] = useState<ApiToken[] | null>(null)
  const [creating, setCreating] = useState(false)
  const [name, setName] = useState('')
  const [scope, setScope] = useState<ApiTokenScope>('read')
  const [expires, setExpires] = useState<number | null>(90)
  const [password, setPassword] = useState('')
  // 作った直後のトークン。この画面を離れると二度と表示できない
  const [created, setCreated] = useState<string | null>(null)
  const [copied, setCopied] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  const userId = user?.id
  useEffect(() => {
    ;(userId === undefined ? api.apiTokens() : api.userApiTokens(userId))
      .then(setTokens)
      .catch((e: Error) => setError(e.message))
  }, [userId])

  const close = () => {
    setCreating(false)
    setName('')
    setPassword('')
    setError(null)
  }

  const create = async (e: FormEvent) => {
    e.preventDefault()
    setBusy(true)
    setError(null)
    try {
      const t = await ops.create({ name, scope, expires_days: expires, password })
      const { token, ...item } = t
      setTokens((ts) => [item, ...(ts ?? [])])
      setCreated(token)
      setCopied(false)
      close()
    } catch (err) {
      setError((err as Error).message)
    } finally {
      setBusy(false)
    }
  }

  const revoke = async (t: ApiToken) => {
    if (!confirm(`トークン「${t.name}」を失効させますか？このトークンを使っているスクリプトなどは使えなくなります（元に戻せません）`)) return
    try {
      const r = await ops.revoke(t.id)
      setTokens((ts) => ts?.map((x) => (x.id === r.id ? r : x)) ?? null)
    } catch (err) {
      setError((err as Error).message)
    }
  }

  const copy = async () => {
    if (!created) return
    await navigator.clipboard.writeText(created)
    setCopied(true)
  }

  return (
    <div className={user ? 'vstack gap-3' : 'card shadow-sm'}>
      {!user && <div className="card-header brand-font">API トークン</div>}
      <div className={user ? 'vstack gap-3' : 'card-body vstack gap-3'}>
        {user ? (
          <p className="muted small m-0">
            {user.display_name}（{user.username}）のトークン。見られる・書き換えられる範囲はこのユーザーと同じです。
            {user.api_only
              ? 'API 専用ユーザーなので、トークンはここで作ります。'
              : 'パスワードでログインするユーザーなので、トークンは本人が「アカウント」で作ります（ここでは一覧と失効だけ）。'}
          </p>
        ) : (
          <p className="muted small m-0">
            手元のスクリプトや AI ツールから、ページの読み出し・投稿をするためのトークンです（<code>/api/v1/</code>
            、使い方は README）。見られる・書き換えられる範囲はあなたと同じで、管理画面の操作はできません。
            「読み取り」はページを読むだけ、「投稿だけ」は読み取りと新規作成・返信（自動投稿向け）、「書き込み」は上書き・移動・ゴミ箱もできます。
          </p>
        )}

        {created && (
          <div className="alert alert-warning m-0 vstack gap-2">
            <div>トークンを作りました。<strong>この画面を離れると二度と表示できません。</strong>今コピーして保管してください。</div>
            <code className="user-select-all text-break">{created}</code>
            <div className="hstack gap-2">
              <button type="button" className="btn btn-sm btn-outline-secondary" onClick={copy}>
                {copied ? 'コピーしました' : 'コピー'}
              </button>
              <button type="button" className="btn btn-sm btn-link" onClick={() => setCreated(null)}>
                閉じる
              </button>
            </div>
          </div>
        )}

        {tokens && tokens.length > 0 && (
          <div className="table-responsive">
            <table className="table table-sm align-middle m-0 small">
              <thead>
                <tr>
                  <th>名前</th>
                  <th>権限</th>
                  <th>最後に使った</th>
                  <th>期限</th>
                  <th>状態</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {tokens.map((t) => {
                  const s = status(t)
                  return (
                    <tr key={t.id} className={s.live ? '' : 'text-body-tertiary'}>
                      <td className="text-break">{t.name}</td>
                      <td>{SCOPE_LABELS[t.scope] ?? t.scope}</td>
                      <td title={t.last_used_at ?? ''}>{t.last_used_at ? ago(t.last_used_at) : '未使用'}</td>
                      <td>{t.expires_at ? new Date(t.expires_at).toLocaleDateString('ja-JP') : 'なし'}</td>
                      <td>{s.text}</td>
                      <td className="text-end">
                        {s.live && (
                          <button type="button" className="btn btn-sm btn-outline-danger" onClick={() => revoke(t)}>
                            失効
                          </button>
                        )}
                      </td>
                    </tr>
                  )
                })}
              </tbody>
            </table>
          </div>
        )}
        {tokens && tokens.length === 0 && !creating && <p className="muted small m-0">トークンはまだありません。</p>}

        {!canCreate ? (
          error && <p className="error m-0">{error}</p>
        ) : creating ? (
          <form className="vstack gap-2" onSubmit={create}>
            <label className="form-label mb-0">
              名前（何に使うか）
              <input
                className="form-control mt-1"
                value={name}
                maxLength={100}
                placeholder="例：家の PC の投稿スクリプト"
                autoFocus
                onChange={(e) => setName(e.target.value)}
              />
            </label>
            <div className="hstack gap-3 flex-wrap">
              <label className="form-label mb-0">
                権限
                <select className="form-select mt-1" value={scope} onChange={(e) => setScope(e.target.value as ApiTokenScope)}>
                  <option value="read">{SCOPE_LABELS.read}</option>
                  <option value="post">{SCOPE_LABELS.post}（作成・返信）</option>
                  <option value="write">{SCOPE_LABELS.write}</option>
                </select>
              </label>
              <label className="form-label mb-0">
                期限
                <select
                  className="form-select mt-1"
                  value={expires ?? ''}
                  onChange={(e) => setExpires(e.target.value ? Number(e.target.value) : null)}
                >
                  {EXPIRES.map((x) => (
                    <option key={x.label} value={x.days ?? ''}>
                      {x.label}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            <label className="form-label mb-0">
              {user ? 'あなた（管理者）の現在のパスワード（確認のため）' : '現在のパスワード（確認のため）'}
              <input
                className="form-control mt-1"
                type="password"
                value={password}
                autoComplete="current-password"
                onChange={(e) => setPassword(e.target.value)}
              />
            </label>
            {error && <p className="error m-0">{error}</p>}
            <div className="hstack gap-2">
              <button type="submit" className="btn btn-primary" disabled={busy || !name.trim() || !password}>
                作成
              </button>
              <button type="button" className="btn btn-outline-secondary" onClick={close}>
                キャンセル
              </button>
            </div>
          </form>
        ) : (
          <>
            {error && <p className="error m-0">{error}</p>}
            <button type="button" className="btn btn-outline-primary align-self-start" onClick={() => setCreating(true)}>
              トークンを作る
            </button>
          </>
        )}
      </div>
    </div>
  )
}
