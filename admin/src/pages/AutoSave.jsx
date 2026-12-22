import React, { useEffect, useState } from 'react'
import {
  ChevronLeft,
  Copy,
  Download,
  Edit2,
  Eye,
  FileVideo,
  Folder,
  FolderTree,
  Link2,
  Loader2,
  Play,
  RefreshCw,
  Trash2,
  X,
} from 'lucide-react'
import { api, formatBytes, formatTime } from '../api'
import Badge from '../components/Badge'
import QuarkDirPicker from '../components/QuarkDirPicker'

function buildRelPath(stack, fileName) {
  const parts = stack
    .slice(1)
    .map((s) => s.name)
    .filter(Boolean)
  parts.push(fileName)
  return '/' + parts.join('/')
}

function toggleTargetInList(prev, item) {
  const exists = prev.some((t) => t.fid === item.fid)
  if (exists) {
    return prev.filter((t) => t.fid !== item.fid)
  }
  const p = item.path || ''
  // Remove any descendants (if selecting a parent dir) and any ancestors (if selecting a child)
  const filtered = prev.filter((t) => {
    const tp = t.path || ''
    if (!p || !tp) return true
    if (tp.startsWith(p + '/')) return false
    if (p.startsWith(tp + '/')) return false
    return true
  })
  return [...filtered, item]
}

function selectAllInCurrentDir(prev, pdirFid, stack, files) {
  let next = [...prev]
  for (const f of files || []) {
    const path = buildRelPath(stack, f.file_name)
    if (!next.some((t) => t.fid === f.fid)) {
      next = toggleTargetInList(next, {
        pdir_fid: pdirFid,
        fid: f.fid,
        name: f.file_name,
        path,
        dir: !!f.dir,
      })
    }
  }
  return next
}

function summarizeTargets(targets) {
  if (!targets || targets.length === 0) return '全部根目录'
  const labels = targets.map((t) => t.path || t.name || t.fid)
  if (labels.length <= 2) return labels.join('，')
  return `${labels.slice(0, 2).join('，')} 等 ${labels.length} 项`
}

function ShareSourceBrowser({
  shareInfo,
  shareStack,
  selectedTargets,
  onChangeTargets,
  onNavigateUp,
  onNavigateInto,
  parsing,
}) {
  if (!shareInfo) return null
  const pdirFid = shareInfo.pdir_fid || '0'
  const files = shareInfo.files || []

  const isSelected = (fid) => selectedTargets.some((t) => t.fid === fid)
  const hasSelectedAncestor = (path) =>
    !!path && selectedTargets.some((t) => t.path && path.startsWith(t.path + '/'))
  const countSelectedChildren = (path) =>
    path ? selectedTargets.filter((t) => t.path && t.path.startsWith(path + '/')).length : 0

  return (
    <div className="space-y-2.5 rounded-xl border border-white/[0.07] bg-zinc-950/60 p-3">
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <div className="flex min-w-0 items-center gap-2">
          <button
            type="button"
            onClick={onNavigateUp}
            disabled={parsing || shareStack.length <= 1}
            className="btn-sec px-2 py-1 text-xs"
          >
            <ChevronLeft className="h-3.5 w-3.5" /> 返回
          </button>
          <span className="truncate font-medium text-violet-300">{shareInfo.title || shareInfo.pwd_id}</span>
          <span className="truncate text-zinc-500">({shareStack.map((s) => s.name).join(' / ')})</span>
          {parsing && <Loader2 className="h-3.5 w-3.5 animate-spin text-violet-400" />}
        </div>
        <div className="flex shrink-0 gap-3">
          <button
            type="button"
            onClick={() => onChangeTargets(selectAllInCurrentDir(selectedTargets, pdirFid, shareStack, files))}
            className="text-violet-400 hover:underline"
          >
            全选当前目录
          </button>
          <button
            type="button"
            onClick={() => onChangeTargets([])}
            className="text-zinc-400 hover:underline"
          >
            清空全部已选
          </button>
        </div>
      </div>

      {selectedTargets.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5 rounded-lg border border-violet-500/20 bg-violet-500/[0.06] px-2.5 py-2 text-[11px]">
          <span className="mr-1 font-medium text-violet-300">已选 {selectedTargets.length} 项：</span>
          {selectedTargets.map((t) => (
            <span
              key={t.fid}
              className="inline-flex items-center gap-1 rounded-md border border-white/[0.1] bg-zinc-900/90 px-2 py-0.5 font-mono text-zinc-200"
              title={t.path || t.name}
            >
              <span className="max-w-[220px] truncate">{t.path || t.name || t.fid}</span>
              <button
                type="button"
                onClick={() => onChangeTargets(selectedTargets.filter((x) => x.fid !== t.fid))}
                className="text-zinc-400 hover:text-rose-400"
              >
                <X className="h-3 w-3" />
              </button>
            </span>
          ))}
        </div>
      )}

      <div className="max-h-56 divide-y divide-white/[0.06] overflow-y-auto">
        {files.map((f) => {
          const fullPath = buildRelPath(shareStack, f.file_name)
          const checked = isSelected(f.fid)
          const ancestorSelected = hasSelectedAncestor(fullPath)
          const childCount = f.dir ? countSelectedChildren(fullPath) : 0
          return (
            <div key={f.fid} className="flex items-center justify-between py-1.5 text-sm">
              <label className="flex min-w-0 flex-1 cursor-pointer items-center gap-2.5">
                <input
                  type="checkbox"
                  checked={checked}
                  onChange={() =>
                    onChangeTargets(
                      toggleTargetInList(selectedTargets, {
                        pdir_fid: pdirFid,
                        fid: f.fid,
                        name: f.file_name,
                        path: fullPath,
                        dir: !!f.dir,
                      })
                    )
                  }
                  className="rounded border-slate-600 bg-zinc-900 accent-violet-500"
                />
                {f.dir ? (
                  <Folder className="h-4 w-4 shrink-0 text-amber-400" />
                ) : (
                  <FileVideo className="h-4 w-4 shrink-0 text-violet-400" />
                )}
                <span className="truncate">{f.file_name}</span>
                {ancestorSelected && (
                  <span className="shrink-0 rounded bg-violet-500/15 px-1.5 py-0.5 text-[10px] text-violet-300">
                    父目录已选
                  </span>
                )}
                {childCount > 0 && (
                  <span className="shrink-0 rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-300">
                    已选 {childCount} 项子内容
                  </span>
                )}
              </label>
              <div className="ml-3 flex shrink-0 items-center gap-3 text-xs text-zinc-500">
                {!f.dir && <span>{formatBytes(f.size)}</span>}
                {f.dir && (
                  <button
                    type="button"
                    onClick={() => onNavigateInto(f.fid, f.file_name)}
                    className="text-violet-400 hover:underline"
                  >
                    进入
                  </button>
                )}
              </div>
            </div>
          )
        })}
        {files.length === 0 && (
          <div className="py-6 text-center text-xs text-zinc-500">当前目录为空</div>
        )}
      </div>
    </div>
  )
}

