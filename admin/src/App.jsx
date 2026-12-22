import React, { useCallback, useEffect, useState } from 'react'
import {
  Activity,
  Cloud,
  Download,
  FolderOpen,
  HardDrive,
  LayoutDashboard,
  ListChecks,
  Loader2,
  LogOut,
  Menu,
  Play,
  Settings as SettingsIcon,
  X,
} from 'lucide-react'
import { api, getToken, login, setToken, setUnauthorizedHandler } from './api'
import Dashboard from './pages/Dashboard'
import AutoSave from './pages/AutoSave'
import QuarkFiles from './pages/QuarkFiles'
import Libraries from './pages/Libraries'
import Tasks from './pages/Tasks'
import QuarkSettings from './pages/QuarkSettings'
import Streaming from './pages/Streaming'
import Settings from './pages/Settings'

const NAV_GROUPS = [
  {
    label: '概览',
    items: [
      { id: 'dashboard', label: '仪表盘', icon: LayoutDashboard },
      { id: 'tasks', label: '后台任务', icon: ListChecks, hasBadge: true },
    ],
  },
  {
    label: '媒体与资源',
    items: [
      { id: 'libraries', label: '媒体库', icon: FolderOpen },
      { id: 'save', label: '自动转存', icon: Download },
      { id: 'files', label: '网盘文件', icon: HardDrive },
    ],
  },
  {
    label: '系统与运维',
    items: [
      { id: 'streaming', label: '流媒体代理', icon: Activity },
      { id: 'quark', label: '夸克设置', icon: Cloud },
      { id: 'settings', label: '设置', icon: SettingsIcon },
    ],
  },
]

const ALL_NAV = NAV_GROUPS.flatMap((g) => g.items)

