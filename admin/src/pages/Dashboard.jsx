import React, { useEffect, useState } from 'react'
import { Activity, ArrowUpRight, Cloud, Download, Film, HardDrive, Info, ListChecks, RefreshCw, Sparkles, Trash2, Tv, X, XCircle } from 'lucide-react'
import { api, formatBytes, formatTime } from '../api'
import Badge from '../components/Badge'
import NetworkChart from '../components/NetworkChart'

export default function Dashboard({ onNavigate, toast }) {
  const [status, setStatus] = useState(null)
  const [recentTasks, setRecentTasks] = useState([])
  const [streams, setStreams] = useState([])
  const [clearingCache, setClearingCache] = useState(false)
  const [detailOpen, setDetailOpen] = useState(false)
  const [detailLoading, setDetailLoading] = useState(false)
  const [detailData, setDetailData] = useState(null)
  const [detailItemId, setDetailItemId] = useState(null)

  const openDetail = async (itemId, refresh = false) => {
    setDetailOpen(true)
    setDetailItemId(itemId)
    setDetailLoading(true)
    if (!refresh) setDetailData(null)
    try {
      const data = await api(`/admin/api/streaming/item-info/${itemId}${refresh ? '?refresh=1' : ''}`)
      setDetailData(data)
    } catch (e) {
      toast(e.message, true)
    } finally {
      setDetailLoading(false)
    }
  }

  const load = async () => {
    try {
      const [s, t, a] = await Promise.all([
        api('/admin/api/status'),
        api('/admin/api/tasks'),
        api('/admin/api/streaming/active'),
      ])
      setStatus(s)
      setRecentTasks((t.tasks || []).slice(0, 5))
      setStreams(a.streams || [])
    } catch (e) {
      toast(e.message, true)
    }
  }

  useEffect(() => {
    load()
    const id = setInterval(load, 5000)
    return () => clearInterval(id)
  }, [])

  const clearCache = async () => {
    setClearingCache(true)
    try {
      const res = await api('/admin/api/streaming/cache/clear', { method: 'POST' })
      if (res.chunk_cache) {
        setStatus((prev) => (prev ? { ...prev, chunk_cache: res.chunk_cache } : prev))
      }
      toast('已清空视频分片缓存')
    } catch (e) {
      toast(e.message, true)
    } finally {
      setClearingCache(false)
    }
  }

  const killStream = async (id) => {
    try {
      await api(`/admin/api/streaming/active/${id}`, { method: 'DELETE' })
      toast('已断开连接')
      load()
    } catch (e) {
      toast(e.message, true)
    }
  }

  if (!status) {
    return <div className="py-24 text-center text-xs text-zinc-500">正在加载...</div>
  }

  const qStatus = status.quark_health?.status || (status.cookie_configured ? 'unknown' : 'unconfigured')
  const qLabel =
    qStatus === 'ok'
      ? '已连接'
      : qStatus === 'error'
        ? '连接异常'
        : qStatus === 'unconfigured' || !status.cookie_configured
          ? '未配置'
          : '检测中'
  const qDot =
    qStatus === 'ok'
      ? 'bg-emerald-400'
      : qStatus === 'error'
        ? 'bg-rose-400'
        : 'bg-amber-400'

  const hitRate = `${((status.link_cache?.hit_rate ?? 0) * 100).toFixed(0)}%`
  const cacheStats = status.chunk_cache
  const usedBytes = cacheStats?.used_bytes ?? 0
  const maxBytes = cacheStats?.max_bytes ?? 0
  const usagePct = maxBytes > 0 ? Math.min(100, (usedBytes / maxBytes) * 100) : 0
  const chunkHitRatePct = ((cacheStats?.hit_rate ?? 0) * 100).toFixed(1)
  const uptimeMin = Math.floor(status.uptime_secs / 60)
  const uptimeStr = uptimeMin >= 60 ? `${Math.floor(uptimeMin / 60)}h ${uptimeMin % 60}m` : `${uptimeMin}m`

  const stats = [
    {
      label: '夸克连接',
      value: qLabel,
      sub: status.quark_health?.message || (qStatus === 'ok' ? '连接正常' : qStatus === 'unconfigured' ? '请前往夸克设置配置 Cookie' : '正在验证连通性'),
      icon: Cloud,
      dot: qDot,
    },
    {
      label: '活跃代理流',
      value: streams.length,
      sub: `直链缓存 ${status.link_cache?.entries ?? 0} 条 · 命中率 ${hitRate}`,
      icon: Activity,
      dot: streams.length > 0 ? 'bg-violet-400 animate-pulse' : 'bg-zinc-600',
    },
    {
      label: '剧集 / 分集',
      value: `${status.counts.series} · ${status.counts.episodes}`,
      sub: `${status.counts.libraries} 个媒体库`,
      icon: Tv,
      dot: 'bg-indigo-400',
    },
    {
      label: '电影',
      value: status.counts.movies,
      sub: `运行时长 ${uptimeStr}`,
      icon: Film,
      dot: 'bg-cyan-400',
    },
  ]

  return (
    <div className="space-y-7">
      <div className="flex flex-wrap items-end justify-between gap-4">
        <div>
          <h2 className="text-2xl font-semibold tracking-tight">{status.server_name}</h2>
          <p className="mt-1 text-xs text-zinc-500">
            <span className="font-mono">{status.server_id.slice(0, 12)}</span>
          </p>
        </div>
        <div className="flex gap-2">
          <button onClick={() => onNavigate('save')} className="btn-primary text-xs">
            <Download className="h-3.5 w-3.5" /> 链接转存
          </button>
          <button onClick={() => onNavigate('libraries')} className="btn-sec text-xs">
            <Sparkles className="h-3.5 w-3.5" /> 媒体库与刮削
          </button>
          <button onClick={load} className="btn-sec px-2.5">
            <RefreshCw className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4">
        {stats.map((s) => {
          const Icon = s.icon
          return (
            <div key={s.label} className="card group transition hover:border-white/[0.13]">
              <div className="flex items-center justify-between">
                <span className="flex items-center gap-2 text-xs text-zinc-400">
                  <span className={`h-1.5 w-1.5 rounded-full ${s.dot}`} />
                  {s.label}
                </span>
                <Icon className="h-4 w-4 text-zinc-500 transition group-hover:text-zinc-300" />
              </div>
              <div className="mt-3 text-2xl font-semibold tracking-tight tabular-nums text-zinc-100">
                {s.value}
              </div>
              <div className="mt-1 truncate text-xs text-zinc-500">{s.sub}</div>
            </div>
          )
        })}
      </div>

      <NetworkChart />

      <div className="card space-y-4">
        <div className="flex items-center justify-between gap-3">
          <h3 className="flex items-center gap-2 text-sm font-semibold">
            <HardDrive className="h-4 w-4 text-violet-400" /> 分片缓存状态
          </h3>
          <button
            onClick={clearCache}
            disabled={clearingCache || usedBytes === 0}
            className="btn-sec px-2.5 py-1 text-xs disabled:opacity-50"
          >
            <Trash2 className="h-3.5 w-3.5" /> 清空视频缓存
          </button>
        </div>
        <div className="space-y-1.5">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-zinc-300">
            <span>
              已用 <span className="font-mono text-violet-300">{formatBytes(usedBytes)}</span> /{' '}
              <span className="font-mono text-zinc-400">{maxBytes > 0 ? formatBytes(maxBytes) : '已关闭'}</span>
              {cacheStats ? ` · ${cacheStats.entries} 块` : ''}
            </span>
            <span className="text-zinc-400">
              命中率 <span className="font-mono text-emerald-300">{chunkHitRatePct}%</span>
              {cacheStats ? ` (${cacheStats.hits} 命中 / ${cacheStats.misses} 未命中)` : ''}
            </span>
          </div>
          <div className="h-2 w-full overflow-hidden rounded-full bg-white/[0.06]">
            <div
              className="h-full rounded-full bg-gradient-to-r from-violet-500 to-fuchsia-500 transition-all duration-300"
              style={{ width: `${usagePct}%` }}
            />
          </div>
        </div>
      </div>

      <div className="card">
        <div className="mb-3 flex items-center justify-between">
          <h3 className="flex items-center gap-2 text-sm font-semibold">
            <Activity className="h-4 w-4 text-violet-400" /> 当前活跃连接 ({streams.length})
          </h3>
          <button onClick={load} className="btn-sec px-2.5 py-1 text-xs">
            <RefreshCw className="h-3.5 w-3.5" /> 刷新
          </button>
        </div>
        <div className="overflow-x-auto">
          <table className="w-full text-left text-sm">
            <thead className="border-b border-white/[0.07] text-xs text-zinc-400">
              <tr>
                <th className="py-2 pr-3">片名</th>
                <th className="min-w-[240px] py-2 pr-4">读取 / 缓存进度</th>
                <th className="py-2 pr-3">客户端 IP</th>
                <th className="py-2 pr-3">客户端 UA</th>
                <th className="py-2 text-right">操作</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-white/[0.06]">
              {streams.map((s) => {
                const total = s.file_size || 0
                const start = s.range_start || 0
                const sent = s.bytes_sent || 0
                const readEnd = total > 0 ? Math.min(total, start + sent) : start + sent
                const readLeftPct = total > 0 ? (start / total) * 100 : 0
                const readWidthPct = total > 0 ? Math.max(sent > 0 ? 0.6 : 0, ((readEnd - start) / total) * 100) : 0
                const cachedRanges = s.cached_ranges || []
                const cachedBytes = s.cached_bytes || 0
                const posPct = total > 0 ? ((readEnd / total) * 100).toFixed(1) : null
                return (
                  <tr key={s.id}>
                    <td className="max-w-[220px] truncate py-2.5 pr-3 font-medium" title={s.item_name}>{s.item_name}</td>
                    <td className="py-2.5 pr-4">
                      {total > 0 ? (
                        <div className="space-y-1" title={s.range ? `Range: ${s.range}` : 'full'}>
                          <div className="relative h-2 w-full overflow-hidden rounded-full bg-white/[0.07]">
                            {cachedRanges.map(([cs, ce], idx) => {
                              const left = Math.min(100, (cs / total) * 100)
                              const width = Math.max(0.5, Math.min(100 - left, ((ce - cs) / total) * 100))
                              return (
                                <div
                                  key={idx}
                                  className="absolute inset-y-0 bg-emerald-400/35"
                                  style={{ left: `${left}%`, width: `${width}%` }}
                                />
                              )
                            })}
                            <div
                              className="absolute inset-y-0 rounded-full bg-violet-400 transition-all duration-300"
                              style={{ left: `${Math.min(100, readLeftPct)}%`, width: `${Math.min(100 - readLeftPct, readWidthPct)}%` }}
                            />
                          </div>
                          <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] tabular-nums text-zinc-400">
                            <span>
                              <span className="inline-block h-1.5 w-1.5 rounded-full bg-violet-400 align-middle mr-1" />
                              已读 <span className="text-violet-300">{formatBytes(sent)}</span>
                              <span className="mx-1.5 text-zinc-600">·</span>
                              <span className="inline-block h-1.5 w-1.5 rounded-full bg-emerald-400/70 align-middle mr-1" />
                              缓存 <span className="text-emerald-300">{formatBytes(cachedBytes)}</span>
                            </span>
                            <span className="text-zinc-500">{posPct}% / {formatBytes(total)}</span>
                          </div>
                        </div>
                      ) : (
                        <span className="text-xs text-violet-300">已传输 {formatBytes(sent)}</span>
                      )}
                    </td>
                    <td className="whitespace-nowrap py-2.5 pr-3 font-mono text-xs text-zinc-300">{s.client_ip || '-'}</td>
                    <td className="max-w-[200px] truncate py-2.5 pr-3 text-xs text-zinc-500" title={s.user_agent}>{s.user_agent}</td>
                    <td className="py-2.5 text-right">
                      <div className="inline-flex items-center gap-1.5">
                        <button
                          onClick={() => openDetail(s.item_id)}
                          className="btn-sec px-2.5 py-1 text-xs"
                        >
                          <Info className="h-3.5 w-3.5" /> 明细
                        </button>
                        <button onClick={() => killStream(s.id)} className="btn-danger px-2.5 py-1 text-xs">
                          <XCircle className="h-3.5 w-3.5" /> 断开
                        </button>
                      </div>
                    </td>
                  </tr>
                )
              })}
              {streams.length === 0 && (
                <tr><td colSpan={5} className="py-8 text-center text-xs text-zinc-500">当前无活跃流</td></tr>
              )}
            </tbody>
          </table>
        </div>
      </div>

      <div className="card">
        <div className="mb-4 flex items-center justify-between">
          <h3 className="flex items-center gap-2 text-sm font-semibold">
            <ListChecks className="h-4 w-4 text-violet-400" /> 近期后台任务
            {status.running_tasks > 0 && <Badge tone="info">{status.running_tasks} 运行中</Badge>}
          </h3>
          <button onClick={() => onNavigate('tasks')} className="flex items-center gap-1 text-xs text-zinc-400 hover:text-white">
            查看全部 <ArrowUpRight className="h-3.5 w-3.5" />
          </button>
        </div>
        {recentTasks.length === 0 ? (
          <div className="py-10 text-center text-xs text-zinc-500">暂无任务记录</div>
        ) : (
          <div className="divide-y divide-white/[0.06]">
            {recentTasks.map((t) => (
              <div
                key={t.id}
                onClick={() => onNavigate('tasks')}
                className="flex cursor-pointer items-center justify-between gap-3 py-2.5 text-sm transition hover:bg-white/[0.02] -mx-2 px-2 rounded-lg"
              >
                <div className="min-w-0">
                  <div className="truncate font-medium text-zinc-200">{t.title}</div>
                  <div className="truncate text-xs text-zinc-500">
                    {t.status === 'running' ? t.current_step : t.error_message || t.summary || '—'}
                  </div>
                </div>
                <div className="flex shrink-0 items-center gap-3">
                  <span className="hidden text-xs text-zinc-600 sm:inline">{formatTime(t.created_at).slice(5)}</span>
                  <Badge tone={t.status === 'done' ? 'ok' : t.status === 'failed' ? 'err' : t.status === 'running' ? 'info' : 'muted'}>
                    {t.status === 'running' ? '运行中' : t.status === 'done' ? '完成' : t.status === 'failed' ? '失败' : t.status}
                  </Badge>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>

      {detailOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
          onClick={() => setDetailOpen(false)}
        >
          <div
            className="max-h-[85vh] w-full max-w-2xl overflow-y-auto rounded-2xl border border-white/[0.1] bg-zinc-950 p-5 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="mb-4 flex items-center justify-between gap-3">
              <div className="min-w-0">
                <h3 className="truncate text-base font-semibold text-zinc-100">
                  {detailData?.item?.name || '媒体文件明细'}
                </h3>
                {detailData?.item?.virtual_path && (
                  <p className="mt-0.5 truncate font-mono text-[11px] text-zinc-500" title={detailData.item.virtual_path}>
                    {detailData.item.virtual_path}
                  </p>
                )}
              </div>
              <div className="flex shrink-0 items-center gap-2">
                {detailItemId && (
                  <button
                    onClick={() => openDetail(detailItemId, true)}
                    disabled={detailLoading}
                    className="btn-sec px-2.5 py-1 text-xs disabled:opacity-50"
                  >
                    <RefreshCw className={`h-3.5 w-3.5 ${detailLoading ? 'animate-spin' : ''}`} /> 重新探测
                  </button>
                )}
                <button
                  onClick={() => setDetailOpen(false)}
                  className="rounded-lg p-1.5 text-zinc-400 hover:bg-white/[0.06] hover:text-white"
                >
                  <X className="h-4 w-4" />
                </button>
              </div>
            </div>

            {detailLoading && !detailData ? (
              <div className="py-12 text-center text-xs text-zinc-500">正在探测媒体流信息...</div>
            ) : detailData ? (
              <div className="space-y-4 text-xs">
                <div className="grid grid-cols-2 gap-2 rounded-xl border border-white/[0.06] bg-white/[0.02] p-3 sm:grid-cols-4">
                  <div>
                    <div className="text-zinc-500">容器格式</div>
                    <div className="mt-0.5 font-mono uppercase text-zinc-200">{detailData.item.container || '-'}</div>
                  </div>
                  <div>
                    <div className="text-zinc-500">文件大小</div>
                    <div className="mt-0.5 font-mono text-zinc-200">{formatBytes(detailData.item.file_size || 0)}</div>
                  </div>
                  <div>
                    <div className="text-zinc-500">时长</div>
                    <div className="mt-0.5 font-mono text-zinc-200">
                      {detailData.item.duration_ms > 0
                        ? `${Math.floor(detailData.item.duration_ms / 60000)}m ${Math.floor((detailData.item.duration_ms % 60000) / 1000)}s`
                        : '-'}
                    </div>
                  </div>
                  <div>
                    <div className="text-zinc-500">探测时间</div>
                    <div className="mt-0.5 font-mono text-zinc-200">
                      {detailData.probed_at ? formatTime(detailData.probed_at).slice(5) : '未探测'}
                    </div>
                  </div>
                </div>

                {detailData.probe_error && (
                  <div className="rounded-lg border border-amber-500/20 bg-amber-500/10 px-3 py-2 text-amber-200">
                    探测提示：{detailData.probe_error}
                  </div>
                )}

                {(() => {
                  const all = detailData.streams || []
                  const videos = all.filter((x) => x.codec_type === 'video')
                  const audios = all.filter((x) => x.codec_type === 'audio')
                  const subs = all.filter((x) => x.codec_type === 'subtitle')
                  const extSubs = detailData.external_subtitles || []
                  const defIdx = detailData.default_audio_index
                  return (
                    <>
                      <div className="space-y-1.5">
                        <div className="font-semibold text-zinc-300">视频轨 ({videos.length})</div>
                        {videos.length === 0 ? (
                          <div className="text-zinc-500">无探测数据</div>
                        ) : (
                          videos.map((v) => (
                            <div key={v.index} className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-white/[0.06] bg-white/[0.02] px-3 py-2">
                              <span className="font-mono text-zinc-200">
                                #{v.index} · {v.codec_name.toUpperCase()}
                                {v.profile ? ` (${v.profile})` : ''}
                              </span>
                              <span className="text-zinc-400">
                                {v.width && v.height ? `${v.width}×${v.height}` : ''}
                                {v.pix_fmt ? ` · ${v.pix_fmt}` : ''}
                              </span>
                            </div>
                          ))
                        )}
                      </div>

                      <div className="space-y-1.5">
                        <div className="font-semibold text-zinc-300">音轨 ({audios.length})</div>
                        {audios.length === 0 ? (
                          <div className="text-zinc-500">无探测数据</div>
                        ) : (
                          audios.map((a) => {
                            const isPref = defIdx === a.index
                            return (
                              <div
                                key={a.index}
                                className={`flex flex-wrap items-center justify-between gap-2 rounded-lg border px-3 py-2 ${
                                  isPref
                                    ? 'border-emerald-500/30 bg-emerald-500/10'
                                    : 'border-white/[0.06] bg-white/[0.02]'
                                }`}
                              >
                                <div className="flex flex-wrap items-center gap-2">
                                  <span className="font-mono text-zinc-200">
                                    #{a.index} · {a.codec_name.toUpperCase()}
                                  </span>
                                  {a.channels && <span className="text-zinc-400">{a.channels}ch</span>}
                                  {a.sample_rate && <span className="text-zinc-400">{a.sample_rate}Hz</span>}
                                  {a.language && <span className="text-zinc-500">{a.language}</span>}
                                  {a.title && <span className="text-zinc-400">· {a.title}</span>}
                                </div>
                                <div className="flex items-center gap-1.5">
                                  {a.is_default && <Badge tone="muted">容器默认</Badge>}
                                  {isPref && <Badge tone="ok">默认音轨</Badge>}
                                </div>
                              </div>
                            )
                          })
                        )}
                      </div>

                      <div className="space-y-1.5">
                        <div className="font-semibold text-zinc-300">
                          字幕（内封 {subs.length} / 外挂 {extSubs.length}）
                        </div>
                        {subs.length === 0 && extSubs.length === 0 ? (
                          <div className="text-zinc-500">无字幕</div>
                        ) : (
                          <div className="space-y-1">
                            {subs.map((s) => (
                              <div key={`i-${s.index}`} className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-white/[0.06] bg-white/[0.02] px-3 py-1.5">
                                <span className="font-mono text-zinc-200">
                                  #{s.index} · {s.codec_name.toUpperCase()}
                                  {s.language ? ` · ${s.language}` : ''}
                                  {s.title ? ` · ${s.title}` : ''}
                                </span>
                                <Badge tone="muted">内封</Badge>
                              </div>
                            ))}
                            {extSubs.map((s) => (
                              <div key={`e-${s.id}`} className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-white/[0.06] bg-white/[0.02] px-3 py-1.5">
                                <span className="truncate font-mono text-zinc-200">
                                  {s.codec?.toUpperCase()} · {s.language || 'und'} · {s.title || s.file_name}
                                </span>
                                <Badge tone="info">外挂</Badge>
                              </div>
                            ))}
                          </div>
                        )}
                      </div>
                    </>
                  )
                })()}
              </div>
            ) : (
              <div className="py-10 text-center text-xs text-zinc-500">暂无数据</div>
            )}
          </div>
        </div>
      )}
    </div>
  )
}
