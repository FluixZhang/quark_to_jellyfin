import React, { useEffect, useState } from 'react'
import { Check, Film, Loader2, Lock, RefreshCw, Save, X } from 'lucide-react'
import { api } from '../api'

export default function EpisodeEditModal({ episode, seriesTmdbId, onClose, onSaved, toast }) {
  const [seasonNum, setSeasonNum] = useState(1)
  const [epNum, setEpNum] = useState('')
  const [epEndNum, setEpEndNum] = useState('')
  const [name, setName] = useState('')
  const [premiereDate, setPremiereDate] = useState('')
  const [overview, setOverview] = useState('')
  const [stillPath, setStillPath] = useState('')
  const [locked, setLocked] = useState(true)
  const [saving, setSaving] = useState(false)

  // TMDB episode picker
  const [tmdbSeason, setTmdbSeason] = useState(1)
  const [tmdbEps, setTmdbEps] = useState([])
  const [loadingTmdb, setLoadingTmdb] = useState(false)

  useEffect(() => {
    if (!episode) return
    const sn = episode.season_number ?? 1
    setSeasonNum(sn)
    setTmdbSeason(sn)
    setEpNum(episode.episode_number != null ? String(episode.episode_number) : '')
    setEpEndNum(episode.episode_end_number != null ? String(episode.episode_end_number) : '')
    setName(episode.name || '')
    setPremiereDate(episode.premiere_date || '')
    setOverview(episode.overview || '')
    setStillPath('')
    setLocked(episode.metadata_locked ? true : true)
    if (seriesTmdbId) {
      loadTmdbEpisodes(sn)
    } else {
      setTmdbEps([])
    }
  }, [episode, seriesTmdbId])

  const loadTmdbEpisodes = async (sn) => {
    if (!seriesTmdbId) return
    setLoadingTmdb(true)
    try {
      const r = await api(`/admin/api/metadata/tv/${seriesTmdbId}/season/${sn}/episodes`)
      setTmdbEps(r.episodes || [])
    } catch (e) {
      toast(`加载 TMDB 第 ${sn} 季分集失败：${e.message}`, true)
      setTmdbEps([])
    } finally {
      setLoadingTmdb(false)
    }
  }

  const pickTmdbEpisode = (te) => {
    setSeasonNum(Number(tmdbSeason))
    setEpNum(String(te.episode_number))
    setEpEndNum('')
    if (te.name) setName(te.name)
    setPremiereDate(te.air_date || '')
    setOverview(te.overview || '')
    setStillPath(te.still_path || '')
    setLocked(true)
  }

  const save = async () => {
    setSaving(true)
    try {
      await api(`/admin/api/episodes/${episode.id}`, {
        method: 'PATCH',
        body: JSON.stringify({
          season_number: Number(seasonNum),
          episode_number: epNum.trim() !== '' ? Number(epNum) : null,
          episode_end_number: epEndNum.trim() !== '' ? Number(epEndNum) : 0,
          name: name.trim(),
          premiere_date: premiereDate.trim(),
          overview,
          still_path: stillPath || null,
          metadata_locked: locked,
        }),
      })
      toast('已保存分集调整')
      onSaved()
      onClose()
    } catch (e) {
      toast(e.message, true)
    } finally {
      setSaving(false)
    }
  }

  if (!episode) return null
  const fname = (episode.virtual_path || '').split('/').pop()

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/80 p-4 backdrop-blur-md">
      <div className="flex max-h-[92vh] w-full max-w-5xl flex-col rounded-2xl border border-white/[0.1] bg-panel shadow-2xl">
        <div className="flex items-center justify-between border-b border-white/[0.06] px-5 py-4">
          <div className="min-w-0">
            <h3 className="truncate text-base font-semibold">调整分集信息与关联</h3>
            <p className="truncate font-mono text-[11px] text-zinc-500" title={fname}>{fname}</p>
          </div>
          <button onClick={onClose} className="rounded-lg p-1.5 text-zinc-400 hover:bg-white/[0.06] hover:text-white">
            <X className="h-5 w-5" />
          </button>
        </div>

        <div className="grid flex-1 grid-cols-1 divide-y divide-white/[0.06] overflow-y-auto lg:grid-cols-12 lg:divide-x lg:divide-y-0">
          {/* Left: edit form */}
          <div className="space-y-3.5 p-5 lg:col-span-5">
            <div className="grid grid-cols-3 gap-2.5">
              <div>
                <label className="mb-1 block text-xs text-zinc-400">季号</label>
                <input className="input" type="number" min={0} value={seasonNum} onChange={(e) => setSeasonNum(e.target.value)} />
              </div>
              <div>
                <label className="mb-1 block text-xs text-zinc-400">集号</label>
                <input className="input" type="number" min={0} value={epNum} onChange={(e) => setEpNum(e.target.value)} />
              </div>
              <div>
                <label className="mb-1 block text-xs text-zinc-400">结束集号(可选)</label>
                <input className="input" type="number" min={0} value={epEndNum} onChange={(e) => setEpEndNum(e.target.value)} placeholder="合集用" />
              </div>
            </div>
            <div>
              <label className="mb-1 block text-xs text-zinc-400">分集标题</label>
              <input className="input" value={name} onChange={(e) => setName(e.target.value)} />
            </div>
            <div>
              <label className="mb-1 block text-xs text-zinc-400">播出日期 (YYYY-MM-DD)</label>
              <input className="input font-mono text-xs" value={premiereDate} onChange={(e) => setPremiereDate(e.target.value)} placeholder="2026-05-03" />
            </div>
            <div>
              <label className="mb-1 block text-xs text-zinc-400">分集简介</label>
              <textarea className="input min-h-[110px]" value={overview} onChange={(e) => setOverview(e.target.value)} />
            </div>
            <label className="flex cursor-pointer items-center gap-2 text-xs text-zinc-300">
              <input type="checkbox" checked={locked} onChange={(e) => setLocked(e.target.checked)} className="accent-violet-500" />
              <Lock className="h-3.5 w-3.5 text-amber-400" /> 锁定此集元数据（防止后续同步或重刮覆盖）
            </label>
            <div className="rounded-lg border border-white/[0.06] bg-zinc-950/50 p-2.5 text-[11px] text-zinc-500">
              <div>文件路径：<span className="font-mono text-zinc-400">{episode.virtual_path}</span></div>
              <div className="mt-0.5">Quark FID：<span className="font-mono text-zinc-400">{episode.quark_fid || '—'}</span></div>
            </div>
          </div>

          {/* Right: TMDB episode picker */}
          <div className="flex flex-col bg-zinc-950/40 lg:col-span-7">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-white/[0.06] px-4 py-3">
              <span className="text-xs font-medium text-zinc-300">
                {seriesTmdbId ? `从 TMDB #${seriesTmdbId} 选择分集一键关联` : '请先为所属剧集关联 TMDB ID'}
              </span>
              {seriesTmdbId && (
                <div className="flex items-center gap-1.5">
                  <span className="text-xs text-zinc-500">季号</span>
                  <input
                    className="input w-16 py-1 text-center text-xs"
                    type="number"
                    min={0}
                    value={tmdbSeason}
                    onChange={(e) => setTmdbSeason(e.target.value)}
                  />
                  <button
                    onClick={() => loadTmdbEpisodes(Number(tmdbSeason))}
                    disabled={loadingTmdb}
                    className="btn-sec px-2.5 py-1 text-xs"
                  >
                    <RefreshCw className={`h-3.5 w-3.5 ${loadingTmdb ? 'animate-spin' : ''}`} /> 加载
                  </button>
                </div>
              )}
            </div>
            <div className="max-h-[55vh] flex-1 overflow-y-auto p-3 space-y-2">
              {!seriesTmdbId ? (
                <div className="flex h-48 items-center justify-center text-xs text-zinc-500">
                  所属剧集尚未绑定 TMDB，仅支持左侧手动编辑
                </div>
              ) : loadingTmdb ? (
                <div className="flex h-48 items-center justify-center text-zinc-400">
                  <Loader2 className="mr-2 h-5 w-5 animate-spin" /> 加载 TMDB 分集列表...
                </div>
              ) : tmdbEps.length === 0 ? (
                <div className="flex h-48 items-center justify-center text-xs text-zinc-500">
                  该季暂无分集数据，可尝试切换季号（0 为特别篇）
                </div>
              ) : (
                tmdbEps.map((te) => {
                  const isCurrent =
                    Number(seasonNum) === Number(tmdbSeason) &&
                    Number(epNum) === te.episode_number
                  return (
                    <button
                      key={te.episode_number}
                      onClick={() => pickTmdbEpisode(te)}
                      className={`flex w-full gap-3 rounded-xl border p-2.5 text-left transition ${
                        isCurrent
                          ? 'border-violet-500/60 bg-violet-500/10'
                          : 'border-white/[0.06] bg-panel/70 hover:border-white/[0.16]'
                      }`}
                    >
                      <div className="h-14 w-24 shrink-0 overflow-hidden rounded-lg bg-zinc-900">
                        {te.still_path ? (
                          <img
                            src={`https://image.tmdb.org/t/p/w185${te.still_path}`}
                            alt={te.name}
                            className="h-full w-full object-cover"
                          />
                        ) : (
                          <div className="flex h-full items-center justify-center text-zinc-700">
                            <Film className="h-4 w-4" />
                          </div>
                        )}
                      </div>
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center justify-between gap-2">
                          <span className="truncate text-xs font-semibold text-zinc-100">
                            E{String(te.episode_number).padStart(2, '0')} · {te.name || '未命名'}
                          </span>
                          <span className="shrink-0 font-mono text-[10px] text-zinc-500">
                            {te.air_date || ''}
                          </span>
                        </div>
                        <p className="mt-1 line-clamp-2 text-[11px] leading-relaxed text-zinc-400">
                          {te.overview || '暂无简介'}
                        </p>
                      </div>
                      {isCurrent && <Check className="h-4 w-4 shrink-0 self-center text-violet-400" />}
                    </button>
                  )
                })
              )}
            </div>
          </div>
        </div>

        <div className="flex justify-end gap-2 border-t border-white/[0.06] px-5 py-3.5">
          <button onClick={onClose} className="btn-sec text-xs">取消</button>
          <button onClick={save} disabled={saving} className="btn-primary px-5 text-xs">
            {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Save className="h-3.5 w-3.5" />}
            保存调整
          </button>
        </div>
      </div>
    </div>
  )
}