export default function App() {
  const [authed, setAuthed] = useState(() => Boolean(getToken()))
  const [tab, setTab] = useState('dashboard')
  const [mobileOpen, setMobileOpen] = useState(false)
  const [toasts, setToasts] = useState([])
  const [runningTasks, setRunningTasks] = useState(0)

  const [username, setUsername] = useState('admin')
  const [password, setPassword] = useState('')
  const [loggingIn, setLoggingIn] = useState(false)

  const toast = useCallback((text, isErr = false) => {
    const id = Date.now() + Math.random()
    setToasts((prev) => [...prev, { id, text, isErr }])
    setTimeout(() => {
      setToasts((prev) => prev.filter((t) => t.id !== id))
    }, 3800)
  }, [])

  useEffect(() => {
    setUnauthorizedHandler(() => setAuthed(false))
  }, [])

  useEffect(() => {
    if (!authed) return
    const poll = () => {
      api('/admin/api/status')
        .then((s) => setRunningTasks(s.running_tasks || 0))
        .catch(() => {})
    }
    poll()
    const id = setInterval(poll, 4000)
    return () => clearInterval(id)
  }, [authed])

  const handleLogin = async (e) => {
    e.preventDefault()
    setLoggingIn(true)
    try {
      await login(username, password)
      setAuthed(true)
      setPassword('')
    } catch (err) {
      toast(err.message, true)
    } finally {
      setLoggingIn(false)
    }
  }

  const handleLogout = () => {
    setToken('')
    setAuthed(false)
  }

  if (!authed) {
    return (
      <div className="flex min-h-screen items-center justify-center p-4">
        <ToastStack toasts={toasts} />
        <form onSubmit={handleLogin} className="w-full max-w-[360px] rounded-2xl border border-white/[0.08] bg-panel/95 p-8 shadow-glow backdrop-blur-xl">
          <div className="mb-7 flex flex-col items-center text-center">
            <div className="mb-3 flex h-12 w-12 items-center justify-center rounded-2xl bg-gradient-to-br from-violet-500 to-indigo-600 text-white shadow-lg shadow-violet-500/25">
              <Play className="h-5 w-5 fill-current" />
            </div>
            <h1 className="text-lg font-semibold tracking-tight">Quark Jellyfin</h1>
            <p className="mt-1 text-xs text-zinc-400">登录管理员控制台</p>
          </div>
          <div className="space-y-4">
            <div>
              <label className="mb-1.5 block text-xs font-medium text-zinc-400">用户名</label>
              <input className="input" value={username} onChange={(e) => setUsername(e.target.value)} autoFocus />
            </div>
            <div>
              <label className="mb-1.5 block text-xs font-medium text-zinc-400">密码</label>
              <input className="input" type="password" value={password} onChange={(e) => setPassword(e.target.value)} />
            </div>
            <button type="submit" disabled={loggingIn} className="btn-primary mt-2 w-full py-2.5">
              {loggingIn && <Loader2 className="h-4 w-4 animate-spin" />} 登录
            </button>
          </div>
        </form>
      </div>
    )
  }

  const renderPage = () => {
    switch (tab) {
      case 'dashboard': return <Dashboard onNavigate={setTab} toast={toast} />
      case 'tasks': return <Tasks toast={toast} />
      case 'save': return <AutoSave toast={toast} onNavigate={setTab} />
      case 'files': return <QuarkFiles toast={toast} />
      case 'libraries': return <Libraries toast={toast} onNavigate={setTab} />
      case 'quark': return <QuarkSettings toast={toast} />
      case 'streaming': return <Streaming toast={toast} />
      case 'settings': return <Settings toast={toast} />
      default: return null
    }
  }

  const NavList = ({ closeMobile = false }) => (
    <nav className="flex-1 space-y-5 overflow-y-auto px-3 py-4">
      {NAV_GROUPS.map((g) => (
        <div key={g.label}>
          <div className="mb-1.5 px-2.5 text-[10px] font-semibold uppercase tracking-wider text-zinc-500">
            {g.label}
          </div>
          <div className="space-y-0.5">
            {g.items.map((n) => {
              const Icon = n.icon
              const active = tab === n.id
              return (
                <button
                  key={n.id}
                  onClick={() => {
                    setTab(n.id)
                    if (closeMobile) setMobileOpen(false)
                  }}
                  className={`flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-[13px] font-medium transition-all ${
                    active
                      ? 'bg-white/[0.08] text-white shadow-sm'
                      : 'text-zinc-400 hover:bg-white/[0.04] hover:text-zinc-100'
                  }`}
                >
                  <span className="flex items-center gap-2.5">
                    <Icon className={`h-4 w-4 ${active ? 'text-violet-400' : 'text-zinc-500'}`} />
                    {n.label}
                  </span>
                  {n.hasBadge && runningTasks > 0 && (
                    <span className="flex items-center gap-1 rounded-full bg-violet-500/20 px-1.5 py-0.5 text-[10px] font-semibold tabular-nums text-violet-300">
                      <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-violet-400" />
                      {runningTasks}
                    </span>
                  )}
                </button>
              )
            })}
          </div>
        </div>
      ))}
    </nav>
  )

  return (
    <div className="flex min-h-screen text-zinc-100">
      <ToastStack toasts={toasts} />

      {/* Desktop sidebar */}
      <aside className="sticky top-0 hidden h-screen w-[232px] shrink-0 flex-col border-r border-white/[0.06] bg-sidebar/90 backdrop-blur-xl lg:flex">
        <div className="flex items-center gap-2.5 border-b border-white/[0.06] px-4 py-4">
          <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-gradient-to-br from-violet-500 to-indigo-600 text-white shadow-md shadow-violet-500/20">
            <Play className="h-3.5 w-3.5 fill-current" />
          </div>
          <div>
            <div className="text-[13px] font-semibold tracking-tight">Quark Jellyfin</div>
            <div className="text-[10px] text-zinc-500">Media Proxy Console</div>
          </div>
        </div>
        <NavList />
        <div className="border-t border-white/[0.06] p-3">
          <button
            onClick={handleLogout}
            className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-[13px] text-zinc-500 transition hover:bg-white/[0.04] hover:text-rose-300"
          >
            <LogOut className="h-4 w-4" /> 退出登录
          </button>
        </div>
      </aside>

      {/* Mobile drawer */}
      {mobileOpen && (
        <div className="fixed inset-0 z-50 flex lg:hidden">
          <div className="fixed inset-0 bg-black/75 backdrop-blur-sm" onClick={() => setMobileOpen(false)} />
          <aside className="relative z-10 flex w-60 flex-col border-r border-white/[0.08] bg-sidebar">
            <div className="flex items-center justify-between border-b border-white/[0.06] px-4 py-3.5">
              <span className="text-sm font-semibold">Quark Jellyfin</span>
              <button onClick={() => setMobileOpen(false)} className="text-zinc-400 hover:text-white">
                <X className="h-5 w-5" />
              </button>
            </div>
            <NavList closeMobile />
            <div className="border-t border-white/[0.06] p-3">
              <button onClick={handleLogout} className="flex w-full items-center gap-2 px-2.5 py-2 text-sm text-rose-300">
                <LogOut className="h-4 w-4" /> 退出登录
              </button>
            </div>
          </aside>
        </div>
      )}

      {/* Main */}
      <div className="flex min-w-0 flex-1 flex-col">
        <header className="sticky top-0 z-30 flex items-center justify-between border-b border-white/[0.06] bg-sidebar/80 px-4 py-3 backdrop-blur-xl lg:hidden">
          <button onClick={() => setMobileOpen(true)} className="rounded-lg p-1.5 text-zinc-300 hover:bg-white/[0.06]">
            <Menu className="h-5 w-5" />
          </button>
          <span className="text-sm font-semibold">{ALL_NAV.find((n) => n.id === tab)?.label}</span>
          <div className="w-8" />
        </header>
        <main className="mx-auto w-full max-w-[1200px] flex-1 p-5 sm:p-7 lg:p-9">{renderPage()}</main>
      </div>
    </div>
  )
}

function ToastStack({ toasts }) {
  if (toasts.length === 0) return null
  return (
    <div className="fixed bottom-5 right-5 z-[60] flex max-w-sm flex-col gap-2">
      {toasts.map((t) => (
        <div
          key={t.id}
          className={`rounded-xl border px-4 py-2.5 text-[13px] shadow-2xl backdrop-blur-xl ${
            t.isErr
              ? 'border-rose-500/30 bg-rose-950/90 text-rose-200'
              : 'border-white/[0.12] bg-zinc-900/95 text-zinc-100'
          }`}
        >
          {t.text}
        </div>
      ))}
    </div>
  )
}
