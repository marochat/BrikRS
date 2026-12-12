import { useEffect, useMemo, useState } from 'react'
import { api, type SecuritySummary } from '../../api'
import { eachDay } from '../../time'
import { DailyChart, MeterList, StatTile } from './Charts'

const KIND_LABEL: Record<string, string> = {
  scan: 'よく狙われるパス',
  traversal: 'さかのぼり',
  injection: '攻撃らしい値',
  '4xx_burst': '4xx の連続',
  token_fail: 'トークンの当て推量',
  oauth_client: 'OAuth クライアントの認証失敗',
  csrf: 'CSRF トークンの不一致',
  cross_site: '他のサイトからの送信',
  captcha: 'CAPTCHA の不正',
  server_error: 'サーバーエラー（5xx）',
  targeted: 'BrikRS を狙った探り',
  slow: '遅い応答',
}

const kindLabel = (k: string) => KIND_LABEL[k] ?? k
const fmt = (iso: string) => new Date(iso).toLocaleString('ja-JP')

/**
 * 不審なアクセス（ROADMAP 段階9-3）：件数の推移、種類、よく狙われるパス、IP ごと（ログインの記録と突き合わせ）、最近の記録。
 * パス・User-Agent は送ってきた人が自由に書ける値なので、リンクにせずテキストとしてだけ出す
 */
