import { lazy, Suspense, useState } from 'react'
import { api, getServerVersion } from '../api'
import { useApp } from '../AppContext'
import ThemeSettings from './ThemeSettings'
import TotpSettings from './TotpSettings'
import { APP_VERSION } from '../version'

// ログインしている人しか使わないので、閲覧者の JS に入れない
const ApiTokens = lazy(() => import('./ApiTokens'))
// wasm を使うので、閲覧者の JS に入れない
const AvatarEditor = lazy(() => import('./AvatarEditor'))

export default function AccountPage() {
  const { me } = useApp()
  const [current, setCurrent] = useState('')
  const [next, setNext] = useState('')
  const [confirmPw, setConfirmPw] = useState('')
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null)

  const submit = async (e: React.FormEvent) => {
    e.preventDefault()
    if (next !== confirmPw) {
      setMsg({ ok: false, text: '新しいパスワードが一致しません' })
      return
    }
    try {
      await api.changePassword(current, next)
      setMsg({ ok: true, text: 'パスワードを変更しました（他の端末はログアウトされます。API トークンはそのまま使えます）' })
      setCurrent('')
      setNext('')
      setConfirmPw('')
    } catch (err) {
      setMsg({ ok: false, text: (err as Error).message })
    }
  }

  return (
    <div className="account vstack gap-4">
      <div>
        <h1 className="brand-font fs-3 mb-1">アカウント</h1>
        <p className="muted">
          {me?.display_name}（{me?.username}）{me?.is_admin && ' · 管理者'}
        </p>
      </div>
      <VersionNotice />
      {me?.from_parent ? (
        <ParentNotice />
      ) : (
        <>
          <DisplayNameSettings />
          <AvatarSettings />
        </>
      )}
      <ThemeSettings />
      {!me?.from_parent && (
        <>
          <TotpSettings />
          <Suspense fallback={null}>
            <ApiTokens />
          </Suspense>
        </>
      )}
      {!me?.from_parent && <form className="card shadow-sm" onSubmit={submit}>
        <div className="card-header brand-font">パスワード変更</div>
        <div className="card-body vstack gap-3">
          <label className="form-label mb-0">
            現在のパスワード
            <input
              className="form-control mt-1"
              type="password"
              value={current}
              onChange={(e) => setCurrent(e.target.value)}
              autoComplete="current-password"
            />
          </label>
          <label className="form-label mb-0">
            新しいパスワード（10文字以上）
            <input
              className="form-control mt-1"
              type="password"
              value={next}
              onChange={(e) => setNext(e.target.value)}
              autoComplete="new-password"
            />
          </label>
          <label className="form-label mb-0">
            新しいパスワード（確認）
            <input
              className="form-control mt-1"
              type="password"
              value={confirmPw}
              onChange={(e) => setConfirmPw(e.target.value)}
              autoComplete="new-password"
            />
          </label>
          {msg && <p className={msg.ok ? 'ok' : 'error'}>{msg.text}</p>}
          <button type="submit" className="btn btn-primary align-self-start" disabled={!current || !next}>
            変更する
          </button>
        </div>
      </form>}
    </div>
  )
}

/**
 * 親の BrikRS の管理者としてログインした人：表示名・アイコン・パスワード・2段階認証は親のもの。
 * ここでは変えられない（ログインのたびと、定期的な確認のときに親から写す）
 */
function ParentNotice() {
  const { site } = useApp()
  const parent = site.parent_login
  return (
    <div className="card shadow-sm">
      <div className="card-header brand-font">親のサイトのアカウント</div>
      <div className="card-body vstack gap-2">
        <p className="mb-0">
          {parent ? `${parent.host} ` : '親のサイト '}
          の管理者としてログインしています。表示名・アイコン・パスワード・2段階認証は、親のサイトで変えてください（次にログインしたときと、定期的な確認のときにここへ反映されます）。
        </p>
        {parent && (
          <a className="align-self-start" href={`${parent.url}/account`} target="_blank" rel="noopener noreferrer">
            {parent.host} のアカウント画面を開く ↗
          </a>
        )}
      </div>
    </div>
  )
}

/** 自分の表示名（ページの作成者・タイムラインの投稿者として出る名前）。ユーザー名（ログインに使う）は変えられない */
function DisplayNameSettings() {
  const { me, setMe } = useApp()
  const [name, setName] = useState(me?.display_name ?? '')
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null)
  const [busy, setBusy] = useState(false)
  const changed = !!me && name.trim() !== '' && name.trim() !== me.display_name

  const submit = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!me) return
    setBusy(true)
    setMsg(null)
    try {
      const u = await api.setDisplayName(name)
      setMe({ ...me, display_name: u.display_name })
      setName(u.display_name)
      setMsg({ ok: true, text: '表示名を変更しました' })
    } catch (err) {
      setMsg({ ok: false, text: (err as Error).message })
    } finally {
      setBusy(false)
    }
  }

  return (
    <form className="card shadow-sm" onSubmit={submit}>
      <div className="card-header brand-font">表示名</div>
      <div className="card-body vstack gap-3">
        <label className="form-label mb-0">
          表示名（ページの作成者・投稿者として出る名前。ログインに使うユーザー名 {me?.username} は変わりません）
          <input className="form-control mt-1" value={name} maxLength={128} onChange={(e) => setName(e.target.value)} />
        </label>
        {msg && <p className={`m-0 ${msg.ok ? 'ok' : 'error'}`}>{msg.text}</p>}
        <button type="submit" className="btn btn-primary align-self-start" disabled={busy || !changed}>
          変更する
        </button>
      </div>
    </form>
  )
}

/** 自分のアイコン（投稿・コメントの返信・編集履歴で名前の横に出る） */
function AvatarSettings() {
  const { me, setMe } = useApp()
  if (!me) return null
  return (
    <div className="card shadow-sm">
      <div className="card-header brand-font">アイコン</div>
      <div className="card-body vstack gap-2">
        <p className="muted small m-0">タイムラインの投稿・コメントの返信・編集履歴で、名前の横に出ます（閲覧者にも見えます）。</p>
        <Suspense fallback={<p className="muted small m-0">読み込み中…</p>}>
          <AvatarEditor
            current={me.avatar}
            name={me.display_name}
            onSave={async (avatar) => {
              const u = await api.setAvatar(avatar)
              setMe({ ...me, avatar: u.avatar })
            }}
          />
        </Suspense>
      </div>
    </div>
  )
}

/** 画面とサーバーのバージョン。食い違っていれば、更新前の古い画面を開いているので再読み込みを促す */
function VersionNotice() {
  const server = getServerVersion()
  if (server && server !== APP_VERSION)
    return (
      <div className="alert alert-warning py-2 small m-0">
        サーバーは v{server} に更新されています（この画面は v{APP_VERSION}）。
        <button className="btn btn-link btn-sm p-0 ms-1 align-baseline" onClick={() => location.reload()}>
          再読み込み
        </button>
      </div>
    )
  return <p className="muted small m-0">BrikRS v{APP_VERSION}</p>
}
