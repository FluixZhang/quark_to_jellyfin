import React, { useEffect, useState } from 'react'
import { Download, Loader2, Search, Sparkles, Subtitles, Trash2, X } from 'lucide-react'
import { api } from '../api'
import Badge from './Badge'

export default function SubtitleModal({
  item,
  existingSubs = [],
  defaultLanguages = 'zh-cn,zh-tw,en',
  onDefaultLangsSaved,
  onClose,
  onChanged,
  toast,
}) {
  const [query, setQuery] = useState('')
  const [langs, setLangs] = useState(defaultLanguages || 'zh-cn,zh-tw,en')
  const [results, setResults] = useState([])
  const [searching, setSearching] = useState(false)
  const [downloadingId, setDownloadingId] = useState(null)
  const [searchedOnce, setSearchedOnce] = useState(false)

  useEffect(() => {
    if (!item) return
    const initLangs = (defaultLanguages || 'zh-cn,zh-tw,en').trim() || 'zh-cn,zh-tw,en'
    setQuery('')
    setLangs(initLangs)
    setResults([])
    setSearchedOnce(false)
    doSearch('', initLangs)
  }, [item, defaultLanguages])

  const saveDefaultLangs = async () => {
    const val = langs.trim()
    if (!val) return toast('请输入语言代码，如 zh-cn,zh-tw,en', true)
    try {
      await api('/admin/api/subtitles/config', {
        method: 'PUT',
        body: JSON.stringify({ languages: val }),
      })
      toast(`已将默认字幕语言设为：${val}`)
      if (onDefaultLangsSaved) onDefaultLangsSaved()
    } catch (e) {
      toast(e.message, true)
    }
  }

  const doSearch = async (q = query, l = langs) => {
    if (!item) return
    setSearching(true)
    setSearchedOnce(true)
    try {
      const params = new URLSearchParams()
      if (q.trim()) params.set('q', q.trim())
      if (l.trim()) params.set('languages', l.trim())
      const r = await api(`/admin/api/items/${item.id}/subtitles/search?${params.toString()}`)
      setResults(r.results || [])
    } catch (e) {
      toast(e.message, true)
    } finally {
      setSearching(false)
    }
  }

  const download = async (r) => {
    setDownloadingId(r.file_id)
    try {
      const res = await api(`/admin/api/items/${item.id}/subtitles/download`, {
        method: 'POST',
        body: JSON.stringify({ file_id: r.file_id, language: r.language, file_name: r.file_name }),
      })
      toast(`已下载并绑定字幕${res.remaining != null ? `（今日剩余额度 ${res.remaining}）` : ''}`)
      onChanged()
    } catch (e) {
      toast(e.message, true)
    } finally {
      setDownloadingId(null)
    }
  }

  const autoFetch = async () => {
    try {
      await api(`/admin/api/items/${item.id}/subtitles/auto`, { method: 'POST' })
      toast('已启动自动字幕拉取任务（可在后台任务查看进度）')
    } catch (e) {
      toast(e.message, true)
    }
  }

  const delSub = async (subId) => {
    await api(`/admin/api/subtitles/${subId}`, { method: 'DELETE' })
    toast('已删除字幕')
    onChanged()
  }

  if (!item) return null

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/80 p-4 backdrop-blur-md">
      <div className="flex max-h-[90vh] w-full max-w-3xl flex-col rounded-2xl border border-white/[0.1] bg-panel shadow-2xl">
        <div className="flex items-center justify-between border-b border-white/[0.06] px-5 py-4">
          <div className="min-w-0">
            <h3 className="flex items-center gap-2 truncate text-base font-semibold">
              <Subtitles className="h-4 w-4 text-amber-400" /> 字幕管理 · {item.name}
            </h3>
            <p className="truncate font-mono text-[11px] text-zinc-500">{item.virtual_path}</p>
          </div>
          <button onClick={onClose} className="rounded-lg p-1.5 text-zinc-400 hover:bg-white/[0.06] hover:text-white">
            <X className="h-5 w-5" />
          </button>
        </div>

        {/* Existing subtitles */}
        <div className="border-b border-white/[0.06] bg-zinc-950/40 px-5 py-3">
          <div className="mb-2 text-xs font-medium text-zinc-400">当前已关联字幕 ({existingSubs.length})</div>
          {existingSubs.length === 0 ? (
            <div className="text-xs text-zinc-500">暂无外挂字幕</div>
          ) : (
            <div className="flex flex-wrap gap-2">
              {existingSubs.map((s) => (
                <div
                  key={s.id}
                  className="inline-flex items-center gap-2 rounded-lg border border-white/[0.08] bg-panel px-2.5 py-1 text-xs"
                >
                  <Badge tone={s.quark_fid?.startsWith('local:') ? 'info' : 'ok'}>
                    {s.language || 'und'} · {s.codec}
                  </Badge>
                  <span className="max-w-[200px] truncate text-zinc-200">{s.title || s.file_name}</span>
                  <button
                    onClick={() => delSub(s.id)}
                    className="text-zinc-500 hover:text-rose-400"
                    title="删除"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>

        {/* Search bar */}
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
              placeholder="留空按 TMDB ID 自动搜，或输入关键词..."
            />
            <input
              className="input w-36 font-mono text-xs"
              value={langs}
              onChange={(e) => setLangs(e.target.value)}
              placeholder="zh-cn,zh-tw,en"
            />
            <button type="button" onClick={saveDefaultLangs} className="btn-sec px-2.5 text-xs" title="保存为全局默认字幕语言">
              设为默认
            </button>
            <button type="submit" disabled={searching} className="btn-primary text-xs">
              {searching ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Search className="h-3.5 w-3.5" />}
              搜索
            </button>
            <button type="button" onClick={autoFetch} className="btn-sec text-xs">
              <Sparkles className="h-3.5 w-3.5" /> 自动拉取
            </button>
          </form>
        </div>

        {/* Results */}
        <div className="flex-1 overflow-y-auto p-4">
          {searching ? (
            <div className="flex h-40 items-center justify-center text-zinc-400">
              <Loader2 className="mr-2 h-5 w-5 animate-spin" /> 正在搜索 OpenSubtitles...
            </div>
          ) : results.length === 0 ? (
            <div className="flex h-40 items-center justify-center text-xs text-zinc-500">
              {searchedOnce ? '未找到匹配字幕（可尝试留空或更换英文/中文关键词，或检查语言代码）' : '点击搜索开始'}
            </div>
          ) : (
            <div className="space-y-2">
              {results.map((r) => (
                <div
                  key={r.file_id}
                  className="flex items-center justify-between gap-3 rounded-xl border border-white/[0.06] bg-zinc-950/60 px-3.5 py-2.5 text-sm transition hover:border-white/[0.14]"
                >
                  <div className="min-w-0">
                    <div className="truncate font-medium text-zinc-100">{r.release || r.file_name}</div>
                    <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[11px] text-zinc-400">
                      <Badge tone="info">{r.language}</Badge>
                      <span className="truncate font-mono text-zinc-500">{r.file_name}</span>
                      <span className="tabular-nums">↓ {r.download_count}</span>
                      {r.fps && <span>{r.fps} fps</span>}
                      {r.from_trusted && <Badge tone="ok">可信</Badge>}
                      {r.ai_translated && <Badge tone="warn">AI</Badge>}
                      {r.hearing_impaired && <Badge tone="muted">HI</Badge>}
                    </div>
                  </div>
                  <button
                    onClick={() => download(r)}
                    disabled={downloadingId !== null}
                    className="btn-primary shrink-0 px-3 py-1.5 text-xs"
                  >
                    {downloadingId === r.file_id ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Download className="h-3.5 w-3.5" />
                    )}
                    下载
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  )
}