export default function SecurityPanel({ days }: { days: number }) {
  const [data, setData] = useState<SecuritySummary | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    setData(null)
    setError(null)
    api.securitySummary(days).then(setData).catch((e) => setError(e.message))
  }, [days])

  const chart = useMemo(() => {
    if (!data) return null
    const byDate = new Map(data.daily.map((d) => [d.date, d.hits]))
    const ds = eachDay(data.start_date, data.end_date)
    return { days: ds, series: [{ label: '不審なアクセス', color: 'var(--series-3)', values: ds.map((d) => byDate.get(d) ?? 0) }] }
  }, [data])

  if (error) return <p className="error">{error}</p>
  if (!data || !chart) return <p className="muted">読み込み中…</p>

  return (
    <div className="vstack gap-4">
      <div className="row g-2">
        <StatTile label="件数" value={data.total_hits} />
        <StatTile label="IP" value={data.unique_ips} />
        <StatTile
          label="想定外の応答"
          value={data.unexpected}
          note="5xx を返した記録と、よく狙われるパス・さかのぼりに 2xx・3xx を返した記録（0 が正常）"
        />
      </div>

      {data.unexpected > 0 && (
        <p className="m-0">
          <span className="badge badge-critical">⚠ 想定外の応答</span>{' '}
          5xx を返した記録か、断るはずのリクエストを通した記録があります。BrikRS 側の問題かもしれないので、下の「最近の記録」で確認してください。
          手元のサーバーで確かめるには <code>brikrs security export</code> と <code>brikrs security replay</code> が使えます。
        </p>
      )}

      <section className="card shadow-sm">
        <div className="card-header brand-font">日別の不審なアクセス</div>
        <div className="card-body">
          <DailyChart title="日別の不審なアクセス" days={chart.days} series={chart.series} kind="bar" />
        </div>
      </section>

      <div className="row g-3">
        <section className="col-lg-5">
          <div className="card shadow-sm h-100">
            <div className="card-header brand-font">種類</div>
            <div className="card-body">
              <MeterList
                color="var(--series-3)"
                empty="記録はありません"
                items={data.by_kind.map((k) => ({
                  key: k.kind,
                  label: kindLabel(k.kind),
                  title: `${k.hits.toLocaleString()} 件（IP ${k.ips.toLocaleString()}）`,
                  value: k.hits,
                }))}
              />
            </div>
          </div>
        </section>
        <section className="col-lg-7">
          <div className="card shadow-sm h-100">
            <div className="card-header brand-font">よく狙われるパス</div>
            <div className="card-body">
              <MeterList
                color="var(--series-3)"
                empty="記録はありません"
                items={data.top_paths.map((p) => ({
                  key: p.path,
                  label: <span className="font-monospace">{p.path}</span>,
                  title: p.path,
                  value: p.hits,
                }))}
              />
            </div>
          </div>
        </section>
      </div>

      <section className="card shadow-sm">
        <div className="card-header brand-font">IP ごと</div>
        <div className="card-body p-0">
          {data.top_ips.length === 0 ? (
            <p className="muted small m-3">記録はありません</p>
          ) : (
            <div className="table-responsive">
              <table className="table table-sm table-hover align-middle mb-0 monitor-table">
                <thead>
                  <tr>
                    <th>IP アドレス</th>
                    <th className="text-end">件数</th>
                    <th>種類</th>
                    <th className="text-end">ログインの失敗</th>
                    <th className="text-end">ログインの成功</th>
                    <th>最後</th>
                    <th></th>
                  </tr>
                </thead>
                <tbody>
                  {data.top_ips.map((r) => (
                    <tr key={r.ip}>
                      <td className="font-monospace">{r.ip}</td>
                      <td className="text-end">{r.hits.toLocaleString()}</td>
                      <td className="text-nowrap">{r.kinds.map(kindLabel).join('・')}</td>
                      <td className="text-end">{r.login_failures.toLocaleString()}</td>
                      <td className="text-end">{r.login_successes.toLocaleString()}</td>
                      <td className="text-nowrap">{fmt(r.last_at)}</td>
                      <td className="text-nowrap">
                        {r.login_successes > 0 ? (
                          <span className="badge badge-critical" title="不審なアクセスをした IP から、ログインに成功している">
                            ⚠ ログイン成功あり
                          </span>
                        ) : (
                          r.login_failures > 0 && (
                            <span className="badge badge-critical" title="不審なアクセスをした IP が、ログインも試している">
                              ⚠ ログインも試行
                            </span>
                          )
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </section>

      <section className="card shadow-sm">
        <div className="card-header brand-font">最近の記録</div>
        <div className="card-body p-0">
          {data.recent.length === 0 ? (
            <p className="muted small m-3">記録はありません</p>
          ) : (
            <div className="table-responsive">
              <table className="table table-sm align-middle mb-0 monitor-table">
                <thead>
                  <tr>
                    <th>最後</th>
                    <th>IP アドレス</th>
                    <th>種類</th>
                    <th className="text-end">件数</th>
                    <th className="text-end">応答</th>
                    <th>パスの例</th>
                    <th>User-Agent</th>
                  </tr>
                </thead>
                <tbody>
                  {data.recent.map((r, i) => (
                    <tr key={i}>
                      <td className="text-nowrap" title={`最初 ${fmt(r.first_at)}`}>
                        {fmt(r.last_at)}
                      </td>
                      <td className="font-monospace">{r.ip}</td>
                      <td className="text-nowrap">{kindLabel(r.kind)}</td>
                      <td className="text-end">{r.hits.toLocaleString()}</td>
                      <td className="text-end text-nowrap">
                        {r.unexpected ? <span className="badge badge-critical">⚠ {r.status}</span> : r.status}
                      </td>
                      <td className="monitor-ua font-monospace" title={r.path}>
                        {r.path}
                      </td>
                      <td className="monitor-ua" title={r.user_agent ?? ''}>
                        {r.user_agent}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </section>
      <p className="muted small m-0">
        どのページにも当たらないリクエストのうち、よく狙われるパス（/.env・/wp-login.php・*.php など）・ディレクトリをさかのぼる手口・
        攻撃らしい値を含むもの（応答は 404）と、同じ IP からの 401・403・404・405 が5分に30回を超えたもの（4xx の連続）、
        API トークン・OAuth クライアントの当て推量、CSRF トークンの不一致、他のサイトからの送信、CAPTCHA の不正、5xx の応答、
        BrikRS 固有の入口（/api/v1/・/mcp・/oauth/ など）への 4xx、1秒を超えた GET を記録しています。
        自動では止めません（止めるのはリバースプロキシの役目）。同じ IP・種類は1分ごとに1行にまとめ、パスはその中の1つを例として残します。
        記録は一定期間（既定 180日）で自動的に削除されます。
      </p>
    </div>
  )
}
