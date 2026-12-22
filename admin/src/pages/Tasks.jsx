import React, { useEffect, useRef, useState } from 'react'
import {
  CheckCircle2,
  Download,
  Loader2,
  RefreshCw,
  Sparkles,
  Square,
  Subtitles,
  Terminal,
  Trash2,
  XCircle,
} from 'lucide-react'
import { api, formatTime } from '../api'
import Badge from '../components/Badge'

const TYPE_META = {
  sync: { label: '同步', icon: RefreshCw, color: 'text-sky-400' },
  scrape: { label: '刮削', icon: Sparkles, color: 'text-violet-400' },
  save: { label: '转存', icon: Download, color: 'text-emerald-400' },
  subtitle: { label: '字幕', icon: Subtitles, color: 'text-amber-400' },
}

const STATUS_META = {
  running: { label: '运行中', tone: 'info' },
  queued: { label: '排队中', tone: 'warn' },
  done: { label: '已完成', tone: 'ok' },
  failed: { label: '失败', tone: 'err' },
  cancelled: { label: '已取消', tone: 'muted' },
}

export default function Tasks({ toast }) {
  const [tasks, setTasks] = useState([])
  const [typeFilter, setTypeFilter] = useState('')
  const [selectedId, setSelectedId] = useState(null)
  const [logs, setLogs] = useState([])
  const [sysLogs, setSysLogs] = useState([])
  const [viewMode, setViewMode] = useState('tasks') // 'tasks' | 'syslog'
  const [levelFilter, setLevelFilter] = useState('')
  const logEndRef = useRef(null)
  const lastLogIdRef = useRef(0)

  const loadTasks = async () => {
    try {
      const qs = typeFilter ? `?type=${encodeURIComponent(typeFilter)}` : ''
      const r = await api(`/admin/api/tasks${qs}`)
      const list = r.tasks || []
      setTasks(list)
      if (!selectedId && list.length > 0) {
        setSelectedId(list[0].id)
      } else if (selectedId && !list.some((t) => t.id === selectedId) && list.length > 0) {
        setSelectedId(list[0].id)
      }
    } catch (e) {
      toast(e.message, true)
    }
  }

  const loadSysLogs = async () => {
    try {
      const r = await api('/admin/api/logs')
      setSysLogs(r.logs || [])
    } catch (e) {
      toast(e.message, true)
    }
  }

  useEffect(() => {
    if (viewMode === 'tasks') loadTasks()
    else loadSysLogs()
  }, [typeFilter, viewMode])

  const hasRunning = tasks.some((t) => t.status === 'running' || t.status === 'queued')

  useEffect(() => {
    if (viewMode !== 'tasks') return
    const id = setInterval(loadTasks, hasRunning ? 1500 : 5000)
    return () => clearInterval(id)
  }, [viewMode, hasRunning, typeFilter, selectedId])

  // Load logs for selected task incrementally
  useEffect(() => {
    if (!selectedId || viewMode !== 'tasks') {
      setLogs([])
      lastLogIdRef.current = 0
      return
    }
    let cancelled = false
    lastLogIdRef.current = 0
    setLogs([])

    const fetchLogs = async () => {
      try {
        const r = await api(`/admin/api/tasks/${selectedId}/logs?after_id=${lastLogIdRef.current}`)
        if (cancelled) return
        const chunk = r.logs || []
        if (chunk.length > 0) {
          lastLogIdRef.current = chunk[chunk.length - 1].id
          setLogs((prev) => [...prev, ...chunk])
          setTimeout(() => logEndRef.current?.scrollIntoView({ behavior: 'smooth' }), 30)
        }
      } catch {}
    }

    fetchLogs()
    const sel = tasks.find((t) => t.id === selectedId)
    if (sel && sel.status !== 'running' && sel.status !== 'queued') {
      return () => {
        cancelled = true
      }
    }
    const id = setInterval(fetchLogs, 1200)
    return () => {
      cancelled = true
      clearInterval(id)
    }
  }, [selectedId, viewMode, hasRunning])

  const cancelTask = async (id, e) => {
    e.stopPropagation()
    await api(`/admin/api/tasks/${id}/cancel`, { method: 'POST' })
    toast('已发送取消请求')
    loadTasks()
  }

  const clearDone = async () => {
    await api('/admin/api/tasks/clear', { method: 'DELETE' })
    toast('已清理历史任务')
    setSelectedId(null)
    setLogs([])
    loadTasks()
  }

  const selectedTask = tasks.find((t) => t.id === selectedId)
  const filteredLogs = levelFilter ? logs.filter((l) => l.level === levelFilter) : logs

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-xl font-semibold tracking-tight">后台任务</h2>
          <p className="mt-0.5 text-xs text-zinc-400">统一追踪所有同步、刮削与自动转存任务的实时进度与详细日志。</p>
        </div>
        <div className="flex items-center gap-2">
          <div className="inline-flex rounded-lg border border-white/[0.08] bg-zinc-950/60 p-0.5 text-xs">
            <button
              onClick={() => setViewMode('tasks')}
              className={`rounded-md px-3 py-1.5 font-medium transition ${
                viewMode === 'tasks' ? 'bg-white/[0.1] text-white' : 'text-zinc-400 hover:text-zinc-200'
              }`}
            >
              任务队列
            </button>
            <button
              onClick={() => setViewMode('syslog')}
              className={`rounded-md px-3 py-1.5 font-medium transition ${
                viewMode === 'syslog' ? 'bg-white/[0.1] text-white' : 'text-zinc-400 hover:text-zinc-200'
              }`}
            >
              全局日志
            </button>
          </div>
          {viewMode === 'tasks' && (
            <button onClick={clearDone} className="btn-sec px-3 py-1.5 text-xs">
              <Trash2 className="h-3.5 w-3.5" /> 清理历史
            </button>
          )}
          <button
            onClick={() => (viewMode === 'tasks' ? loadTasks() : loadSysLogs())}
            className="btn-sec px-2.5 py-1.5"
          >
            <RefreshCw className="h-4 w-4" />
          </button>
        </div>
      </div>

      {viewMode === 'syslog' ? (
        <div className="card overflow-hidden p-0">
          <div className="flex items-center justify-between border-b border-white/[0.06] bg-zinc-950/60 px-4 py-2.5">
            <span className="flex items-center gap-2 text-xs font-medium text-zinc-400">
              <Terminal className="h-3.5 w-3.5" /> 最近 200 条系统事件
            </span>
          </div>
          <div className="max-h-[68vh] overflow-y-auto bg-zinc-950/40 p-3 font-mono text-xs leading-relaxed">
            {sysLogs.map((l) => (
              <div key={l.seq} className="flex gap-3 rounded px-2 py-1 hover:bg-white/[0.03]">
                <span className="shrink-0 text-zinc-600">{formatTime(l.timestamp).slice(11)}</span>
                <span
                  className={`w-11 shrink-0 uppercase ${
                    l.level === 'error' ? 'text-rose-400' : l.level === 'warn' ? 'text-amber-400' : 'text-violet-400'
                  }`}
                >
                  {l.level}
                </span>
                <span className="w-14 shrink-0 text-zinc-500">{l.target}</span>
                <span className="break-all text-zinc-200">{l.message}</span>
              </div>
            ))}
            {sysLogs.length === 0 && <div className="py-12 text-center text-zinc-600">暂无日志</div>}
          </div>
        </div>
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-1.5">
            {[
              ['', '全部'],
              ['scrape', '元数据刮削'],
              ['sync', '媒体库同步'],
              ['save', '自动转存'],
              ['subtitle', '字幕拉取'],
            ].map(([val, label]) => (
              <button
                key={val}
                onClick={() => setTypeFilter(val)}
                className={`rounded-lg px-3 py-1.5 text-xs font-medium transition ${
                  typeFilter === val
                    ? 'bg-white/[0.1] text-white'
                    : 'text-zinc-400 hover:bg-white/[0.04] hover:text-zinc-200'
                }`}
              >
                {label}
              </button>
            ))}
          </div>

          <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
            {/* Left: task list */}
            <div className="space-y-2.5 lg:col-span-5">
              <div className="max-h-[68vh] space-y-2 overflow-y-auto pr-1">
                {tasks.map((t) => {
                  const tm = TYPE_META[t.task_type] || TYPE_META.sync
                  const sm = STATUS_META[t.status] || STATUS_META.done
                  const Icon = tm.icon
                  const isRunning = t.status === 'running' || t.status === 'queued'
                  const pct = t.progress_total > 0 ? Math.min(100, Math.round((t.progress_current / t.progress_total) * 100)) : 0
                  const active = t.id === selectedId
                  return (
                    <div
                      key={t.id}
                      onClick={() => setSelectedId(t.id)}
                      className={`cursor-pointer rounded-xl border p-3.5 transition-all ${
                        active
                          ? 'border-violet-500/40 bg-elevated shadow-md'
                          : 'border-white/[0.06] bg-panel/80 hover:border-white/[0.12]'
                      }`}
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="flex min-w-0 items-center gap-2.5">
                          <div className={`rounded-lg bg-white/[0.04] p-2 ${tm.color}`}>
                            {isRunning ? <Loader2 className="h-4 w-4 animate-spin" /> : <Icon className="h-4 w-4" />}
                          </div>
                          <div className="min-w-0">
                            <div className="truncate text-sm font-medium text-zinc-100">{t.title}</div>
                            <div className="mt-0.5 flex items-center gap-2 text-[11px] text-zinc-500">
                              <span>{tm.label}</span>
                              <span>·</span>
                              <span>{t.trigger_source}</span>
                              <span>·</span>
                              <span>{formatTime(t.created_at).slice(5)}</span>
                            </div>
                          </div>
                        </div>
                        <div className="flex shrink-0 items-center gap-1.5">
                          <Badge tone={sm.tone}>{sm.label}</Badge>
                          {isRunning && (
                            <button
                              onClick={(e) => cancelTask(t.id, e)}
                              title="取消任务"
                              className="rounded-md p-1 text-zinc-400 hover:bg-rose-500/20 hover:text-rose-300"
                            >
                              <Square className="h-3 w-3 fill-current" />
                            </button>
                          )}
                        </div>
                      </div>

                      {isRunning && (
                        <div className="mt-3">
                          <div className="mb-1 flex items-center justify-between text-[11px] text-zinc-400">
                            <span className="truncate">{t.current_step}</span>
                            {t.progress_total > 0 && (
                              <span className="ml-2 shrink-0 tabular-nums text-violet-300">
                                {t.progress_current}/{t.progress_total} ({pct}%)
                              </span>
                            )}
                          </div>
                          <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/[0.06]">
                            {t.progress_total > 0 ? (
                              <div
                                className="h-full rounded-full bg-gradient-to-r from-violet-500 to-indigo-400 transition-all duration-300"
                                style={{ width: `${pct}%` }}
                              />
                            ) : (
                              <div className="h-full w-1/3 rounded-full bg-violet-500 animate-indeterminate" />
                            )}
                          </div>
                        </div>
                      )}

                      {!isRunning && (t.summary || t.error_message) && (
                        <div
                          className={`mt-2 flex items-center gap-1.5 truncate text-xs ${
                            t.status === 'failed' ? 'text-rose-400' : 'text-zinc-400'
                          }`}
                        >
                          {t.status === 'done' && <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-emerald-400" />}
                          {t.status === 'failed' && <XCircle className="h-3.5 w-3.5 shrink-0 text-rose-400" />}
                          <span className="truncate">{t.error_message || t.summary}</span>
                        </div>
                      )}
                    </div>
                  )
                })}
                {tasks.length === 0 && (
                  <div className="card py-16 text-center text-xs text-zinc-500">暂无后台任务记录</div>
                )}
              </div>
            </div>

            {/* Right: task log viewer */}
            <div className="flex flex-col overflow-hidden rounded-2xl border border-white/[0.07] bg-zinc-950/80 shadow-glow lg:col-span-7">
              <div className="flex items-center justify-between border-b border-white/[0.06] bg-panel/80 px-4 py-3">
                <div className="flex min-w-0 items-center gap-2">
                  <Terminal className="h-4 w-4 shrink-0 text-violet-400" />
                  <span className="truncate text-xs font-medium text-zinc-200">
                    {selectedTask ? selectedTask.title : '任务日志'}
                  </span>
                  {selectedTask?.status === 'running' && (
                    <span className="flex items-center gap-1 text-[10px] text-emerald-400">
                      <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-emerald-400" /> LIVE
                    </span>
                  )}
                </div>
                <select
                  className="rounded-md border border-white/[0.08] bg-zinc-900 px-2 py-1 text-[11px] text-zinc-300 outline-none"
                  value={levelFilter}
                  onChange={(e) => setLevelFilter(e.target.value)}
                >
                  <option value="">全部级别</option>
                  <option value="info">INFO</option>
                  <option value="warn">WARN</option>
                  <option value="error">ERROR</option>
                </select>
              </div>
              <div className="h-[60vh] overflow-y-auto p-3.5 font-mono text-xs leading-relaxed">
                {!selectedTask ? (
                  <div className="flex h-full items-center justify-center text-zinc-600">
                    点击左侧任务查看执行日志与匹配详情
                  </div>
                ) : filteredLogs.length === 0 ? (
                  <div className="flex h-full items-center justify-center text-zinc-600">暂无日志输出</div>
                ) : (
                  filteredLogs.map((l) => (
                    <div key={l.id} className="flex gap-3 rounded px-1.5 py-0.5 hover:bg-white/[0.03]">
                      <span className="shrink-0 tabular-nums text-zinc-600">
                        {formatTime(l.timestamp).slice(11)}
                      </span>
                      <span
                        className={`w-11 shrink-0 font-semibold uppercase ${
                          l.level === 'error'
                            ? 'text-rose-400'
                            : l.level === 'warn'
                            ? 'text-amber-400'
                            : 'text-violet-400'
                        }`}
                      >
                        {l.level}
                      </span>
                      <span className="break-all text-zinc-200">{l.message}</span>
                    </div>
                  ))
                )}
                <div ref={logEndRef} />
              </div>
            </div>
          </div>
        </>
      )}
    </div>
  )
}
