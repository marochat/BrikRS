import { useEffect, useState, type FormEvent } from 'react'
import { api, SCOPE_LABELS, type OAuthClient, type OAuthScope } from '../../api'

const CLAUDE_REDIRECT = 'https://claude.ai/api/mcp/auth_callback'

type Draft = { name: string; uris: string; max_scope: OAuthScope; trusted: boolean }
const EMPTY: Draft = { name: '', uris: '', max_scope: 'post', trusted: false }

const uriList = (s: string) =>
  s
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean)

/**
 * 管理画面の「OAuth」タブ：claude.ai・Gemini のコネクタ、子の BrikRS（親の管理者でログイン）用のクライアントの登録（事前登録。動的登録は無い）。
 * 作ったときに出る client ID と secret を、コネクタの詳細設定に入れる。戻り先の URI は完全一致で比べる
 */
export default function OAuthClientsPanel() {
  const [clients, setClients] = useState<OAuthClient[]>([])
  const [draft, setDraft] = useState<Draft>(EMPTY)
  const [editing, setEditing] = useState<number | null>(null)
  const [created, setCreated] = useState<{ client_id: string; client_secret: string } | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  const load = () =>
    api
      .oauthClients()
      .then(setClients)
      .catch((e) => setError(e.message))
  useEffect(() => {
    load()
  }, [])

  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true)
    setError(null)
    try {
      await fn()
      await load()
      return true
    } catch (e) {
      setError((e as Error).message)
      return false
    } finally {
      setBusy(false)
    }
  }

  const submit = async (e: FormEvent) => {
    e.preventDefault()
    const req = {
      name: draft.name,
      redirect_uris: uriList(draft.uris),
      max_scope: draft.max_scope,
      trusted: draft.trusted && draft.max_scope === 'identity',
    }
    if (editing === null) {
      const ok = await run(async () => {
        const c = await api.createOAuthClient(req)
        setCreated({ client_id: c.client_id, client_secret: c.client_secret })
      })
      if (ok) setDraft(EMPTY)
    } else {
      const c = clients.find((x) => x.id === editing)
      const ok = await run(() => api.updateOAuthClient(editing, { ...req, disabled: !!c?.disabled_at }))
      if (ok) {
        setEditing(null)
        setDraft(EMPTY)
      }
    }
  }

  const startEdit = (c: OAuthClient) => {
    setEditing(c.id)
    setCreated(null)
    setDraft({ name: c.name, uris: c.redirect_uris.join('\n'), max_scope: c.max_scope, trusted: c.trusted })
  }

  const toggle = (c: OAuthClient) => {
    const disabling = !c.disabled_at
    if (disabling && !confirm(`「${c.name}」を無効にしますか？\n\nこのクライアントで発行したトークン（${c.active_tokens} 個）はすべて失効し、有効に戻しても使えません。`))
      return
    run(() =>
      api.updateOAuthClient(c.id, {
        name: c.name,
        redirect_uris: c.redirect_uris,
        max_scope: c.max_scope,
        trusted: c.trusted,
        disabled: disabling,
      }),
    )
  }

  const remove = (c: OAuthClient) => {
    if (confirm(`「${c.name}」を削除しますか？\n\nこのクライアントで発行したトークンも消えます。`)) run(() => api.deleteOAuthClient(c.id))
  }

  const copy = (s: string) => navigator.clipboard.writeText(s).catch(() => {})

  return (
    <div className="vstack gap-3">
      <p className="muted small m-0">
        claude.ai・Gemini のコネクタから <code>/mcp</code> につなぐためのクライアントです（<code>MCP_ENABLED</code> と <code>PUBLIC_URL</code>{' '}
        が要る）。ここで作った client ID と secret を、コネクタの詳細設定に入れます。戻り先の URI は、claude.ai なら{' '}
        <code>{CLAUDE_REDIRECT}</code>、Gemini はコネクタの詳細設定の「Copy redirect URI」で写したもの（アカウントごとに違う）です。
        つなぐときは、BrikRS の同意画面で、誰として・どの権限で許可するかを選びます。
      </p>
      <p className="muted small m-0">
        別の BrikRS（子）から「このサイトの管理者でログイン」させるときは、権限を「{SCOPE_LABELS.identity}」にし、
        「信頼済み」にします（同意画面を出さずに戻ります。ページは読めません）。戻り先は子の{' '}
        <code>https://子のホスト名/auth/parent/callback</code> です。<code>MCP_ENABLED</code> を使わないなら、
        代わりに <code>OAUTH_ENABLED</code> を有効にします。
      </p>

      {created && (
        <div className="alert alert-warning m-0 vstack gap-2">
          <div>
            クライアントを作りました。<strong>secret はこの画面を離れると二度と表示できません。</strong>
          </div>
          {(['client_id', 'client_secret'] as const).map((k) => (
            <div className="input-group" key={k}>
              <span className="input-group-text">{k === 'client_id' ? 'Client ID' : 'Client secret'}</span>
              <input className="form-control font-monospace" readOnly value={created[k]} onFocus={(e) => e.target.select()} />
              <button type="button" className="btn btn-outline-secondary" onClick={() => copy(created[k])}>
                コピー
              </button>
            </div>
          ))}
          <div>
            <button type="button" className="btn btn-sm btn-outline-secondary" onClick={() => setCreated(null)}>
              閉じる
            </button>
          </div>
        </div>
      )}

      {clients.length > 0 && (
        <div className="table-responsive">
          <table className="table table-sm align-middle m-0">
            <thead>
              <tr>
                <th>名前</th>
                <th>Client ID</th>
                <th>戻り先</th>
                <th>最大の権限</th>
                <th>トークン</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              {clients.map((c) => (
                <tr key={c.id} className={c.disabled_at ? 'text-body-tertiary' : ''}>
                  <td className="text-break">
                    {c.name}
                    {c.disabled_at && <span className="badge text-bg-secondary ms-1">無効</span>}
                    {c.trusted && <span className="badge text-bg-info ms-1">信頼済み</span>}
                  </td>
                  <td>
                    <code className="small">{c.client_id}</code>
                  </td>
                  <td className="small text-break">
                    {c.redirect_uris.map((u) => (
                      <div key={u}>{u}</div>
                    ))}
                  </td>
                  <td>{SCOPE_LABELS[c.max_scope] ?? c.max_scope}</td>
                  <td>{c.active_tokens}</td>
                  <td className="text-nowrap">
                    <button type="button" className="btn btn-sm btn-outline-secondary me-1" disabled={busy} onClick={() => startEdit(c)}>
                      変更
                    </button>
                    <button type="button" className="btn btn-sm btn-outline-secondary me-1" disabled={busy} onClick={() => toggle(c)}>
                      {c.disabled_at ? '有効にする' : '無効にする'}
                    </button>
                    <button type="button" className="btn btn-sm btn-outline-danger" disabled={busy} onClick={() => remove(c)}>
                      削除
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <form className="card card-body vstack gap-2" onSubmit={submit}>
        <div className="fw-bold">{editing === null ? 'クライアントを追加' : 'クライアントを変更'}</div>
        <label className="form-label mb-0">
          名前
          <input
            className="form-control mt-1"
            value={draft.name}
            maxLength={100}
            placeholder="例：claude.ai"
            onChange={(e) => setDraft({ ...draft, name: e.target.value })}
          />
        </label>
        <label className="form-label mb-0">
          戻り先の URI（1行に1つ）
          <textarea
            className="form-control mt-1 font-monospace small"
            rows={3}
            value={draft.uris}
            placeholder={CLAUDE_REDIRECT}
            onChange={(e) => setDraft({ ...draft, uris: e.target.value })}
          />
        </label>
        <label className="form-label mb-0">
          許す最大の権限
          <select
            className="form-select mt-1"
            value={draft.max_scope}
            onChange={(e) => setDraft({ ...draft, max_scope: e.target.value as OAuthScope })}
          >
            <option value="identity">{SCOPE_LABELS.identity}（子の BrikRS の管理者ログイン）</option>
            <option value="read">{SCOPE_LABELS.read}</option>
            <option value="post">{SCOPE_LABELS.post}（作成・返信）</option>
            <option value="write">{SCOPE_LABELS.write}</option>
          </select>
        </label>
        <label className="form-check m-0">
          <input
            className="form-check-input"
            type="checkbox"
            checked={draft.trusted && draft.max_scope === 'identity'}
            disabled={draft.max_scope !== 'identity'}
            onChange={(e) => setDraft({ ...draft, trusted: e.target.checked })}
          />
          <span className="form-check-label">
            信頼済み（同意画面を省く。権限が「{SCOPE_LABELS.identity}」のときだけ）
          </span>
        </label>
        {editing !== null && <p className="muted small m-0">権限を狭めると、発行済みのトークンも狭まります。</p>}
        {error && <p className="error m-0">{error}</p>}
        <div className="hstack gap-2">
          <button type="submit" className="btn btn-primary" disabled={busy || !draft.name.trim() || !uriList(draft.uris).length}>
            {editing === null ? '追加' : '保存'}
          </button>
          {editing !== null && (
            <button
              type="button"
              className="btn btn-outline-secondary"
              onClick={() => {
                setEditing(null)
                setDraft(EMPTY)
              }}
            >
              やめる
            </button>
          )}
        </div>
      </form>
    </div>
  )
}
