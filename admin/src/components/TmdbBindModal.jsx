import React, { useEffect, useState } from 'react'
import { ArrowLeft, Check, Film, Loader2, Lock, Search, X } from 'lucide-react'
import { api } from '../api'
import Badge from './Badge'

export default function TmdbBindModal({ item, onClose, onBound, toast }) {
  const [query, setQuery] = useState('')
  const [mediaType, setMediaType] = useState('tv')
  const [year, setYear] = useState('')
  const [lock, setLock] = useState(true)
  const [results, setResults] = useState([])
  const [loading, setLoading] = useState(false)
  const [binding, setBinding] = useState(false)
  const [manualId, setManualId] = useState('')

  // Step 2: optional season picker for TV shows
  const [pickedShow, setPickedShow] = useState(null)
  const [seasons, setSeasons] = useState([])
  const [loadingSeasons, setLoadingSeasons] = useState(false)
  const [selectedSeason, setSelectedSeason] = useState('auto') // 'auto' or string number

  useEffect(() => {
    if (!item) return
    const mt = item.item_type === 'Movie' ? 'movie' : 'tv'
    // Strip trailing season digits like "神探狄仁杰3" when pre-filling search
    const cleanQ = (item.name || '').replace(/(\d{1,2})$/, '').trim() || item.name || ''
    setQuery(cleanQ)
    setMediaType(mt)
    setYear('')
    setManualId(item.tmdb_id || '')
    setResults([])
    setPickedShow(null)
    setSeasons([])
    setSelectedSeason('auto')
    doSearch(cleanQ, mt, '')
  }, [item])

  const doSearch = async (q = query, mt = mediaType, y = year) => {
    if (!q.trim()) return
    setLoading(true)
    try {
      const params = new URLSearchParams({ q: q.trim(), type: mt })
      if (y.trim()) params.set('year', y.trim())
      const r = await api(`/admin/api/metadata/search?${params.toString()}`)
      setResults(r.results || [])
    } catch (e) {
      toast(e.message, true)
    } finally {
      setLoading(false)
    }
  }

  const chooseCandidate = async (r) => {
    if (mediaType === 'movie') {
      return confirmBind(r.id, null)
    }
    setPickedShow(r)
    setSelectedSeason('auto')
    setLoadingSeasons(true)
    try {
      const res = await api(`/admin/api/metadata/tv/${r.id}/seasons`)
      setSeasons(res.seasons || [])
    } catch (e) {
      toast(`加载季列表失败：${e.message}`, true)
      setSeasons([])
    } finally {
      setLoadingSeasons(false)
    }
  }

  const confirmBind = async (tmdbId, seasonOverride) => {
    setBinding(true)
    try {
      await api(`/admin/api/items/${item.id}/bind`, {
        method: 'POST',
        body: JSON.stringify({
          tmdb_id: String(tmdbId),
          media_type: mediaType,
          lock,
          season_override: seasonOverride,
        }),
      })
      toast(
        `已关联 TMDB #${tmdbId}${seasonOverride !== null ? ` (第 ${seasonOverride} 季)` : ''}${lock ? ' 并锁定' : ''}`
      )
      onBound()
      onClose()
    } catch (e) {
      toast(e.message, true)
    } finally {
      setBinding(false)
    }
  }

  if (!item) return null

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/80 p-4 backdrop-blur-md">
      <div className="flex max-h-[90vh] w-full max-w-3xl flex-col rounded-2xl border border-white/[0.1] bg-panel shadow-2xl">
        <div className="flex items-center justify-between border-b border-white/[0.06] px-5 py-4">
          <div className="min-w-0">
            <h3 className="truncate text-base font-semibold tracking-tight">
              {pickedShow ? `选择映射季号 · ${pickedShow.title}` : '搜索并关联 TMDB 元数据'}
            </h3>
            <p className="truncate text-xs text-zinc-400">
              {item.name} · {item.virtual_path}
              {item.item_type === 'Series' ? ` · 本地 ${item.episode_count || 0} 集` : ''}
            </p>
          </div>
          <button onClick={onClose} className="rounded-lg p-1.5 text-zinc-400 hover:bg-white/[0.06] hover:text-white">
            <X className="h-5 w-5" />
          </button>
        </div>

        {pickedShow ? (
          <>
            <div className="flex-1 overflow-y-auto p-5">
              <p className="mb-3 text-xs text-zinc-400">
                如果网盘文件名写的是 <code className="text-zinc-200">S01E01</code> 但实际属于该剧的后续季（如《神探狄仁杰3》），请直接选择对应的 TMDB 季：
              </p>
              {loadingSeasons ? (
                <div className="flex h-44 items-center justify-center text-zinc-400">
                  <Loader2 className="mr-2 h-5 w-5 animate-spin" /> 正在获取季列表...
                </div>
              ) : (
                <div className="space-y-2">
                  <label
                    className={`flex cursor-pointer items-center justify-between rounded-xl border p-3.5 transition ${
                      selectedSeason === 'auto'
                        ? 'border-violet-500/60 bg-violet-500/10'
                        : 'border-white/[0.07] bg-zinc-950/50 hover:border-white/[0.15]'
                    }`}
                  >
                    <div className="flex items-center gap-3">
                      <input
                        type="radio"
                        name="season"
                        checked={selectedSeason === 'auto'}
                        onChange={() => setSelectedSeason('auto')}
                        className="accent-violet-500"
                      />
                      <div>
                        <div className="text-sm font-medium">自动推断（推荐）</div>
                        <div className="text-xs text-zinc-400">根据目录年份、集数与季号线索自动匹配 TMDB 季</div>
                      </div>
                    </div>
                  </label>
                  {seasons.map((s) => {
                    const epMatch = item.episode_count > 0 && s.episode_count === item.episode_count
                    const val = String(s.season_number)
                    return (
                      <label
                        key={s.season_number}
                        className={`flex cursor-pointer items-center justify-between rounded-xl border p-3.5 transition ${
                          selectedSeason === val
                            ? 'border-violet-500/60 bg-violet-500/10'
                            : 'border-white/[0.07] bg-zinc-950/50 hover:border-white/[0.15]'
                        }`}
                      >
                        <div className="flex items-center gap-3">
                          <input
                            type="radio"
                            name="season"
                            checked={selectedSeason === val}
                            onChange={() => setSelectedSeason(val)}
                            className="accent-violet-500"
                          />
                          <div>
                            <div className="flex items-center gap-2 text-sm font-medium">
                              <span>
                                S{String(s.season_number).padStart(2, '0')} · {s.name || `第 ${s.season_number} 季`}
                              </span>
                              {epMatch && <Badge tone="ok">集数精确匹配</Badge>}
                            </div>
                            <div className="text-xs text-zinc-400">
                              {s.air_date ? s.air_date.slice(0, 4) : '未知年份'} · {s.episode_count} 集
                            </div>
                          </div>
                        </div>
                      </label>
                    )
                  })}
                </div>
              )}
            </div>
            <div className="flex items-center justify-between border-t border-white/[0.06] px-5 py-3.5">
              <button onClick={() => setPickedShow(null)} className="btn-sec">
                <ArrowLeft className="h-4 w-4" /> 返回搜索
              </button>
              <button
                onClick={() =>
                  confirmBind(pickedShow.id, selectedSeason === 'auto' ? null : Number(selectedSeason))
                }
                disabled={binding}
                className="btn-primary px-5"
              >
                {binding ? <Loader2 className="h-4 w-4 animate-spin" /> : <Check className="h-4 w-4" />}
                确认绑定
              </button>
            </div>
          </>
        ) : (
          <>
            <div className="border-b border-white/[0.06] p-4">
              <form
                onSubmit={(e) => {
                  e.preventDefault()
                  doSearch()
                }}
                className="flex flex-wrap gap-2"
              >
                <input
                  className="input min-w-[200px] flex-1"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder="输入片名搜索 TMDB（如：神探狄仁杰）..."
                />
                <select className="input w-28" value={mediaType} onChange={(e) => setMediaType(e.target.value)}>
                  <option value="tv">剧集 (TV)</option>
                  <option value="movie">电影</option>
                </select>
                <input
                  className="input w-24"
                  value={year}
                  onChange={(e) => setYear(e.target.value)}
                  placeholder="首播年"
                />
                <button type="submit" disabled={loading} className="btn-primary">
                  {loading ? <Loader2 className="h-4 w-4 animate-spin" /> : <Search className="h-4 w-4" />} 搜索
                </button>
              </form>

              <div className="mt-3 flex flex-wrap items-center justify-between gap-2 text-xs">
                <label className="flex cursor-pointer items-center gap-1.5 text-zinc-300">
                  <input
                    type="checkbox"
                    checked={lock}
                    onChange={(e) => setLock(e.target.checked)}
                    className="accent-violet-500"
                  />
                  <Lock className="h-3.5 w-3.5 text-amber-400" /> 绑定后锁定元数据
                </label>
                <div className="flex items-center gap-1.5">
                  <input
                    className="input w-32 py-1 text-xs"
                    value={manualId}
                    onChange={(e) => setManualId(e.target.value)}
                    placeholder="或填 TMDB ID"
                  />
                  <button
                    onClick={() => chooseCandidate({ id: manualId.trim(), title: `TMDB #${manualId.trim()}` })}
                    disabled={!manualId.trim() || binding}
                    className="btn-sec py-1 text-xs"
                  >
                    下一步
                  </button>
                </div>
              </div>
            </div>

            <div className="flex-1 overflow-y-auto p-4">
              {loading ? (
                <div className="flex h-48 items-center justify-center text-zinc-400">
                  <Loader2 className="mr-2 h-5 w-5 animate-spin" /> 正在搜索 TMDB...
                </div>
              ) : results.length === 0 ? (
                <div className="flex h-48 flex-col items-center justify-center text-sm text-zinc-500">
                  <Film className="mb-2 h-8 w-8 opacity-40" />
                  暂无匹配结果，可尝试去掉续集数字或年份后重试
                </div>
              ) : (
                <div className="space-y-2.5">
                  {results.map((r) => (
                    <div
                      key={r.id}
                      className="flex gap-4 rounded-xl border border-white/[0.06] bg-zinc-950/60 p-3 transition hover:border-white/[0.15]"
                    >
                      <div className="h-28 w-20 shrink-0 overflow-hidden rounded-lg bg-zinc-900">
                        {r.poster_path ? (
                          <img
                            src={`https://image.tmdb.org/t/p/w185${r.poster_path}`}
                            alt={r.title}
                            className="h-full w-full object-cover"
                          />
                        ) : (
                          <div className="flex h-full items-center justify-center text-zinc-700">
                            <Film className="h-6 w-6" />
                          </div>
                        )}
                      </div>
                      <div className="flex min-w-0 flex-1 flex-col justify-between">
                        <div>
                          <div className="flex items-start justify-between gap-2">
                            <div className="min-w-0">
                              <h4 className="truncate font-semibold text-zinc-100">{r.title}</h4>
                              <p className="truncate text-xs text-zinc-400">
                                {r.original_title && r.original_title !== r.title ? `${r.original_title} · ` : ''}
                                {r.release_date ? r.release_date.slice(0, 4) : '未知年份'} · TMDB #{r.id}
                              </p>
                            </div>
                            <button
                              onClick={() => chooseCandidate(r)}
                              disabled={binding}
                              className="btn-primary shrink-0 px-3 py-1.5 text-xs"
                            >
                              {mediaType === 'tv' ? '选择并设季' : '选择并绑定'}
                            </button>
                          </div>
                          <p className="mt-1.5 line-clamp-3 text-xs leading-relaxed text-zinc-400">
                            {r.overview || '暂无简介'}
                          </p>
                        </div>
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </>
        )}
      </div>
    </div>
  )
}
