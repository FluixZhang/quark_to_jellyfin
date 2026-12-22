import React, { useEffect, useState } from 'react'
import { ChevronLeft, ChevronRight, File, FileVideo, Folder, HardDrive, Loader2, RefreshCw, Trash2 } from 'lucide-react'
import { api, formatBytes, formatTime } from '../api'
import Badge from '../components/Badge'

const VIDEO_EXTS = new Set(['mp4', 'mkv', 'avi', 'mov', 'wmv', 'flv', 'ts', 'm2ts', 'webm', 'm4v', 'rmvb'])

function isVideoName(name = '') {
  const idx = name.lastIndexOf('.')
  if (idx < 0) return false
  return VIDEO_EXTS.has(name.slice(idx + 1).toLowerCase())
}

function normalizeTs(ts) {
  if (!ts) return 0
  return ts > 1e12 ? Math.floor(ts / 1000) : ts
}

export default function QuarkFiles({ toast }) {
  const [stack, setStack] = useState([{ fid: '0', name: '根目录' }])
  const [items, setItems] = useState([])
  const [loading, setLoading] = useState(false)
  const [selected, setSelected] = useState(new Set())
  const [deleting, setDeleting] = useState(false)

  const current = stack[stack.length - 1]
  const currentPath =
    stack.length <= 1 ? '' : '/' + stack.slice(1).map((s) => s.name).join('/')

  const loadDir = async (fid) => {
    setLoading(true)
    setSelected(new Set())
    try {
      const r = await api(`/admin/api/quark/files?fid=${encodeURIComponent(fid)}`)
      setItems(r.items || [])
    } catch (e) {
      toast(e.message, true)
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    loadDir(current.fid)
  }, [current.fid])

  const enterDir = (item) => {
    if (!item.dir) return
    setStack((prev) => [...prev, { fid: item.fid, name: item.name }])
  }

  const goToCrumb = (idx) => {
    if (idx === stack.length - 1) return
    setStack((prev) => prev.slice(0, idx + 1))
  }

  const goUp = () => {
    if (stack.length <= 1) return
    setStack((prev) => prev.slice(0, -1))
  }

  const toggleSelect = (fid) => {
    setSelected((prev) => {
      const n = new Set(prev)
      if (n.has(fid)) n.delete(fid)
      else n.add(fid)
      return n
    })
  }

  const toggleAll = () => {
    if (selected.size === items.length && items.length > 0) {
      setSelected(new Set())
    } else {
      setSelected(new Set(items.map((i) => i.fid)))
    }
  }

  const performDelete = async (targetItems) => {
    if (!targetItems || targetItems.length === 0) return
    const linked = Array.from(
      new Set(targetItems.flatMap((i) => i.linked_libraries || []))
    )
    const names =
      targetItems.length === 1
        ? `「${targetItems[0].name}」`
        : `${targetItems.length} 项内容`
    const tip =
      linked.length > 0
        ? `\n\n注意：所选内容关联了媒体库【${linked.join('、')}】，删除后将自动联动刷新对应媒体库。`
        : '\n\n删除后将移入夸克网盘回收站；若属于某媒体库目录，也会自动触发联动同步。'
    if (!confirm(`确认从夸克网盘删除 ${names}？${tip}`)) return

    setDeleting(true)
    try {
      const payload = {
        items: targetItems.map((i) => ({
          fid: i.fid,
          path: `${currentPath}/${i.name}`.replace(/\/+/g, '/'),
        })),
      }
      const r = await api('/admin/api/quark/files/delete', {
        method: 'POST',
        body: JSON.stringify(payload),
      })
      const libsMsg =
        r.affected_libraries && r.affected_libraries.length > 0
          ? `，已联动刷新媒体库：${r.affected_libraries.join('、')}`
          : ''
      toast(`已删除 ${r.deleted} 项${libsMsg}`)
      loadDir(current.fid)
    } catch (e) {
      toast(e.message, true)
    } finally {
      setDeleting(false)
    }
  }

  const selectedItems = items.filter((i) => selected.has(i.fid))

  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div>
          <h2 className="text-xl font-semibold tracking-tight">网盘文件</h2>
          <p className="mt-0.5 text-xs text-zinc-400">浏览并删除夸克网盘文件与目录；删除关联媒体库的内容时会自动联动同步。</p>
        </div>
        <div className="flex flex-wrap gap-2">
          {selectedItems.length > 0 && (
            <button
              onClick={() => performDelete(selectedItems)}
              disabled={deleting}
              className="btn-danger text-xs"
            >
              {deleting ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Trash2 className="h-3.5 w-3.5" />}
              删除选中 ({selectedItems.length})
            </button>
          )}
          <button onClick={() => loadDir(current.fid)} disabled={loading} className="btn-sec text-xs">
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`} /> 刷新
          </button>
        </div>
      </div>

      <div className="card space-y-3">
        {/* Breadcrumb bar */}
        <div className="flex flex-wrap items-center gap-1.5 border-b border-white/[0.06] pb-3 text-xs">
          <button
            onClick={goUp}
            disabled={stack.length <= 1}
            className="btn-sec px-2 py-1 text-xs disabled:opacity-40"
          >
            <ChevronLeft className="h-3.5 w-3.5" /> 上一级
          </button>
          <div className="ml-1 flex flex-wrap items-center gap-1 text-zinc-400">
            <HardDrive className="mr-1 h-3.5 w-3.5 text-violet-400" />
            {stack.map((s, idx) => (
              <React.Fragment key={`${s.fid}-${idx}`}>
                {idx > 0 && <ChevronRight className="h-3 w-3 text-zinc-600" />}
                <button
                  onClick={() => goToCrumb(idx)}
                  className={`rounded px-1.5 py-0.5 transition ${
                    idx === stack.length - 1
                      ? 'font-medium text-zinc-100'
                      : 'hover:bg-white/[0.06] hover:text-zinc-200'
                  }`}
                >
                  {s.name}
                </button>
              </React.Fragment>
            ))}
          </div>
        </div>

        {/* File list */}
        <div className="overflow-x-auto">
          <table className="w-full text-left text-sm">
            <thead className="border-b border-white/[0.07] text-xs text-zinc-400">
              <tr>
                <th className="w-8 py-2 pr-2">
                  <input
                    type="checkbox"
                    checked={items.length > 0 && selected.size === items.length}
                    onChange={toggleAll}
                    className="rounded border-slate-600 bg-zinc-900 accent-violet-500"
                  />
                </th>
                <th className="py-2 pr-3">名称</th>
                <th className="py-2 pr-3">媒体库关联</th>
                <th className="py-2 pr-3">大小</th>
                <th className="py-2 pr-3">修改时间</th>
                <th className="py-2 text-right">操作</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-white/[0.06]">
              {loading ? (
                <tr>
                  <td colSpan={6} className="py-12 text-center text-xs text-zinc-500">
                    <Loader2 className="mx-auto mb-2 h-5 w-5 animate-spin text-violet-400" />
                    加载目录中...
                  </td>
                </tr>
              ) : items.length === 0 ? (
                <tr>
                  <td colSpan={6} className="py-12 text-center text-xs text-zinc-500">
                    此目录为空
                  </td>
                </tr>
              ) : (
                items.map((item) => {
                  const isVid = !item.dir && isVideoName(item.name)
                  return (
                    <tr key={item.fid} className="transition hover:bg-white/[0.02]">
                      <td className="py-2.5 pr-2">
                        <input
                          type="checkbox"
                          checked={selected.has(item.fid)}
                          onChange={() => toggleSelect(item.fid)}
                          className="rounded border-slate-600 bg-zinc-900 accent-violet-500"
                        />
                      </td>
                      <td className="max-w-md py-2.5 pr-3">
                        <button
                          onClick={() => item.dir && enterDir(item)}
                          className={`flex min-w-0 items-center gap-2.5 text-left ${
                            item.dir ? 'cursor-pointer hover:text-violet-300' : 'cursor-default'
                          }`}
                          title={item.name}
                        >
                          {item.dir ? (
                            <Folder className="h-4 w-4 shrink-0 text-amber-400" />
                          ) : isVid ? (
                            <FileVideo className="h-4 w-4 shrink-0 text-violet-400" />
                          ) : (
                            <File className="h-4 w-4 shrink-0 text-zinc-500" />
                          )}
                          <span className="truncate">{item.name}</span>
                        </button>
                      </td>
                      <td className="py-2.5 pr-3">
                        {item.linked_libraries && item.linked_libraries.length > 0 ? (
                          <div className="flex flex-wrap gap-1">
                            {item.linked_libraries.map((ln) => (
                              <Badge key={ln} tone="info">{ln}</Badge>
                            ))}
                          </div>
                        ) : (
                          <span className="text-xs text-zinc-600">—</span>
                        )}
                      </td>
                      <td className="whitespace-nowrap py-2.5 pr-3 font-mono text-xs text-zinc-400">
                        {item.dir ? '目录' : formatBytes(item.size)}
                      </td>
                      <td className="whitespace-nowrap py-2.5 pr-3 text-xs text-zinc-500">
                        {formatTime(normalizeTs(item.updated_at))}
                      </td>
                      <td className="whitespace-nowrap py-2.5 text-right">
                        <button
                          onClick={() => performDelete([item])}
                          disabled={deleting}
                          className="btn-danger px-2.5 py-1 text-xs"
                          title="删除"
                        >
                          <Trash2 className="h-3.5 w-3.5" /> 删除
                        </button>
                      </td>
                    </tr>
                  )
                })
              )}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  )
}
