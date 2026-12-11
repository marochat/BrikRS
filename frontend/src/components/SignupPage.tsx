import { useCallback, useEffect, useRef, useState } from 'react'
import { api, type CommentForm } from '../api'
import { useApp } from '../AppContext'
import { navigate } from '../router'

/** フォーム用トークンの有効期間（15分）より少し前に取り直す */
const FORM_REFRESH_MS = 14 * 60 * 1000
/** サーバーの api/signup.rs と同じ上限 */
const NAME_MAX = 30
const NOTE_MAX = 500

/**
 * アカウントの申し込み（サインアップ、承認制）。サイト設定の signup が on のときだけ使える。
 * 申し込んだアカウントは、管理者が承認するまでログインできない
 */
export default function SignupPage() {
  const { me, site } = useApp()
  const [username, setUsername] = useState('')
  const [displayName, setDisplayName] = useState('')
  const [password, setPassword] = useState('')
  const [password2, setPassword2] = useState('')
  const [note, setNote] = useState('')
  const [answer, setAnswer] = useState('')
  const [website, setWebsite] = useState('')
  const [form, setForm] = useState<CommentForm | null>(null)
  const loadedAt = useRef(0)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState(false)
  const open = site.signup === 'on'
  const captcha = site.signup_captcha === 'on'

  const refresh = useCallback(async () => {
    setAnswer('')
    try {
      setForm(await api.signupForm())
      loadedAt.current = Date.now()
    } catch (e) {
      setError((e as Error).message)
    }
  }, [])

  useEffect(() => {
    if (open && !me) refresh()
  }, [open, me, refresh])

  if (me) return <div className="message">{me.display_name} としてログイン中です</div>
  if (!open) return <div className="message">このサイトはアカウントの申し込みを受け付けていません</div>

  if (done)
    return (
      <div className="card shadow-sm form-panel">
        <div className="card-header text-center brand-font fs-5">申し込みを受け付けました</div>
        <div className="card-body vstack gap-3">
          <p className="m-0">
            管理者が承認すると、ユーザー名 <strong>{username.trim()}</strong> とパスワードでログインできるようになります。
            承認までしばらくお待ちください。
          </p>
          <p className="muted small m-0">
            このサイトはメールアドレスを預からないため、承認のお知らせは届きません。ときどきログインを試してみてください。
          </p>
          <a className="btn btn-outline-secondary" href="/login" onClick={(e) => (e.preventDefault(), navigate('/login'))}>
            ログイン画面へ
          </a>
        </div>
      </div>
    )

  const mismatch = password2 !== '' && password !== password2

  const submit = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!form || mismatch) return
    setBusy(true)
    setError(null)
    try {
      // 開いたまま長く置いていたら、送る前に画像を新しくして入れ直してもらう
      if (Date.now() - loadedAt.current > FORM_REFRESH_MS) {
        await refresh()
        if (captcha) {
          setError('時間がたったので画像を新しくしました。新しい画像の文字を入力してください')
          return
        }
      }
      await api.signup({
        username: username.trim(),
        display_name: displayName,
        password,
        note,
        token: form.token,
        captcha: answer,
        website,
      })
      setDone(true)
    } catch (err) {
      setError((err as Error).message)
      // トークンは使い捨てなので、失敗したら新しくする（入力した内容は残す）
      refresh()
    } finally {
      setBusy(false)
    }
  }

  return (
    <form className="card shadow-sm form-panel" onSubmit={submit}>
      <div className="card-header text-center brand-font fs-5">アカウントの申し込み</div>
      <div className="card-body vstack gap-3">
        <p className="muted small m-0">管理者が承認してから、ログインできるようになります。</p>
        <label className="form-label mb-0">
          ユーザー名（ログインに使う。英数字と _ - .）
          <input
            className="form-control mt-1"
            value={username}
            maxLength={64}
            onChange={(e) => setUsername(e.target.value)}
            autoComplete="username"
            autoFocus
          />
        </label>
        <label className="form-label mb-0">
          表示名（投稿に出る名前）
          <input
            className="form-control mt-1"
            value={displayName}
            maxLength={NAME_MAX}
            onChange={(e) => setDisplayName(e.target.value)}
            autoComplete="nickname"
          />
        </label>
        <label className="form-label mb-0">
          パスワード（10文字以上）
          <input
            className="form-control mt-1"
            type="password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoComplete="new-password"
          />
        </label>
        <label className="form-label mb-0">
          パスワード（確認）
          <input
            className={`form-control mt-1${mismatch ? ' is-invalid' : ''}`}
            type="password"
            value={password2}
            onChange={(e) => setPassword2(e.target.value)}
            autoComplete="new-password"
          />
          {mismatch && <div className="invalid-feedback">パスワードが一致しません</div>}
        </label>
        <label className="form-label mb-0">
          管理者へのひとこと（任意）
          <textarea
            className="form-control mt-1"
            rows={3}
            maxLength={NOTE_MAX}
            value={note}
            placeholder="どなたか分かるように書いていただくと、承認が早くなります"
            onChange={(e) => setNote(e.target.value)}
          />
        </label>
        {/* 画面には出さない入力欄（機械による送信の目印） */}
        <div className="guest-comment-hp" aria-hidden="true">
          <label>
            Website
            <input tabIndex={-1} autoComplete="off" value={website} onChange={(e) => setWebsite(e.target.value)} />
          </label>
        </div>
        {captcha && (
          <div className="guest-comment-captcha">
            {form?.image ? (
              <img src={form.image} alt="確認用の文字の画像" width={160} height={60} />
            ) : (
              <span className="captcha-placeholder" />
            )}
            <button type="button" className="btn btn-sm btn-link text-decoration-none p-0" onClick={refresh}>
              別の画像
            </button>
            <input
              className="form-control"
              placeholder="画像の文字（大文字・小文字は区別しません）"
              aria-label="画像の文字"
              maxLength={8}
              autoComplete="off"
              autoCapitalize="characters"
              spellCheck={false}
              value={answer}
              onChange={(e) => setAnswer(e.target.value)}
            />
          </div>
        )}
        {error && <p className="error m-0">{error}</p>}
        <button
          type="submit"
          className="btn btn-primary"
          disabled={
            busy || !form || !username.trim() || !displayName.trim() || !password || password !== password2 || (captcha && !answer.trim())
          }
        >
          申し込む
        </button>
        <a className="btn btn-link btn-sm" href="/login" onClick={(e) => (e.preventDefault(), navigate('/login'))}>
          ← ログインに戻る
        </a>
      </div>
    </form>
  )
}
