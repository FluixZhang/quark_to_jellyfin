import React, { useEffect, useState } from 'react'
import { ChevronLeft, Folder, Loader2, X, Check } from 'lucide-react'
import { api } from '../api'

export default function QuarkDirPicker({ open, onClose, onSelect, initialFid = '0', initialPath = '/' }) {
  const [stack, setStack] = useState([{ fid: initialFid, path: initialPath }])
  const [dirs, setDirs] = useState([])
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')

  const current = stack[stack.length - 1]

  useEffect(() => {
    if (!open) return
    setStack([{ fid: '0', path: '/' }])
  }, [open])

  useEffect(() => {
    if (!open) return
    let cancelled = false
    setLoading(true)
    setError('')
    api(`/admin/api/quark/dirs?fid=${encodeURIComponent(current.fid)}`)
      .then((r) => {
        if (!cancelled) setDirs(r.dirs || [])
      })
      .catch((e) => {
        if (!cancelled) setError(e.message)
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [open, current.fid])

  if (!open) return null

  const enter = (d) => {
    const nextPath = (current.path === '/' ? '' : current.path) + '/' + d.name
    setStack((s) => [...s, { fid: d.fid, path: nextPath }])
  }

  const goUp = () => {
    if (stack.length > 1) setStack((s) => s.slice(0, -1))
  }

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm">
      <div className="w-full max-w-lg rounded-2xl border border-white/[0.1] bg-panel shadow-2xl">
        <div className="flex items-center justify-between border-b border-white/[0.07] px-5 py-4">
          <h3 className="text-base font-semibold">选择夸克网盘目录</h3>
          <button onClick={onClose} className="rounded-lg p-1 text-zinc-400 hover:bg-white/[0.05] hover:text-white">
            <X className="h-5 w-5" />
          </button>
        </div>

        <div className="p-4">
          <div className="mb-3 flex items-center gap-2 rounded-lg border border-white/[0.07] bg-zinc-950/70 px-3 py-2 text-sm">
            <button onClick={goUp} disabled={stack.length <= 1} className="btn-sec px-2 py-1 text-xs">
              <ChevronLeft className="h-4 w-4" /> 上级
            </button>
            <span className="truncate font-mono text-xs text-violet-300">{current.path}</span>
          </div>

          {error && (
            <div className="mb-3 rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300">
              {error}
            </div>
          )}

          <div className="h-72 overflow-y-auto rounded-lg border border-white/[0.07] bg-zinc-950/50 p-1.5">
            {loading ? (
              <div className="flex h-full items-center justify-center text-zinc-400">
                <Loader2 className="mr-2 h-5 w-5 animate-spin" /> 加载目录中...
              </div>
            ) : dirs.length === 0 ? (
              <div className="flex h-full items-center justify-center text-sm text-zinc-500">
                当前目录无子文件夹
              </div>
            ) : (
              dirs.map((d) => (
                <button
                  key={d.fid}
                  onClick={() => enter(d)}
                  className="flex w-full items-center justify-between rounded-lg px-3 py-2 text-left text-sm transition hover:bg-white/[0.05]/80"
                >
                  <span className="flex items-center gap-2.5 truncate">
                    <Folder className="h-4 w-4 shrink-0 text-amber-400" />
                    <span className="truncate">{d.name}</span>
                  </span>
                  <span className="ml-2 shrink-0 font-mono text-[11px] text-zinc-500">{d.fid.slice(0, 8)}</span>
                </button>
              ))
            )}
          </div>
        </div>

        <div className="flex items-center justify-between border-t border-white/[0.07] px-5 py-3.5">
          <span className="truncate text-xs text-zinc-400">将选择：{current.path}</span>
          <div className="flex gap-2">
            <button onClick={onClose} className="btn-sec">取消</button>
            <button
              onClick={() => {
                onSelect(current.fid, current.path)
                onClose()
              }}
              className="btn-primary"
            >
              <Check className="h-4 w-4" /> 选择当前目录
            </button>
          </div>
        </div>
      </div>
    </div>
  )
}
