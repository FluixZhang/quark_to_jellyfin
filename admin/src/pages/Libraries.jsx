import React, { useEffect, useState } from 'react'
import {
  ChevronRight,
  Edit2,
  Film,
  Folder,
  FolderOpen,
  Layers,
  ListChecks,
  Loader2,
  Lock,
  Plus,
  RefreshCw,
  Search,
  Sparkles,
  Subtitles,
  Trash2,
  Tv,
  Unlock,
  X,
} from 'lucide-react'
import { api, formatBytes, formatTime } from '../api'
import Badge from '../components/Badge'
import QuarkDirPicker from '../components/QuarkDirPicker'
import TmdbBindModal from '../components/TmdbBindModal'
import SubtitleModal from '../components/SubtitleModal'
import EpisodeEditModal from '../components/EpisodeEditModal'

const TYPE_META = {
  tvshows: { label: '剧集', icon: Tv, tone: 'info' },
  movies: { label: '电影', icon: Film, tone: 'ok' },
  mixed: { label: '混合', icon: Layers, tone: 'muted' },
}

export default function Libraries({ toast, onNavigate }) {
  const [libs, setLibs] = useState([])
  const [stats, setStats] = useState(null)
  const [browseStats, setBrowseStats] = useState(null)

  // Default subtitle language (configured in Settings)
  const [defaultOsLangs, setDefaultOsLangs] = useState('zh-cn,zh-tw,en')

  // Library CRUD modal
  const [modalOpen, setModalOpen] = useState(false)
  const [editing, setEditing] = useState(null)
  const [name, setName] = useState('')
  const [ctype, setCtype] = useState('tvshows')
  const [fid, setFid] = useState('0')
  const [qpath, setQpath] = useState('/')
  const [pickerOpen, setPickerOpen] = useState(false)

  // Navigation: viewMode = 'libs' | 'browse' | 'detail'
  const [viewMode, setViewMode] = useState('libs')
  const [libFilter, setLibFilter] = useState('') // '' = all media
  const [typeFilter, setTypeFilter] = useState('')
  const [statusFilter, setStatusFilter] = useState('')
  const [query, setQuery] = useState('')
  const [items, setItems] = useState([])
  const [loadingItems, setLoadingItems] = useState(false)

  // Detail state
  const [detail, setDetail] = useState(null) // { item, seasons, episodes }
  const [loadingDetail, setLoadingDetail] = useState(false)
  const [activeSeason, setActiveSeason] = useState(null)

  // Modals
  const [bindTarget, setBindTarget] = useState(null)
  const [subTarget, setSubTarget] = useState(null) // { item, subs }
  const [epEditTarget, setEpEditTarget] = useState(null)
  const [editTarget, setEditTarget] = useState(null)
  const [editName, setEditName] = useState('')
  const [editYear, setEditYear] = useState('')
  const [editOverview, setEditOverview] = useState('')
  const [editLocked, setEditLocked] = useState(false)

  const loadTopMeta = async () => {
    try {
      const [lr, sr, osr] = await Promise.all([
        api('/admin/api/libraries'),
        api('/admin/api/metadata/stats'),
        api('/admin/api/subtitles/config'),
      ])
      setLibs(lr.libraries || [])
      setStats(sr)
      setDefaultOsLangs(osr.languages || 'zh-cn,zh-tw,en')
    } catch (e) {
      toast(e.message, true)
    }
  }

  const loadItems = async (overrides = {}) => {
    const lf = overrides.libFilter !== undefined ? overrides.libFilter : libFilter
    const tf = overrides.typeFilter !== undefined ? overrides.typeFilter : typeFilter
    const sf = overrides.statusFilter !== undefined ? overrides.statusFilter : statusFilter
    const q = overrides.query !== undefined ? overrides.query : query
    setLoadingItems(true)
    try {
      const params = new URLSearchParams()
      if (q.trim()) params.set('q', q.trim())
      if (lf) params.set('library_id', lf)
      if (tf) params.set('type', tf)
      if (sf) params.set('status', sf)
      const statParams = new URLSearchParams()
      if (lf) statParams.set('library_id', lf)
      if (tf) statParams.set('type', tf)
      const statQs = statParams.toString()
      const [r, sr] = await Promise.all([
        api(`/admin/api/items?${params.toString()}`),
        api(`/admin/api/metadata/stats${statQs ? `?${statQs}` : ''}`),
      ])
      setItems(r.items || [])
      setBrowseStats(sr)
    } catch (e) {
      toast(e.message, true)
    } finally {
      setLoadingItems(false)
    }
  }

  const openBrowse = (opts = {}) => {
    const lf = opts.libFilter ?? ''
    const sf = opts.statusFilter ?? ''
    setLibFilter(lf)
    setStatusFilter(sf)
    setTypeFilter(opts.typeFilter ?? '')
    setQuery('')
    setDetail(null)
    setViewMode('browse')
    loadItems({ libFilter: lf, statusFilter: sf, typeFilter: opts.typeFilter ?? '', query: '' })
  }

  const openDetail = async (itemId) => {
    setLoadingDetail(true)
    try {
      const r = await api(`/admin/api/items/${itemId}/detail`)
      setDetail(r)
      setViewMode('detail')
      if (r.seasons && r.seasons.length > 0) {
        setActiveSeason((prev) =>
          r.seasons.some((s) => s.season_number === prev) ? prev : r.seasons[0].season_number
        )
      } else {
        setActiveSeason(null)
      }
      setSubTarget((prev) => {
        if (!prev) return null
        if (prev.item.id === r.item.id) return { item: r.item, subs: r.item.subtitles || [] }
        const ep = (r.episodes || []).find((e) => e.id === prev.item.id)
        return ep ? { item: ep, subs: ep.subtitles || [] } : prev
      })
    } catch (e) {
      toast(e.message, true)
    } finally {
      setLoadingDetail(false)
    }
  }

  useEffect(() => {
    loadTopMeta()
  }, [])

  useEffect(() => {
    if (viewMode === 'browse') {
      loadItems()
    }
  }, [libFilter, typeFilter, statusFilter])

  const scrapeAll = async () => {
    try {
      const r = await api('/admin/api/metadata/scrape-all', { method: 'POST' })
      toast(`已将 ${r.queued} 个条目加入后台刮削任务`)
      loadTopMeta()
      if (viewMode === 'browse') loadItems()
    } catch (e) {
      toast(e.message, true)
    }
  }

  const fetchAllSubtitles = async (libraryId = null, label = '') => {
    const scope = label ? `「${label}」` : '全部媒体库'
    if (!confirm(`确认在后台为${scope}拉取全部缺失字幕（已有字幕的条目将自动跳过）？`)) return
    try {
      const r = await api('/admin/api/subtitles/fetch-all', {
        method: 'POST',
        body: JSON.stringify(libraryId ? { library_id: libraryId } : {}),
      })
      if (r.queued === 0) {
        toast(r.message || '没有可拉取字幕的媒体条目')
      } else {
        toast(`已启动后台字幕拉取任务（${r.queued} 项）`)
      }
    } catch (e) {
      toast(e.message, true)
    }
  }

  const fetchSeriesSubtitles = async (series) => {
    if (!confirm(`确认为「${series.name}」拉取全部缺失字幕（已有字幕的集将自动跳过）？`)) return
    try {
      await api(`/admin/api/items/${series.id}/subtitles/auto`, { method: 'POST' })
      toast(`已启动「${series.name}」字幕拉取任务`)
    } catch (e) {
      toast(e.message, true)
    }
  }

  const deleteMetadata = async (it, e) => {
    if (e) e.stopPropagation()
    const msg =
      it.item_type === 'Series'
        ? `确认删除「${it.name}」及其全部分集的元数据与 TMDB 关联？此操作不会删除网盘视频文件。`
        : `确认删除「${it.name}」的元数据与 TMDB 关联？此操作不会删除网盘视频文件。`
    if (!confirm(msg)) return
    try {
      await api(`/admin/api/items/${it.id}/metadata`, { method: 'DELETE' })
      toast(`已删除剧集信息：${it.name}`)
      loadTopMeta()
      if (viewMode === 'browse') loadItems()
      if (viewMode === 'detail' && detail) openDetail(detail.item.id)
    } catch (e) {
      toast(e.message, true)
    }
  }

  const toggleLock = async (it, e) => {
    if (e) e.stopPropagation()
    await api(`/admin/api/items/${it.id}`, {
      method: 'PATCH',
      body: JSON.stringify({ metadata_locked: !it.metadata_locked }),
    })
    loadTopMeta()
    if (viewMode === 'browse') loadItems()
    if (viewMode === 'detail' && detail) openDetail(detail.item.id)
  }

  const openEditItem = (it, e) => {
    if (e) e.stopPropagation()
    setEditTarget(it)
    setEditName(it.name || '')
    setEditYear(it.year ? String(it.year) : '')
    setEditOverview(it.overview || '')
    setEditLocked(!!it.metadata_locked)
  }

  const saveEditItem = async () => {
    try {
      await api(`/admin/api/items/${editTarget.id}`, {
        method: 'PATCH',
        body: JSON.stringify({
          name: editName.trim(),
          year: editYear.trim() ? Number(editYear) : null,
          overview: editOverview,
          metadata_locked: editLocked,
        }),
      })
      toast('已保存修改')
      setEditTarget(null)
      loadTopMeta()
      if (viewMode === 'browse') loadItems()
      if (viewMode === 'detail' && detail) openDetail(detail.item.id)
    } catch (e) {
      toast(e.message, true)
    }
  }

  const refreshSeasonTmdb = async (series) => {
    try {
      if (series.tmdb_id) {
        await api(`/admin/api/items/${series.id}/bind`, {
          method: 'POST',
          body: JSON.stringify({ tmdb_id: series.tmdb_id, media_type: 'tv', lock: !!series.metadata_locked }),
        })
        toast('已从 TMDB 刷新未锁定分集信息')
        openDetail(series.id)
      } else {
        await api(`/admin/api/items/${series.id}/rescrape`, { method: 'POST' })
        toast(`已加入后台刮削：${series.name}`)
        loadTopMeta()
        openDetail(series.id)
      }
    } catch (e) {
      toast(e.message, true)
    }
  }

  // Library CRUD
  const openCreateLib = () => {
    setEditing(null)
    setName('')
    setCtype('tvshows')
    setFid('0')
    setQpath('/')
    setModalOpen(true)
  }

  const openEditLib = (l, e) => {
    e.stopPropagation()
    setEditing(l)
    setName(l.name)
    setCtype(l.collection_type)
    setFid(l.quark_fid)
    setQpath(l.quark_path)
    setModalOpen(true)
  }

  const submitLib = async () => {
    if (!name.trim()) return toast('请输入媒体库名称', true)
    if (!fid.trim()) return toast('请选择夸克目录', true)
    try {
      if (editing) {
        await api(`/admin/api/libraries/${editing.id}`, {
          method: 'PUT',
          body: JSON.stringify({ name: name.trim(), collection_type: ctype, quark_fid: fid, quark_path: qpath }),
        })
        toast('媒体库已更新')
      } else {
        await api('/admin/api/libraries', {
          method: 'POST',
          body: JSON.stringify({ name: name.trim(), collection_type: ctype, quark_fid: fid, quark_path: qpath }),
        })
        toast('媒体库已创建')
      }
      setModalOpen(false)
      loadTopMeta()
    } catch (e) {
      toast(e.message, true)
    }
  }

  const scanLib = async (id, label, e) => {
    if (e) e.stopPropagation()
    await api(`/admin/api/libraries/${id}/scan`, { method: 'POST' })
    toast(`已触发「${label}」后台扫描`)
  }

  const delLib = async (l, e) => {
    e.stopPropagation()
    if (!confirm(`确认删除媒体库「${l.name}」？此操作不会删除夸克网盘文件。`)) return
    await api(`/admin/api/libraries/${l.id}`, { method: 'DELETE' })
    toast('已删除媒体库')
    loadTopMeta()
  }

  const activeLibObj = libs.find((l) => l.id === libFilter)

  const Modals = () => (
    <>
      <TmdbBindModal
        item={bindTarget}
        onClose={() => setBindTarget(null)}
        onBound={() => {
          loadTopMeta()
          if (viewMode === 'browse') loadItems()
          if (viewMode === 'detail' && detail) openDetail(detail.item.id)
        }}
        toast={toast}
      />
      <SubtitleModal
        item={subTarget?.item}
        existingSubs={subTarget?.subs}
        defaultLanguages={defaultOsLangs}
        onDefaultLangsSaved={loadTopMeta}
        onClose={() => setSubTarget(null)}
        onChanged={() => detail && openDetail(detail.item.id)}
        toast={toast}
      />
      <EpisodeEditModal
        episode={epEditTarget}
        seriesTmdbId={detail?.item?.tmdb_id}
        onClose={() => setEpEditTarget(null)}
        onSaved={() => detail && openDetail(detail.item.id)}
        toast={toast}
      />
      {editTarget && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-4 backdrop-blur-md">
          <div className="w-full max-w-md rounded-2xl border border-white/[0.1] bg-panel p-5 shadow-2xl">
            <div className="mb-4 flex items-center justify-between">
              <h3 className="text-sm font-semibold">编辑元数据</h3>
              <button onClick={() => setEditTarget(null)} className="text-zinc-400 hover:text-white"><X className="h-5 w-5" /></button>
            </div>
            <div className="space-y-3">
              <div>
                <label className="mb-1 block text-xs text-zinc-400">标题</label>
                <input className="input" value={editName} onChange={(e) => setEditName(e.target.value)} />
              </div>
              <div>
                <label className="mb-1 block text-xs text-zinc-400">年份</label>
                <input className="input" type="number" value={editYear} onChange={(e) => setEditYear(e.target.value)} />
              </div>
              <div>
                <label className="mb-1 block text-xs text-zinc-400">简介</label>
                <textarea className="input min-h-[90px]" value={editOverview} onChange={(e) => setEditOverview(e.target.value)} />
              </div>
              <label className="flex cursor-pointer items-center gap-2 text-xs text-zinc-300">
                <input type="checkbox" checked={editLocked} onChange={(e) => setEditLocked(e.target.checked)} className="accent-violet-500" />
                锁定元数据（不被后续同步覆盖）
              </label>
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button onClick={() => setEditTarget(null)} className="btn-sec text-xs">取消</button>
              <button onClick={saveEditItem} className="btn-primary text-xs">保存</button>
            </div>
          </div>
        </div>
      )}
      {modalOpen && (
        <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/75 p-4 backdrop-blur-md">
          <div className="w-full max-w-md rounded-2xl border border-white/[0.1] bg-panel p-5 shadow-2xl">
            <div className="mb-4 flex items-center justify-between">
              <h3 className="font-semibold">{editing ? '编辑媒体库' : '添加媒体库'}</h3>
              <button onClick={() => setModalOpen(false)} className="text-zinc-400 hover:text-white"><X className="h-5 w-5" /></button>
            </div>
            <div className="space-y-3">
              <div>
                <label className="mb-1 block text-xs text-zinc-400">名称</label>
                <input className="input" value={name} onChange={(e) => setName(e.target.value)} placeholder="例如：剧集" />
              </div>
              <div>
                <label className="mb-1 block text-xs text-zinc-400">内容类型</label>
                <select className="input" value={ctype} onChange={(e) => setCtype(e.target.value)}>
                  <option value="tvshows">剧集 (tvshows)</option>
                  <option value="movies">电影 (movies)</option>
                  <option value="mixed">混合 (mixed)</option>
                </select>
              </div>
              <div>
                <label className="mb-1 block text-xs text-zinc-400">夸克目录</label>
                <div className="flex gap-2">
                  <input className="input font-mono text-xs" value={qpath} readOnly />
                  <button onClick={() => setPickerOpen(true)} className="btn-sec shrink-0"><Folder className="h-4 w-4" /> 选择</button>
                </div>
              </div>
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button onClick={() => setModalOpen(false)} className="btn-sec text-xs">取消</button>
              <button onClick={submitLib} className="btn-primary text-xs">{editing ? '保存修改' : '创建'}</button>
            </div>
          </div>
        </div>
      )}
      <QuarkDirPicker
        open={pickerOpen}
        onClose={() => setPickerOpen(false)}
        onSelect={(f, p) => {
          setFid(f)
          setQpath(p)
        }}
      />
    </>
  )

  // Level 2: Series / Movie Detail View
  if (viewMode === 'detail' && detail) {
    const it = detail.item
    const parentLib = libs.find((l) => l.id === it.library_id)
    const seasonEps =
      activeSeason != null
        ? detail.episodes.filter((e) => (e.season_number ?? 1) === activeSeason)
        : detail.episodes
    return (
      <div className="space-y-6">
        <div className="flex items-center gap-1.5 text-xs text-zinc-400">
          <button onClick={() => { setViewMode('libs'); setDetail(null); loadTopMeta() }} className="hover:text-white">媒体库</button>
          <ChevronRight className="h-3.5 w-3.5" />
          <button
            onClick={() => openBrowse({ libFilter: parentLib?.id || libFilter, statusFilter })}
            className="hover:text-white"
          >
            {parentLib ? parentLib.name : '全部媒体'}
          </button>
          <ChevronRight className="h-3.5 w-3.5" />
          <span className="text-zinc-200">{it.name}</span>
        </div>

        <div className="card p-6">
          <div className="flex flex-col gap-6 md:flex-row">
            <div className="aspect-[2/3] w-40 shrink-0 overflow-hidden rounded-xl border border-white/[0.08] bg-zinc-900 shadow-lg">
              {it.has_poster ? (
                <img src={`/Items/${it.id}/Images/Primary?v=${it.updated_at}`} alt={it.name} className="h-full w-full object-cover" />
              ) : (
                <div className="flex h-full items-center justify-center text-zinc-600"><Film className="h-8 w-8" /></div>
              )}
            </div>
            <div className="flex min-w-0 flex-1 flex-col justify-between gap-4">
              <div>
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="text-2xl font-bold tracking-tight">{it.name}</h2>
                  {it.year && <Badge tone="muted">{it.year}</Badge>}
                  {it.tmdb_id && <Badge tone="ok">TMDB #{it.tmdb_id}</Badge>}
                  {it.item_type === 'Series' && <Badge tone="info">{detail.episodes.length} 集</Badge>}
                  <button onClick={() => toggleLock(it)} title={it.metadata_locked ? '已锁定' : '未锁定'}>
                    <Badge tone={it.metadata_locked ? 'warn' : 'muted'}>
                      {it.metadata_locked ? <><Lock className="h-3 w-3" /> 已锁定</> : <><Unlock className="h-3 w-3" /> 未锁定</>}
                    </Badge>
                  </button>
                </div>
                <p className="mt-1 font-mono text-xs text-zinc-500">{it.virtual_path}</p>
                <p className="mt-3 text-sm leading-relaxed text-zinc-300">{it.overview || '暂无简介'}</p>
              </div>
              <div className="flex flex-wrap gap-2">
                <button
                  onClick={() => setBindTarget({ ...it, episode_count: detail.episodes.length })}
                  className="btn-primary text-xs"
                >
                  <Search className="h-3.5 w-3.5" /> 关联 TMDB
                </button>
                <button onClick={() => openEditItem(it)} className="btn-sec text-xs">
                  <Edit2 className="h-3.5 w-3.5" /> 编辑
                </button>
                {it.item_type === 'Series' && (
                  <>
                    <button onClick={() => refreshSeasonTmdb(it)} className="btn-sec text-xs">
                      <RefreshCw className="h-3.5 w-3.5" /> 刷新本季剧集信息
                    </button>
                    <button onClick={() => fetchSeriesSubtitles(it)} className="btn-sec text-xs">
                      <Subtitles className="h-3.5 w-3.5" /> 拉取全部字幕
                    </button>
                  </>
                )}
                {it.item_type === 'Movie' && (
                  <button onClick={() => setSubTarget({ item: it, subs: it.subtitles || [] })} className="btn-sec text-xs">
                    <Subtitles className="h-3.5 w-3.5" /> 字幕 ({(it.subtitles || []).length})
                  </button>
                )}
                <button onClick={() => deleteMetadata(it)} className="btn-danger text-xs" title="删除已关联的元数据和 TMDB 信息（不删除网盘文件）">
                  <Trash2 className="h-3.5 w-3.5" /> 删除剧集信息
                </button>
              </div>
            </div>
          </div>
        </div>

        {it.item_type === 'Series' && (
          <div className="card space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap gap-1.5">
                {detail.seasons.map((s) => (
                  <button
                    key={s.id}
                    onClick={() => setActiveSeason(s.season_number)}
                    className={`rounded-lg px-3 py-1.5 text-xs font-medium transition ${
                      activeSeason === s.season_number
                        ? 'bg-white/[0.12] text-white'
                        : 'text-zinc-400 hover:bg-white/[0.04] hover:text-zinc-200'
                    }`}
                  >
                    S{String(s.season_number).padStart(2, '0')} · {s.name || `第 ${s.season_number} 季`}
                  </button>
                ))}
              </div>
            </div>

            <div className="divide-y divide-white/[0.06]">
              {seasonEps.map((ep) => {
                const fname = (ep.virtual_path || '').split('/').pop()
                const epLabel = ep.episode_end_number
                  ? `E${String(ep.episode_number ?? 0).padStart(2, '0')}-${String(ep.episode_end_number).padStart(2, '0')}`
                  : `E${String(ep.episode_number ?? 0).padStart(2, '0')}`
                return (
                  <div key={ep.id} className="flex flex-col gap-3 py-3 sm:flex-row sm:items-center hover:bg-white/[0.02] -mx-2 px-2 rounded-xl">
                    <div className="relative h-16 w-28 shrink-0 overflow-hidden rounded-lg border border-white/[0.06] bg-zinc-900">
                      {ep.has_poster ? (
                        <img src={`/Items/${ep.id}/Images/Primary?v=${ep.updated_at}`} alt={ep.name} loading="lazy" className="h-full w-full object-cover" />
                      ) : (
                        <div className="flex h-full items-center justify-center font-mono text-xs text-zinc-600">{epLabel}</div>
                      )}
                      <span className="absolute bottom-1 left-1 rounded bg-black/75 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-white">
                        {epLabel}
                      </span>
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-medium text-sm text-zinc-100">{ep.name}</span>
                        {ep.metadata_locked ? <Lock className="h-3 w-3 text-amber-400" title="已锁定" /> : null}
                        {ep.premiere_date && <span className="font-mono text-[11px] text-zinc-500">{ep.premiere_date}</span>}
                        {(ep.subtitles || []).map((s) => (
                          <Badge key={s.id} tone={s.quark_fid?.startsWith('local:') ? 'info' : 'ok'}>
                            {s.language || 'sub'}
                          </Badge>
                        ))}
                      </div>
                      {ep.overview && (
                        <p className="mt-0.5 line-clamp-1 text-xs text-zinc-400">{ep.overview}</p>
                      )}
                      <div className="mt-0.5 flex flex-wrap items-center gap-2 font-mono text-[11px] text-zinc-500">
                        <span className="truncate max-w-md" title={fname}>{fname}</span>
                        <span>·</span>
                        <span>{(ep.container || '').toUpperCase()}</span>
                        <span>·</span>
                        <span className="tabular-nums">{formatBytes(ep.file_size)}</span>
                        {ep.video_height ? <><span>·</span><span>{ep.video_height}p</span></> : null}
                      </div>
                    </div>
                    <div className="flex shrink-0 gap-1.5">
                      <button onClick={() => setEpEditTarget(ep)} className="btn-sec px-2.5 py-1.5 text-xs">
                        <Edit2 className="h-3.5 w-3.5" /> 调整
                      </button>
                      <button onClick={() => setSubTarget({ item: ep, subs: ep.subtitles || [] })} className="btn-sec px-2.5 py-1.5 text-xs">
                        <Subtitles className="h-3.5 w-3.5" /> 字幕
                      </button>
                    </div>
                  </div>
                )
              })}
            </div>
          </div>
        )}
        <Modals />
      </div>
    )
  }

  // Level 1: Media Browser (Library or All Media, with full scraping actions)
  if (viewMode === 'browse') {
    return (
      <div className="space-y-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <div className="flex items-center gap-1.5 text-xs text-zinc-400">
              <button onClick={() => { setViewMode('libs'); loadTopMeta() }} className="hover:text-white">媒体库</button>
              <ChevronRight className="h-3.5 w-3.5" />
              <span className="text-zinc-200">{activeLibObj ? activeLibObj.name : '全部媒体'}</span>
            </div>
            <h2 className="mt-1 text-xl font-semibold tracking-tight">{activeLibObj ? activeLibObj.name : '全部媒体'}</h2>
          </div>
          <div className="flex flex-wrap gap-2">
            <button onClick={scrapeAll} className="btn-sec text-xs"><Sparkles className="h-3.5 w-3.5" /> 批量刮削</button>
            <button
              onClick={() => fetchAllSubtitles(activeLibObj?.id || null, activeLibObj?.name || '')}
              className="btn-sec text-xs"
            >
              <Subtitles className="h-3.5 w-3.5" /> 拉取全部字幕
            </button>
            {activeLibObj && (
              <button onClick={(e) => scanLib(activeLibObj.id, activeLibObj.name, e)} className="btn-primary text-xs">
                <RefreshCw className="h-3.5 w-3.5" /> 扫描本库
              </button>
            )}
          </div>
        </div>

        {(browseStats || stats) && (() => {
          const curStats = browseStats || stats
          return (
          <div className="flex flex-wrap gap-1.5">
            {[
              ['', `全部 ${curStats.total}`],
              ['matched', `已匹配 ${curStats.matched}`],
              ['unmatched', `未匹配 ${curStats.unmatched}`],
              ['pending', `待刮削 ${curStats.pending}`],
              ['failed', `失败 ${curStats.failed}`],
              ['locked', `已锁定 ${curStats.locked}`],
            ].map(([val, label]) => (
              <button
                key={val}
                onClick={() => setStatusFilter(val)}
                className={`rounded-lg px-3 py-1.5 text-xs font-medium tabular-nums transition ${
                  statusFilter === val ? 'bg-white/[0.1] text-white' : 'text-zinc-400 hover:bg-white/[0.04] hover:text-zinc-200'
                }`}
              >
                {label}
              </button>
            ))}
          </div>
          )
        })()}

        <div className="flex flex-wrap items-center gap-2">
          <form onSubmit={(e) => { e.preventDefault(); loadItems() }} className="flex min-w-[200px] flex-1 gap-1.5">
            <input className="input py-1.5 text-xs" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="搜索片名或网盘路径..." />
            <button type="submit" className="btn-sec px-2.5 py-1.5"><Search className="h-3.5 w-3.5" /></button>
          </form>
          <select className="input w-36 py-1.5 text-xs" value={libFilter} onChange={(e) => setLibFilter(e.target.value)}>
            <option value="">全部媒体库</option>
            {libs.map((l) => <option key={l.id} value={l.id}>{l.name}</option>)}
          </select>
          <select className="input w-24 py-1.5 text-xs" value={typeFilter} onChange={(e) => setTypeFilter(e.target.value)}>
            <option value="">全部类型</option>
            <option value="Series">剧集</option>
            <option value="Movie">电影</option>
          </select>
          <button onClick={() => loadItems()} className="btn-sec px-2.5 py-1.5" title="刷新"><RefreshCw className="h-3.5 w-3.5" /></button>
        </div>

        {loadingItems ? (
          <div className="flex h-52 items-center justify-center text-zinc-400">
            <Loader2 className="mr-2 h-5 w-5 animate-spin" /> 加载中...
          </div>
        ) : items.length === 0 ? (
          <div className="card py-16 text-center text-sm text-zinc-500">没有符合条件的条目</div>
        ) : (
          <div className="grid grid-cols-2 gap-4 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-5">
            {(() => {
              const tmdbCounts = {}
              for (const x of items) {
                if (x.tmdb_id) tmdbCounts[x.tmdb_id] = (tmdbCounts[x.tmdb_id] || 0) + 1
              }
              return items.map((it) => {
                const showPath = !it.tmdb_id || (it.tmdb_id && tmdbCounts[it.tmdb_id] > 1)
                const seasonLabel =
                  it.item_type === 'Series' && Array.isArray(it.seasons) && it.seasons.length > 0
                    ? it.seasons.map((s) => `S${String(s).padStart(2, '0')}`).join('/')
                    : null
                return (
                <div
                  key={it.id}
                  onClick={() => openDetail(it.id)}
                  className="group flex cursor-pointer flex-col overflow-hidden rounded-2xl border border-white/[0.07] bg-panel transition-all duration-200 hover:-translate-y-0.5 hover:border-white/[0.18] hover:shadow-2xl"
                >
                  <div className="relative aspect-[2/3] w-full overflow-hidden bg-zinc-900">
                    {it.has_poster ? (
                      <img
                        src={`/Items/${it.id}/Images/Primary?v=${it.updated_at}`}
                        alt={it.name}
                        loading="lazy"
                        className="h-full w-full object-cover transition duration-500 group-hover:scale-105"
                      />
                    ) : (
                      <div className="flex h-full flex-col items-center justify-center p-4 text-center text-zinc-600">
                        <Film className="mb-2 h-8 w-8 opacity-40" />
                        <span className="line-clamp-2 text-xs">{it.name}</span>
                      </div>
                    )}
                    <div className="pointer-events-none absolute inset-x-0 bottom-0 h-24 bg-gradient-to-t from-black/85 via-black/30 to-transparent" />
                    <div className="absolute left-2 top-2 flex flex-wrap gap-1">
                      {seasonLabel && (
                        <span className="rounded-md bg-black/70 px-1.5 py-0.5 text-[10px] font-semibold text-zinc-100 backdrop-blur">
                          {seasonLabel}
                        </span>
                      )}
                      {it.tmdb_id ? (
                        <span className="rounded-md bg-emerald-500/80 px-1.5 py-0.5 text-[10px] font-semibold text-zinc-950 backdrop-blur">
                          #{it.tmdb_id}
                        </span>
                      ) : (
                        <Badge tone={it.scrape_status === 'failed' ? 'err' : 'warn'}>
                          {it.scrape_status === 'pending' ? '刮削中' : '未匹配'}
                        </Badge>
                      )}
                    </div>
                    <button
                      onClick={(e) => toggleLock(it, e)}
                      title={it.metadata_locked ? '已锁定，点击解锁' : '点击锁定'}
                      className="absolute right-2 top-2 rounded-full bg-black/65 p-1.5 backdrop-blur transition hover:bg-black/90"
                    >
                      {it.metadata_locked ? <Lock className="h-3 w-3 text-amber-400" /> : <Unlock className="h-3 w-3 text-zinc-400" />}
                    </button>
                    <div className="absolute inset-x-2.5 bottom-2">
                      <h4 className="truncate text-[13px] font-semibold text-white drop-shadow" title={it.name}>{it.name}</h4>
                      <p className="truncate text-[11px] text-zinc-300/90 tabular-nums">
                        {it.year || '未知'}
                        {it.item_type === 'Series' ? ` · ${it.episode_count} 集` : ' · 电影'}
                      </p>
                      {showPath && it.virtual_path && (
                        <p className="truncate font-mono text-[10px] text-zinc-400/90" title={it.virtual_path}>
                          {it.virtual_path}
                        </p>
                      )}
                    </div>
                  </div>
                  <div className="flex items-center gap-1 border-t border-white/[0.06] bg-panel p-2" onClick={(e) => e.stopPropagation()}>
                    <button onClick={() => setBindTarget(it)} className="btn-primary flex-1 px-2 py-1.5 text-[11px]">
                      <Search className="h-3 w-3" /> 关联
                    </button>
                    <button onClick={(e) => openEditItem(it, e)} className="btn-sec px-2 py-1.5 text-[11px]" title="编辑">
                      <Edit2 className="h-3 w-3" />
                    </button>
                    <button onClick={(e) => deleteMetadata(it, e)} className="btn-danger px-2 py-1.5 text-[11px]" title="删除剧集信息">
                      <Trash2 className="h-3 w-3" />
                    </button>
                  </div>
                </div>
              )
            })
            })()}
          </div>
        )}
        <Modals />
      </div>
    )
  }

  // Level 0: Libraries overview + Metadata status summary
  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-xl font-semibold tracking-tight">媒体库</h2>
          <p className="mt-0.5 text-xs text-zinc-400">管理夸克目录映射、浏览剧集/分集详情与刮削状态。</p>
        </div>
        <div className="flex flex-wrap gap-2">
          {onNavigate && (
            <button onClick={() => onNavigate('tasks')} className="btn-sec text-xs">
              <ListChecks className="h-3.5 w-3.5" /> 后台任务
            </button>
          )}
          <button onClick={scrapeAll} className="btn-sec text-xs"><Sparkles className="h-3.5 w-3.5" /> 批量刮削</button>
          <button onClick={() => fetchAllSubtitles(null, '')} className="btn-sec text-xs"><Subtitles className="h-3.5 w-3.5" /> 拉取全部字幕</button>
          <button onClick={openCreateLib} className="btn-primary text-xs"><Plus className="h-4 w-4" /> 添加媒体库</button>
        </div>
      </div>

      {stats && (
        <div className="card flex flex-wrap items-center justify-between gap-3 py-3.5">
          <div className="flex flex-wrap items-center gap-2 text-xs">
            <span className="text-zinc-400">元数据概览：</span>
            {[
              ['', `全部 ${stats.total}`, 'muted'],
              ['matched', `已匹配 ${stats.matched}`, 'ok'],
              ['unmatched', `未匹配 ${stats.unmatched}`, 'warn'],
              ['pending', `待刮削 ${stats.pending}`, 'info'],
              ['failed', `失败 ${stats.failed}`, 'err'],
              ['locked', `已锁定 ${stats.locked}`, 'muted'],
            ].map(([val, label, tone]) => (
              <button key={val} onClick={() => openBrowse({ statusFilter: val })} className="transition hover:scale-105">
                <Badge tone={tone}>{label}</Badge>
              </button>
            ))}
          </div>
          <button onClick={() => openBrowse()} className="text-xs text-violet-400 hover:underline">
            浏览全部媒体 →
          </button>
        </div>
      )}

      {libs.length === 0 ? (
        <div className="card py-16 text-center text-sm text-zinc-500">暂无媒体库，点击右上角「添加媒体库」开始</div>
      ) : (
        <div className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3">
          {libs.map((l) => {
            const tm = TYPE_META[l.collection_type] || TYPE_META.mixed
            const Icon = tm.icon
            return (
              <div
                key={l.id}
                onClick={() => openBrowse({ libFilter: l.id })}
                className="group card flex cursor-pointer flex-col justify-between gap-3.5 overflow-hidden p-0 transition hover:border-white/[0.16]"
              >
                <div>
                  <div className="relative aspect-video w-full overflow-hidden border-b border-white/[0.06] bg-zinc-950/90">
                    {l.image_tag ? (
                      <img
                        src={`/Items/${l.id}/Images/Primary?tag=${encodeURIComponent(l.image_tag)}`}
                        alt={l.name}
                        loading="lazy"
                        className="h-full w-full object-cover transition duration-300 group-hover:scale-[1.03]"
                      />
                    ) : (
                      <div className="flex h-full w-full flex-col items-center justify-center gap-2 bg-gradient-to-br from-zinc-900 to-zinc-950 text-zinc-600">
                        <Icon className="h-9 w-9 text-violet-400/60" />
                        <span className="text-[11px] text-zinc-500">暂无封面（刮削后自动拼图）</span>
                      </div>
                    )}
                    <div className="pointer-events-none absolute inset-x-0 bottom-0 h-14 bg-gradient-to-t from-black/75 via-black/30 to-transparent" />
                    <div className="absolute left-3 top-2.5">
                      <Badge tone={tm.tone}>{tm.label}</Badge>
                    </div>
                    <div className="absolute inset-x-3 bottom-2 flex items-end justify-between gap-2">
                      <h3 className="truncate text-base font-semibold text-white drop-shadow">{l.name}</h3>
                    </div>
                  </div>
                  <div className="space-y-1 px-4 pt-3 text-xs text-zinc-400">
                    <div className="truncate font-mono text-zinc-300" title={l.quark_path}>{l.quark_path}</div>
                    <div>上次扫描：{formatTime(l.last_scanned_at)}</div>
                  </div>
                </div>
                <div className="flex items-center gap-2 border-t border-white/[0.07] px-4 py-3">
                  <button onClick={(e) => { e.stopPropagation(); openBrowse({ libFilter: l.id }) }} className="btn-primary flex-1 py-1.5 text-xs">
                    <FolderOpen className="h-3.5 w-3.5" /> 浏览与刮削
                  </button>
                  <button onClick={(e) => scanLib(l.id, l.name, e)} className="btn-sec px-2.5 py-1.5 text-xs" title="扫描">
                    <RefreshCw className="h-3.5 w-3.5" />
                  </button>
                  <button onClick={(e) => openEditLib(l, e)} className="btn-sec px-2.5 py-1.5 text-xs" title="编辑">
                    <Edit2 className="h-3.5 w-3.5" />
                  </button>
                  <button onClick={(e) => delLib(l, e)} className="btn-danger px-2.5 py-1.5 text-xs" title="删除">
                    <Trash2 className="h-3.5 w-3.5" />
                  </button>
                </div>
              </div>
            )
          })}
        </div>
      )}
      <Modals />
    </div>
  )
}