export default function AutoSave({ toast }) {
  const [url, setUrl] = useState('')
  const [passcode, setPasscode] = useState('')
  const [parsing, setParsing] = useState(false)
  const [saving, setSaving] = useState(false)

  const [shareInfo, setShareInfo] = useState(null) // { pwd_id, title, files, pdir_fid }
  const [shareStack, setShareStack] = useState([{ fid: '0', name: '根目录' }])
  const [selectedTargets, setSelectedTargets] = useState([])

  const [libraries, setLibraries] = useState([])
  const [targetFid, setTargetFid] = useState('')
  const [targetPath, setTargetPath] = useState('/')
  const [libraryId, setLibraryId] = useState('')
  const [autoSync, setAutoSync] = useState(true)
  const [saveAsTask, setSaveAsTask] = useState(false)
  const [taskName, setTaskName] = useState('')
  const [intervalSecs, setIntervalSecs] = useState(3600)
  const [pickerOpen, setPickerOpen] = useState(false)

  const [tasks, setTasks] = useState([])
  const [runningTaskId, setRunningTaskId] = useState(null)
  const [detailTask, setDetailTask] = useState(null)
  const [taskRuns, setTaskRuns] = useState([])
  const [loadingRuns, setLoadingRuns] = useState(false)
  const [selectedRunId, setSelectedRunId] = useState(null)
  const [runLogs, setRunLogs] = useState([])
  const [loadingLogs, setLoadingLogs] = useState(false)

  // Edit task modal state
  const [editTask, setEditTask] = useState(null)
  const [editName, setEditName] = useState('')
  const [editInterval, setEditInterval] = useState(3600)
  const [editAutoSync, setEditAutoSync] = useState(true)
  const [editTargetFid, setEditTargetFid] = useState('')
  const [editTargetPath, setEditTargetPath] = useState('/')
  const [editLibraryId, setEditLibraryId] = useState('')
  const [editTargets, setEditTargets] = useState([])
  const [editShareInfo, setEditShareInfo] = useState(null)
  const [editShareStack, setEditShareStack] = useState([{ fid: '0', name: '根目录' }])
  const [editParsing, setEditParsing] = useState(false)
  const [editSaving, setEditSaving] = useState(false)
  const [editPickerOpen, setEditPickerOpen] = useState(false)

  const loadMeta = async () => {
    try {
      const [lr, tr] = await Promise.all([api('/admin/api/libraries'), api('/admin/api/save/tasks')])
      setLibraries(lr.libraries || [])
      setTasks(tr.tasks || [])
      if (!targetFid && lr.libraries && lr.libraries.length > 0) {
        setTargetFid(lr.libraries[0].quark_fid)
        setTargetPath(lr.libraries[0].quark_path)
        setLibraryId(lr.libraries[0].id)
      }
    } catch (e) {
      toast(e.message, true)
    }
  }

  useEffect(() => {
    loadMeta()
  }, [])

  const parseShare = async (pdirFid = '0', pushName = null, resetSelection = false) => {
    if (!url.trim()) return toast('请先粘贴夸克分享链接', true)
    setParsing(true)
    try {
      const r = await api('/admin/api/save/parse', {
        method: 'POST',
        body: JSON.stringify({ url: url.trim(), passcode: passcode.trim() || null, pdir_fid: pdirFid }),
      })
      setShareInfo(r)
      if (r.passcode && !passcode) setPasscode(r.passcode)
      if (r.title && !taskName) setTaskName(r.title)
      if (resetSelection) {
        setSelectedTargets([])
      }
      if (pushName) {
        setShareStack((s) => [...s, { fid: pdirFid, name: pushName }])
      } else if (pdirFid === '0') {
        setShareStack([{ fid: '0', name: '根目录' }])
      }
    } catch (e) {
      toast(e.message, true)
    } finally {
      setParsing(false)
    }
  }

  const shareUp = () => {
    if (shareStack.length <= 1) return
    const next = shareStack.slice(0, -1)
    setShareStack(next)
    parseShare(next[next.length - 1].fid)
  }

  const executeSave = async () => {
    if (!url.trim()) return toast('请填写夸克分享链接', true)
    if (!targetFid) return toast('请选择保存目录', true)
    if (shareInfo && selectedTargets.length === 0) {
      return toast('请至少勾选一个要转存的文件/目录（或点击「全选当前目录」）', true)
    }
    setSaving(true)
    try {
      const r = await api('/admin/api/save/execute', {
        method: 'POST',
        body: JSON.stringify({
          url: url.trim(),
          passcode: passcode.trim() || null,
          pdir_fid: shareInfo ? shareInfo.pdir_fid : '0',
          source_targets: shareInfo ? selectedTargets : null,
          target_fid: targetFid,
          target_path: targetPath,
          library_id: libraryId || null,
          auto_sync: autoSync,
          save_as_task: saveAsTask,
          task_name: taskName.trim() || null,
          interval_secs: Number(intervalSecs) || 0,
        }),
      })
      toast(
        `转存完成：新增 ${r.saved}，跳过 ${r.skipped}${r.synced_library ? '，已触发媒体库同步与刮削' : ''}`
      )
      loadMeta()
    } catch (e) {
      toast(e.message, true)
    } finally {
      setSaving(false)
    }
  }

  const runTask = async (t) => {
    setRunningTaskId(t.id)
    try {
      const r = await api(`/admin/api/save/tasks/${t.id}/run`, { method: 'POST' })
      toast(`「${t.name}」执行完成：新增 ${r.saved}，跳过 ${r.skipped}`)
      loadMeta()
    } catch (e) {
      toast(e.message, true)
    } finally {
      setRunningTaskId(null)
    }
  }

  const toggleTask = async (t) => {
    try {
      await api(`/admin/api/save/tasks/${t.id}`, {
        method: 'PUT',
        body: JSON.stringify({ enabled: !t.enabled }),
      })
      loadMeta()
    } catch (e) {
      toast(e.message, true)
    }
  }

  const deleteTask = async (t) => {
    if (!confirm(`确认删除追更任务「${t.name}」？`)) return
    await api(`/admin/api/save/tasks/${t.id}`, { method: 'DELETE' })
    toast('已删除任务')
    if (detailTask?.id === t.id) setDetailTask(null)
    if (editTask?.id === t.id) setEditTask(null)
    loadMeta()
  }

  const parseEditShare = async (taskObj, pdirFid = '0', pushName = null) => {
    setEditParsing(true)
    try {
      const r = await api('/admin/api/save/parse', {
        method: 'POST',
        body: JSON.stringify({
          url: taskObj.share_url,
          passcode: taskObj.passcode || null,
          pdir_fid: pdirFid,
        }),
      })
      setEditShareInfo(r)
      if (pushName) {
        setEditShareStack((s) => [...s, { fid: pdirFid, name: pushName }])
      } else if (pdirFid === '0') {
        setEditShareStack([{ fid: '0', name: '根目录' }])
      }
    } catch (e) {
      toast(e.message, true)
    } finally {
      setEditParsing(false)
    }
  }

  const openEditTask = (t) => {
    setEditTask(t)
    setEditName(t.name || '')
    setEditInterval(t.interval_secs ?? 3600)
    setEditAutoSync(!!t.auto_sync)
    setEditTargetFid(t.target_fid || '')
    setEditTargetPath(t.target_path || '/')
    setEditLibraryId(t.library_id || '')
    setEditTargets(Array.isArray(t.source_targets) ? t.source_targets : [])
    setEditShareInfo(null)
    setEditShareStack([{ fid: '0', name: '根目录' }])
    parseEditShare(t, '0')
  }

  const editShareUp = () => {
    if (!editTask || editShareStack.length <= 1) return
    const next = editShareStack.slice(0, -1)
    setEditShareStack(next)
    parseEditShare(editTask, next[next.length - 1].fid)
  }

  const saveEditTask = async () => {
    if (!editTask) return
    setEditSaving(true)
    try {
      const r = await api(`/admin/api/save/tasks/${editTask.id}`, {
        method: 'PUT',
        body: JSON.stringify({
          name: editName.trim() || editTask.name,
          interval_secs: Number(editInterval) || 0,
          auto_sync: editAutoSync,
          target_fid: editTargetFid,
          target_path: editTargetPath,
          library_id: editLibraryId,
          source_targets: editTargets,
        }),
      })
      toast('追更任务已更新')
      setEditTask(null)
      if (detailTask?.id === editTask.id && r.task) {
        setDetailTask(r.task)
      }
      loadMeta()
    } catch (e) {
      toast(e.message, true)
    } finally {
      setEditSaving(false)
    }
  }

  const copyText = async (text, label = '内容') => {
    if (!text) return
    try {
      await navigator.clipboard.writeText(text)
      toast(`${label}已复制到剪贴板`)
    } catch {
      prompt(`复制${label}：`, text)
    }
  }

  const loadRunLogs = async (runId) => {
    setSelectedRunId(runId)
    setLoadingLogs(true)
    try {
      const r = await api(`/admin/api/tasks/${runId}/logs`)
      setRunLogs(r.logs || [])
    } catch (e) {
      toast(e.message, true)
    } finally {
      setLoadingLogs(false)
    }
  }

  const openTaskDetail = async (t) => {
    setDetailTask(t)
    setTaskRuns([])
    setSelectedRunId(null)
    setRunLogs([])
    setLoadingRuns(true)
    try {
      const r = await api('/admin/api/tasks?type=save')
      const expected = `追更「${t.name}」`
      const matched = (r.tasks || []).filter((x) => x.title === expected || (x.title && x.title.includes(t.name)))
      setTaskRuns(matched)
      if (matched.length > 0) {
        loadRunLogs(matched[0].id)
      }
    } catch (e) {
      toast(e.message, true)
    } finally {
      setLoadingRuns(false)
    }
  }

  return (
    <div className="space-y-6">
      <div>
        <h2 className="text-xl font-bold">自动转存</h2>
        <p className="text-xs text-zinc-400">
          粘贴夸克分享链接（支持直接粘贴含提取码的整段文本），可按需进入嵌套子目录多选要转存的源目录，并保存为定时追更任务。
        </p>
      </div>

      <div className="card space-y-4">
        <div className="grid grid-cols-1 gap-3 md:grid-cols-4">
          <div className="md:col-span-3">
            <label className="mb-1 block text-xs text-zinc-400">夸克分享链接 / 文本</label>
            <input
              className="input"
              value={url}
              onChange={(e) => setUrl(e.target.value)}
              placeholder="例如：https://pan.quark.cn/s/xxxxxxxx 提取码：abcd"
            />
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">提取码（可选，自动识别）</label>
            <div className="flex gap-2">
              <input
                className="input"
                value={passcode}
                onChange={(e) => setPasscode(e.target.value)}
                placeholder="4 位"
              />
              <button onClick={() => parseShare('0', null, true)} disabled={parsing} className="btn-sec shrink-0">
                {parsing ? <Loader2 className="h-4 w-4 animate-spin" /> : <Link2 className="h-4 w-4" />}
                解析
              </button>
            </div>
          </div>
        </div>

        <ShareSourceBrowser
          shareInfo={shareInfo}
          shareStack={shareStack}
          selectedTargets={selectedTargets}
          onChangeTargets={setSelectedTargets}
          onNavigateUp={shareUp}
          onNavigateInto={(fid, name) => parseShare(fid, name)}
          parsing={parsing}
        />

        <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
          <div>
            <label className="mb-1 block text-xs text-zinc-400">快捷选择媒体库</label>
            <select
              className="input"
              value={libraryId}
              onChange={(e) => {
                const lid = e.target.value
                setLibraryId(lid)
                const lib = libraries.find((l) => l.id === lid)
                if (lib) {
                  setTargetFid(lib.quark_fid)
                  setTargetPath(lib.quark_path)
                }
              }}
            >
              <option value="">不指定（自动按路径匹配）</option>
              {libraries.map((l) => (
                <option key={l.id} value={l.id}>
                  {l.name} ({l.quark_path})
                </option>
              ))}
            </select>
          </div>
          <div className="md:col-span-2">
            <label className="mb-1 block text-xs text-zinc-400">目标保存目录</label>
            <div className="flex gap-2">
              <input className="input font-mono text-xs" value={targetPath} readOnly />
              <button onClick={() => setPickerOpen(true)} className="btn-sec shrink-0">
                <Folder className="h-4 w-4" /> 浏览目录
              </button>
            </div>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-5 text-sm">
          <label className="flex cursor-pointer items-center gap-2">
            <input
              type="checkbox"
              checked={autoSync}
              onChange={(e) => setAutoSync(e.target.checked)}
              className="accent-violet-500"
            />
            转存后自动同步对应媒体库并更新元信息
          </label>
          <label className="flex cursor-pointer items-center gap-2">
            <input
              type="checkbox"
              checked={saveAsTask}
              onChange={(e) => setSaveAsTask(e.target.checked)}
              className="accent-violet-500"
            />
            同时保存为定时追更任务（记住已选源目录，自动跳过已存在文件）
          </label>
        </div>

        {saveAsTask && (
          <div className="grid grid-cols-1 gap-3 rounded-xl border border-white/[0.07] bg-zinc-950/50 p-3 md:grid-cols-2">
            <div>
              <label className="mb-1 block text-xs text-zinc-400">任务名称</label>
              <input
                className="input"
                value={taskName}
                onChange={(e) => setTaskName(e.target.value)}
                placeholder="例如：良陈美锦追更"
              />
            </div>
            <div>
              <label className="mb-1 block text-xs text-zinc-400">检查间隔（秒，最小 300）</label>
              <input
                className="input"
                type="number"
                value={intervalSecs}
                onChange={(e) => setIntervalSecs(e.target.value)}
              />
            </div>
          </div>
        )}

        <div className="flex justify-end">
          <button onClick={executeSave} disabled={saving} className="btn-primary px-6">
            {saving ? <Loader2 className="h-4 w-4 animate-spin" /> : <Download className="h-4 w-4" />}
            立即转存{shareInfo ? ` (${selectedTargets.length} 项)` : ''}
          </button>
        </div>
      </div>

      <div className="card">
        <div className="mb-3 flex items-center justify-between">
          <h3 className="text-sm font-semibold">定时追更任务</h3>
          <button onClick={loadMeta} className="btn-sec px-2.5 py-1 text-xs">
            <RefreshCw className="h-3.5 w-3.5" /> 刷新
          </button>
        </div>
        <div className="overflow-x-auto">
          <table className="w-full text-left text-sm">
            <thead className="border-b border-white/[0.07] text-xs text-zinc-400">
              <tr>
                <th className="py-2 pr-3">名称</th>
                <th className="py-2 pr-3">监控源目录</th>
                <th className="py-2 pr-3">目标目录</th>
                <th className="py-2 pr-3">间隔</th>
                <th className="py-2 pr-3">上次运行</th>
                <th className="py-2 pr-3">状态</th>
                <th className="py-2 text-right">操作</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-white/[0.06]">
              {tasks.map((t) => {
                const st = Array.isArray(t.source_targets) ? t.source_targets : []
                return (
                  <tr key={t.id}>
                    <td className="py-2.5 pr-3 font-medium">
                      <button onClick={() => openTaskDetail(t)} className="text-left hover:text-violet-300 hover:underline">
                        {t.name}
                      </button>
                    </td>
                    <td className="max-w-[220px] py-2.5 pr-3 text-xs">
                      <button
                        onClick={() => openEditTask(t)}
                        className="group flex max-w-full items-center gap-1.5 text-left"
                        title={st.length > 0 ? st.map((x) => x.path || x.name || x.fid).join('\n') : '全部根目录（点击修改）'}
                      >
                        <FolderTree className="h-3.5 w-3.5 shrink-0 text-violet-400/80" />
                        <span className={`truncate font-mono ${st.length > 0 ? 'text-zinc-200' : 'text-zinc-500'} group-hover:text-violet-300`}>
                          {summarizeTargets(st)}
                        </span>
                      </button>
                    </td>
                    <td className="py-2.5 pr-3 font-mono text-xs text-zinc-400">{t.target_path}</td>
                    <td className="py-2.5 pr-3 text-xs text-zinc-400">{t.interval_secs}s</td>
                    <td className="py-2.5 pr-3 text-xs text-zinc-400">
                      <div>{formatTime(t.last_run_at)}</div>
                      <div className="text-[11px] text-zinc-500">{t.last_message || ''}</div>
                    </td>
                    <td className="py-2.5 pr-3">
                      <button onClick={() => toggleTask(t)}>
                        <Badge tone={t.enabled ? (t.last_status === 'failed' ? 'err' : 'ok') : 'muted'}>
                          {t.enabled ? (t.last_status === 'failed' ? '异常' : '启用') : '已暂停'}
                        </Badge>
                      </button>
                    </td>
                    <td className="py-2.5 text-right">
                      <div className="inline-flex gap-1.5">
                        <button
                          onClick={() => openEditTask(t)}
                          className="btn-sec px-2.5 py-1 text-xs"
                          title="编辑追更配置与源目录"
                        >
                          <Edit2 className="h-3.5 w-3.5" /> 编辑
                        </button>
                        <button
                          onClick={() => openTaskDetail(t)}
                          className="btn-sec px-2.5 py-1 text-xs"
                          title="查看明细"
                        >
                          <Eye className="h-3.5 w-3.5" /> 明细
                        </button>
                        <button
                          onClick={() => runTask(t)}
                          disabled={runningTaskId === t.id}
                          className="btn-sec px-2.5 py-1 text-xs"
                        >
                          {runningTaskId === t.id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
                          执行
                        </button>
                        <button onClick={() => deleteTask(t)} className="btn-danger px-2 py-1 text-xs">
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </td>
                  </tr>
                )
              })}
              {tasks.length === 0 && (
                <tr>
                  <td colSpan={7} className="py-8 text-center text-xs text-zinc-500">
                    暂无定时追更任务
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
      </div>

      <QuarkDirPicker
        open={pickerOpen}
        onClose={() => setPickerOpen(false)}
        onSelect={(fid, path) => {
          setTargetFid(fid)
          setTargetPath(path)
        }}
      />

      <QuarkDirPicker
        open={editPickerOpen}
        onClose={() => setEditPickerOpen(false)}
        onSelect={(fid, path) => {
          setEditTargetFid(fid)
          setEditTargetPath(path)
        }}
      />

      {editTask && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-4 backdrop-blur-md">
          <div className="flex max-h-[88vh] w-full max-w-2xl flex-col rounded-2xl border border-white/[0.1] bg-panel p-5 shadow-2xl">
            <div className="mb-4 flex items-center justify-between">
              <h3 className="text-base font-semibold">编辑追更任务：{editTask.name}</h3>
              <button onClick={() => setEditTask(null)} className="text-zinc-400 hover:text-white">
                <X className="h-5 w-5" />
              </button>
            </div>

            <div className="flex-1 space-y-4 overflow-y-auto pr-1 text-xs">
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label className="mb-1 block text-zinc-400">任务名称</label>
                  <input className="input" value={editName} onChange={(e) => setEditName(e.target.value)} />
                </div>
                <div>
                  <label className="mb-1 block text-zinc-400">检查间隔（秒）</label>
                  <input
                    className="input"
                    type="number"
                    value={editInterval}
                    onChange={(e) => setEditInterval(e.target.value)}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-zinc-400">关联媒体库</label>
                  <select
                    className="input"
                    value={editLibraryId}
                    onChange={(e) => {
                      const lid = e.target.value
                      setEditLibraryId(lid)
                      const lib = libraries.find((l) => l.id === lid)
                      if (lib) {
                        setEditTargetFid(lib.quark_fid)
                        setEditTargetPath(lib.quark_path)
                      }
                    }}
                  >
                    <option value="">不指定（自动按路径匹配）</option>
                    {libraries.map((l) => (
                      <option key={l.id} value={l.id}>
                        {l.name} ({l.quark_path})
                      </option>
                    ))}
                  </select>
                </div>
                <div>
                  <label className="mb-1 block text-zinc-400">目标保存目录</label>
                  <div className="flex gap-2">
                    <input className="input font-mono text-xs" value={editTargetPath} readOnly />
                    <button type="button" onClick={() => setEditPickerOpen(true)} className="btn-sec shrink-0">
                      <Folder className="h-3.5 w-3.5" /> 选择
                    </button>
                  </div>
                </div>
              </div>

              <label className="flex cursor-pointer items-center gap-2 text-zinc-300">
                <input
                  type="checkbox"
                  checked={editAutoSync}
                  onChange={(e) => setEditAutoSync(e.target.checked)}
                  className="accent-violet-500"
                />
                有新增文件时自动触发媒体库同步与刮削
              </label>

              <div className="space-y-2">
                <div className="flex items-center justify-between">
                  <div>
                    <div className="font-semibold text-zinc-200">监控源目录（留空则监控整个分享根目录）</div>
                    <div className="text-[11px] text-zinc-500">支持进入嵌套子目录跨层级多选</div>
                  </div>
                  <button
                    type="button"
                    onClick={() => parseEditShare(editTask, '0')}
                    disabled={editParsing}
                    className="btn-sec px-2.5 py-1 text-xs"
                  >
                    {editParsing ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />}
                    重新拉取目录
                  </button>
                </div>

                {editShareInfo ? (
                  <ShareSourceBrowser
                    shareInfo={editShareInfo}
                    shareStack={editShareStack}
                    selectedTargets={editTargets}
                    onChangeTargets={setEditTargets}
                    onNavigateUp={editShareUp}
                    onNavigateInto={(fid, name) => parseEditShare(editTask, fid, name)}
                    parsing={editParsing}
                  />
                ) : (
                  <div className="rounded-xl border border-white/[0.07] bg-zinc-950/60 p-4 text-center text-zinc-400">
                    {editParsing ? (
                      <span className="inline-flex items-center gap-2">
                        <Loader2 className="h-4 w-4 animate-spin" /> 正在解析分享目录...
                      </span>
                    ) : (
                      <span>分享目录加载失败，可点击右上角「重新拉取目录」重试</span>
                    )}
                  </div>
                )}
              </div>
            </div>

            <div className="mt-4 flex justify-end gap-2 border-t border-white/[0.07] pt-4">
              <button onClick={() => setEditTask(null)} className="btn-sec text-xs">取消</button>
              <button onClick={saveEditTask} disabled={editSaving} className="btn-primary text-xs">
                {editSaving && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                保存修改
              </button>
            </div>
          </div>
        </div>
      )}

      {detailTask && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-4 backdrop-blur-md">
          <div className="flex max-h-[85vh] w-full max-w-2xl flex-col rounded-2xl border border-white/[0.1] bg-panel p-5 shadow-2xl">
            <div className="mb-4 flex items-center justify-between">
              <div className="flex items-center gap-2">
                <h3 className="text-base font-semibold">追更任务明细：{detailTask.name}</h3>
                <Badge tone={detailTask.enabled ? (detailTask.last_status === 'failed' ? 'err' : 'ok') : 'muted'}>
                  {detailTask.enabled ? (detailTask.last_status === 'failed' ? '异常' : '启用') : '已暂停'}
                </Badge>
              </div>
              <button onClick={() => setDetailTask(null)} className="text-zinc-400 hover:text-white">
                <X className="h-5 w-5" />
              </button>
            </div>

            <div className="flex-1 space-y-4 overflow-y-auto pr-1 text-xs">
              <div className="grid grid-cols-1 gap-3 rounded-xl border border-white/[0.07] bg-zinc-950/60 p-3.5 sm:grid-cols-2">
                <div className="sm:col-span-2">
                  <div className="mb-1 text-zinc-500">分享链接</div>
                  <div className="flex items-center gap-2">
                    <span className="truncate font-mono text-zinc-200" title={detailTask.share_url}>{detailTask.share_url}</span>
                    <button onClick={() => copyText(detailTask.share_url, '分享链接')} className="btn-sec shrink-0 px-2 py-0.5 text-[11px]">
                      <Copy className="h-3 w-3" /> 复制
                    </button>
                  </div>
                </div>
                <div className="sm:col-span-2">
                  <div className="mb-1 flex items-center justify-between text-zinc-500">
                    <span>监控源目录</span>
                    <button
                      onClick={() => openEditTask(detailTask)}
                      className="text-violet-400 hover:underline"
                    >
                      修改源目录
                    </button>
                  </div>
                  {Array.isArray(detailTask.source_targets) && detailTask.source_targets.length > 0 ? (
                    <div className="flex flex-wrap gap-1.5">
                      {detailTask.source_targets.map((st) => (
                        <span
                          key={st.fid}
                          className="rounded-md border border-white/[0.08] bg-zinc-900 px-2 py-0.5 font-mono text-[11px] text-zinc-200"
                        >
                          {st.path || st.name || st.fid}
                        </span>
                      ))}
                    </div>
                  ) : (
                    <div className="font-mono text-zinc-400">全部根目录</div>
                  )}
                </div>
                <div>
                  <div className="mb-0.5 text-zinc-500">提取码 / Share ID</div>
                  <div className="font-mono text-zinc-200">{detailTask.passcode || '无'} · {detailTask.pwd_id}</div>
                </div>
                <div>
                  <div className="mb-0.5 text-zinc-500">检查间隔 / 自动同步</div>
                  <div className="text-zinc-200">
                    每 {detailTask.interval_secs}s · {detailTask.auto_sync ? '开启自动同步刮削' : '仅转存'}
                  </div>
                </div>
                <div className="sm:col-span-2">
                  <div className="mb-0.5 text-zinc-500">目标目录</div>
                  <div className="font-mono text-zinc-200">
                    {detailTask.target_path}
                    <span className="ml-2 text-zinc-500">({detailTask.target_fid})</span>
                  </div>
                </div>
                <div>
                  <div className="mb-0.5 text-zinc-500">关联媒体库</div>
                  <div className="text-zinc-200">
                    {libraries.find((l) => l.id === detailTask.library_id)?.name || '自动按路径匹配'}
                  </div>
                </div>
                <div>
                  <div className="mb-0.5 text-zinc-500">创建时间</div>
                  <div className="text-zinc-200">{formatTime(detailTask.created_at)}</div>
                </div>
                <div>
                  <div className="mb-0.5 text-zinc-500">上次运行时间</div>
                  <div className="text-zinc-200">{formatTime(detailTask.last_run_at)}</div>
                </div>
                <div>
                  <div className="mb-0.5 text-zinc-500">上次新增文件数</div>
                  <div className="font-mono text-violet-300">{detailTask.last_saved_count ?? 0}</div>
                </div>
                {detailTask.last_message && (
                  <div className="sm:col-span-2">
                    <div className="mb-0.5 text-zinc-500">上次执行结果</div>
                    <div className="text-zinc-300">{detailTask.last_message}</div>
                  </div>
                )}
              </div>

              <div className="space-y-2">
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-zinc-200">最近执行记录</span>
                  <button onClick={() => openTaskDetail(detailTask)} className="btn-sec px-2 py-0.5 text-[11px]">
                    <RefreshCw className="h-3 w-3" /> 刷新
                  </button>
                </div>
                {loadingRuns ? (
                  <div className="py-4 text-center text-zinc-500">加载中...</div>
                ) : taskRuns.length === 0 ? (
                  <div className="rounded-xl border border-white/[0.06] py-5 text-center text-zinc-500">暂无匹配的执行记录</div>
                ) : (
                  <div className="max-h-40 divide-y divide-white/[0.06] overflow-y-auto rounded-xl border border-white/[0.07] bg-zinc-950/50">
                    {taskRuns.map((run) => (
                      <button
                        key={run.id}
                        onClick={() => loadRunLogs(run.id)}
                        className={`flex w-full items-center justify-between gap-3 px-3 py-2 text-left transition hover:bg-white/[0.04] ${
                          selectedRunId === run.id ? 'bg-white/[0.07]' : ''
                        }`}
                      >
                        <div className="min-w-0">
                          <div className="truncate text-zinc-200">{run.error_message || run.summary || run.current_step || '执行完成'}</div>
                          <div className="text-[10px] text-zinc-500">{formatTime(run.created_at)} · 触发：{run.trigger_source}</div>
                        </div>
                        <Badge tone={run.status === 'done' ? 'ok' : run.status === 'failed' ? 'err' : 'info'}>
                          {run.status === 'done' ? '完成' : run.status === 'failed' ? '失败' : run.status}
                        </Badge>
                      </button>
                    ))}
                  </div>
                )}
              </div>

              {selectedRunId && (
                <div className="space-y-1.5">
                  <div className="font-semibold text-zinc-200">执行日志</div>
                  <div className="max-h-44 overflow-y-auto rounded-xl border border-white/[0.07] bg-zinc-950/80 p-3 font-mono text-[11px] leading-relaxed">
                    {loadingLogs ? (
                      <div className="text-zinc-500">加载日志...</div>
                    ) : runLogs.length === 0 ? (
                      <div className="text-zinc-500">无详细日志</div>
                    ) : (
                      runLogs.map((l) => (
                        <div key={l.id} className="flex gap-2">
                          <span className="shrink-0 text-zinc-600">{formatTime(l.created_at).slice(11)}</span>
                          <span className={l.level === 'error' ? 'text-rose-400' : l.level === 'warn' ? 'text-amber-400' : 'text-zinc-300'}>
                            {l.message}
                          </span>
                        </div>
                      ))
                    )}
                  </div>
                </div>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
