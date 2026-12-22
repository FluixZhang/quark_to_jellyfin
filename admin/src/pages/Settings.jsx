import React, { useEffect, useState } from 'react'
import { Clock, Eye, EyeOff, Film, KeyRound, Plus, Save, Subtitles, Trash2, Users, X } from 'lucide-react'
import { api, formatTime } from '../api'
import Badge from '../components/Badge'

function SecretInput({ value, onChange, placeholder }) {
  const [show, setShow] = useState(false)
  return (
    <div className="relative">
      <input
        className="input pr-9 font-mono text-xs"
        type={show ? 'text' : 'password'}
        value={value}
        onChange={onChange}
        placeholder={placeholder}
      />
      <button
        type="button"
        onClick={() => setShow((v) => !v)}
        className="absolute right-2 top-1/2 -translate-y-1/2 rounded p-1 text-zinc-500 hover:bg-white/[0.06] hover:text-zinc-200"
        title={show ? '隐藏' : '查看'}
      >
        {show ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
      </button>
    </div>
  )
}

export default function Settings({ toast }) {
  // Users
  const [users, setUsers] = useState([])
  const [newUsername, setNewUsername] = useState('')
  const [newPassword, setNewPassword] = useState('')
  const [newIsAdmin, setNewIsAdmin] = useState(false)
  const [pwTarget, setPwTarget] = useState(null)
  const [pwVal, setPwVal] = useState('')
  const [pwConfirm, setPwConfirm] = useState('')

  // Scheduled sync
  const [scanInterval, setScanInterval] = useState(3600)

  // TMDB
  const [tmdbConfigured, setTmdbConfigured] = useState(false)
  const [tmdbKey, setTmdbKey] = useState('')
  const [tmdbUrl, setTmdbUrl] = useState('')

  // OpenSubtitles
  const [osConfigured, setOsConfigured] = useState(false)
  const [osKey, setOsKey] = useState('')
  const [osUser, setOsUser] = useState('')
  const [osPass, setOsPass] = useState('')
  const [osPassConfigured, setOsPassConfigured] = useState(false)
  const [osLangs, setOsLangs] = useState('zh-cn,zh-tw,en')

  const load = async () => {
    try {
      const [ur, sr, tr, or] = await Promise.all([
        api('/admin/api/users'),
        api('/admin/api/sync/config'),
        api('/admin/api/metadata/config'),
        api('/admin/api/subtitles/config'),
      ])
      setUsers(ur.users || [])
      setScanInterval(sr.scan_interval_secs ?? 3600)
      setTmdbConfigured(!!tr.tmdb_configured)
      setTmdbKey(tr.tmdb_api_key || '')
      setTmdbUrl(tr.tmdb_base_url || '')
      setOsConfigured(!!or.api_key_configured)
      setOsKey(or.api_key || '')
      setOsUser(or.username || '')
      setOsPassConfigured(!!or.password_configured)
      setOsPass('')
      setOsLangs(or.languages || 'zh-cn,zh-tw,en')
    } catch (e) {
      toast(e.message, true)
    }
  }

  useEffect(() => {
    load()
  }, [])

  const createUser = async (e) => {
    e.preventDefault()
    if (!newUsername.trim()) return toast('请输入用户名', true)
    if (newPassword.length < 4) return toast('密码至少 4 位', true)
    try {
      await api('/admin/api/users', {
        method: 'POST',
        body: JSON.stringify({
          username: newUsername.trim(),
          password: newPassword,
          is_admin: newIsAdmin,
        }),
      })
      toast(`已创建用户「${newUsername.trim()}」`)
      setNewUsername('')
      setNewPassword('')
      setNewIsAdmin(false)
      load()
    } catch (err) {
      toast(err.message, true)
    }
  }

  const submitPassword = async (e) => {
    e.preventDefault()
    if (pwVal.length < 4) return toast('密码至少 4 位', true)
    if (pwVal !== pwConfirm) return toast('两次输入的密码不一致', true)
    try {
      await api(`/admin/api/users/${pwTarget.id}/password`, {
        method: 'PUT',
        body: JSON.stringify({ password: pwVal }),
      })
      toast(`已修改用户「${pwTarget.username}」的密码`)
      setPwTarget(null)
      setPwVal('')
      setPwConfirm('')
    } catch (err) {
      toast(err.message, true)
    }
  }

  const removeUser = async (u) => {
    if (!confirm(`确认删除用户「${u.username}」？`)) return
    try {
      await api(`/admin/api/users/${u.id}`, { method: 'DELETE' })
      toast(`已删除用户「${u.username}」`)
      load()
    } catch (err) {
      toast(err.message, true)
    }
  }

  const saveSync = async () => {
    try {
      await api('/admin/api/sync/config', {
        method: 'PUT',
        body: JSON.stringify({ scan_interval_secs: Math.max(0, Number(scanInterval) || 0) }),
      })
      toast('定时同步设置已保存')
      load()
    } catch (e) {
      toast(e.message, true)
    }
  }

  const saveTmdb = async () => {
    try {
      await api('/admin/api/metadata/config', {
        method: 'PUT',
        body: JSON.stringify({ tmdb_api_key: tmdbKey.trim(), tmdb_base_url: tmdbUrl.trim() }),
      })
      toast('TMDB 配置已保存')
      load()
    } catch (e) {
      toast(e.message, true)
    }
  }

  const saveOs = async () => {
    try {
      await api('/admin/api/subtitles/config', {
        method: 'PUT',
        body: JSON.stringify({
          api_key: osKey.trim(),
          username: osUser.trim(),
          password: osPass.trim() || null,
          languages: osLangs.trim(),
        }),
      })
      setOsPass('')
      toast('OpenSubtitles 配置已保存')
      load()
    } catch (e) {
      toast(e.message, true)
    }
  }

  return (
    <div className="space-y-6">
      <div>
        <h2 className="text-xl font-semibold tracking-tight">设置</h2>
        <p className="mt-0.5 text-xs text-zinc-400">集中管理用户账号、定时同步、TMDB 与 OpenSubtitles 所需的配置与密钥。</p>
      </div>

      {/* User Management */}
      <div className="card space-y-4">
        <div className="flex items-center justify-between">
          <h3 className="flex items-center gap-2 text-sm font-semibold">
            <Users className="h-4 w-4 text-emerald-400" /> 用户管理
          </h3>
          <span className="text-xs text-zinc-500">共 {users.length} 个账号</span>
        </div>

        <form onSubmit={createUser} className="grid grid-cols-1 items-end gap-3 rounded-xl border border-white/[0.06] bg-zinc-950/50 p-3.5 md:grid-cols-4">
          <div>
            <label className="mb-1 block text-xs text-zinc-400">用户名</label>
            <input
              className="input"
              value={newUsername}
              onChange={(e) => setNewUsername(e.target.value)}
              placeholder="例如：family"
            />
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">初始密码（至少 4 位）</label>
            <SecretInput
              value={newPassword}
              onChange={(e) => setNewPassword(e.target.value)}
              placeholder="输入密码"
            />
          </div>
          <label className="flex h-9 cursor-pointer items-center gap-2 text-xs text-zinc-300">
            <input
              type="checkbox"
              checked={newIsAdmin}
              onChange={(e) => setNewIsAdmin(e.target.checked)}
              className="accent-violet-500"
            />
            设为管理员
          </label>
          <button type="submit" className="btn-primary text-xs">
            <Plus className="h-3.5 w-3.5" /> 创建用户
          </button>
        </form>

        <div className="overflow-x-auto">
          <table className="w-full text-left text-xs">
            <thead className="border-b border-white/[0.07] text-zinc-400">
              <tr>
                <th className="py-2 pr-3">用户名</th>
                <th className="py-2 pr-3">角色</th>
                <th className="py-2 pr-3">创建时间</th>
                <th className="py-2 text-right">操作</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-white/[0.06]">
              {users.map((u) => (
                <tr key={u.id}>
                  <td className="py-2.5 pr-3 font-medium text-zinc-200">
                    {u.username}
                    {u.is_self && <span className="ml-2 text-[10px] text-zinc-500">(当前)</span>}
                  </td>
                  <td className="py-2.5 pr-3">
                    <Badge tone={u.is_admin ? 'info' : 'muted'}>{u.is_admin ? '管理员' : '普通用户'}</Badge>
                  </td>
                  <td className="py-2.5 pr-3 text-zinc-500">{formatTime(u.created_at)}</td>
                  <td className="py-2.5 text-right">
                    <div className="inline-flex gap-1.5">
                      <button
                        type="button"
                        onClick={() => {
                          setPwTarget(u)
                          setPwVal('')
                          setPwConfirm('')
                        }}
                        className="btn-sec px-2.5 py-1 text-xs"
                      >
                        <KeyRound className="h-3.5 w-3.5" /> 改密
                      </button>
                      {!u.is_self && (
                        <button
                          type="button"
                          onClick={() => removeUser(u)}
                          className="btn-danger px-2 py-1 text-xs"
                          title="删除用户"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      )}
                    </div>
                  </td>
                </tr>
              ))}
              {users.length === 0 && (
                <tr><td colSpan={4} className="py-6 text-center text-zinc-500">暂无用户</td></tr>
              )}
            </tbody>
          </table>
        </div>
      </div>

      {/* Scheduled Sync */}
      <div className="card space-y-4">
        <div className="flex items-center justify-between">
          <h3 className="flex items-center gap-2 text-sm font-semibold">
            <Clock className="h-4 w-4 text-sky-400" /> 定时同步
          </h3>
          <Badge tone={Number(scanInterval) > 0 ? 'ok' : 'muted'}>
            {Number(scanInterval) > 0 ? `每 ${scanInterval} 秒` : '已关闭'}
          </Badge>
        </div>
        <p className="text-xs text-zinc-500">作为兜底定时全库增量扫描；同步记录与日志可在「后台任务」中查看。</p>
        <div className="max-w-xs">
          <label className="mb-1 block text-xs text-zinc-400">定时扫描间隔（秒，0 关闭）</label>
          <input
            className="input"
            type="number"
            min={0}
            value={scanInterval}
            onChange={(e) => setScanInterval(e.target.value)}
          />
        </div>
        <button onClick={saveSync} className="btn-primary text-xs"><Save className="h-3.5 w-3.5" /> 保存定时设置</button>
      </div>

      {/* TMDB */}
      <div className="card space-y-4">
        <div className="flex items-center justify-between">
          <h3 className="flex items-center gap-2 text-sm font-semibold">
            <Film className="h-4 w-4 text-violet-400" /> TMDB 元数据
          </h3>
          <Badge tone={tmdbConfigured ? 'ok' : 'warn'}>{tmdbConfigured ? '已配置' : '未配置'}</Badge>
        </div>
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
          <div>
            <label className="mb-1 block text-xs text-zinc-400">TMDB v3 API Key</label>
            <SecretInput value={tmdbKey} onChange={(e) => setTmdbKey(e.target.value)} placeholder="粘贴 TMDB API Key" />
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">API Base URL（可填反代地址）</label>
            <input className="input font-mono text-xs" value={tmdbUrl} onChange={(e) => setTmdbUrl(e.target.value)} />
          </div>
        </div>
        <button onClick={saveTmdb} className="btn-primary text-xs"><Save className="h-3.5 w-3.5" /> 保存 TMDB 设置</button>
      </div>

      {/* OpenSubtitles */}
      <div className="card space-y-4">
        <div className="flex items-center justify-between">
          <h3 className="flex items-center gap-2 text-sm font-semibold">
            <Subtitles className="h-4 w-4 text-amber-400" /> OpenSubtitles 字幕
          </h3>
          <Badge tone={osConfigured ? 'ok' : 'muted'}>{osConfigured ? '已配置' : '未配置'}</Badge>
        </div>
        <p className="text-xs text-zinc-500">REST API v1：搜索字幕仅需 API Key；下载字幕需同时填写免费的 opensubtitles.com 账号密码。</p>
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
          <div>
            <label className="mb-1 block text-xs text-zinc-400">API Key</label>
            <SecretInput value={osKey} onChange={(e) => setOsKey(e.target.value)} placeholder="在 opensubtitles.com 申请" />
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">默认偏好语言（逗号分隔）</label>
            <input className="input font-mono text-xs" value={osLangs} onChange={(e) => setOsLangs(e.target.value)} placeholder="zh-cn,zh-tw,en" />
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">用户名</label>
            <input className="input" value={osUser} onChange={(e) => setOsUser(e.target.value)} />
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">
              密码（留空不改{osPassConfigured ? ' · 已设置' : ''}）
            </label>
            <SecretInput value={osPass} onChange={(e) => setOsPass(e.target.value)} placeholder="留空保持不变" />
          </div>
        </div>
        <button onClick={saveOs} className="btn-primary text-xs"><Save className="h-3.5 w-3.5" /> 保存 OpenSubtitles 设置</button>
      </div>

      {/* Change password modal */}
      {pwTarget && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-4 backdrop-blur-md">
          <form onSubmit={submitPassword} className="w-full max-w-sm rounded-2xl border border-white/[0.1] bg-panel p-5 shadow-2xl">
            <div className="mb-4 flex items-center justify-between">
              <h3 className="text-sm font-semibold">修改密码：{pwTarget.username}</h3>
              <button type="button" onClick={() => setPwTarget(null)} className="text-zinc-400 hover:text-white">
                <X className="h-5 w-5" />
              </button>
            </div>
            <div className="space-y-3">
              <div>
                <label className="mb-1 block text-xs text-zinc-400">新密码（至少 4 位）</label>
                <SecretInput value={pwVal} onChange={(e) => setPwVal(e.target.value)} placeholder="输入新密码" />
              </div>
              <div>
                <label className="mb-1 block text-xs text-zinc-400">确认新密码</label>
                <SecretInput value={pwConfirm} onChange={(e) => setPwConfirm(e.target.value)} placeholder="再次输入新密码" />
              </div>
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button type="button" onClick={() => setPwTarget(null)} className="btn-sec text-xs">取消</button>
              <button type="submit" className="btn-primary text-xs">保存密码</button>
            </div>
          </form>
        </div>
      )}
    </div>
  )
}
