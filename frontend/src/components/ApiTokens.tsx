import { useEffect, useState, type FormEvent } from 'react'
import { api, type ApiToken, type ApiTokenScope } from '../api'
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

/** アカウント画面の「API トークン」欄。手元のスクリプトや AI ツールから /api/v1/ を使うためのトークン */
export default function ApiTokens() {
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

  useEffect(() => {
    api
      .apiTokens()
      .then(setTokens)
      .catch((e: Error) => setError(e.message))
  }, [])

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
      const t = await api.createApiToken({ name, scope, expires_days: expires, password })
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
      const r = await api.revokeApiToken(t.id)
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
    <div className="card shadow-sm">
      <div className="card-header brand-font">API トークン</div>
      <div className="card-body vstack gap-3">
        <p className="muted small m-0">
          手元のスクリプトや AI ツールから、ページの読み出し・投稿をするためのトークンです（<code>/api/v1/</code>
          、使い方は README）。見られる・書き換えられる範囲はあなたと同じで、管理画面の操作はできません。
          「読み取り」はページを読むだけ、「書き込み」は作成・上書き・移動・ゴミ箱もできます。
        </p>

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
                      <td>{t.scope === 'write' ? '書き込み' : '読み取り'}</td>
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

        {creating ? (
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
                  <option value="read">読み取り</option>
                  <option value="write">書き込み</option>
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
              現在のパスワード（確認のため）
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
