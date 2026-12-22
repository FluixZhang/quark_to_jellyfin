import React, { useEffect, useState } from 'react'
import { CheckCircle2, Copy, Eye, EyeOff, Loader2, Save, Trash2 } from 'lucide-react'
import { api } from '../api'
import Badge from '../components/Badge'

export default function QuarkSettings({ toast }) {
  const [cfg, setCfg] = useState(null)
  const [cookie, setCookie] = useState('')
  const [showCurrentCookie, setShowCurrentCookie] = useState(false)
  const [ua, setUa] = useState('')
  const [referer, setReferer] = useState('')
  const [ttl, setTtl] = useState(600)
  const [cap, setCap] = useState(2048)
  const [rate, setRate] = useState(200)
  const [testing, setTesting] = useState(false)

  const load = async () => {
    try {
      const q = await api('/admin/api/quark/config')
      setCfg(q)
      setUa(q.user_agent)
      setReferer(q.referer)
      setTtl(q.link_cache_ttl_secs)
      setCap(q.link_cache_capacity)
      setRate(q.scan_rate_limit_ms)
      setCookie('')
    } catch (e) {
      toast(e.message, true)
    }
  }

  useEffect(() => {
    load()
  }, [])

  const copyCookie = async () => {
    const val = cookie.trim() || cfg?.cookie || ''
    if (!val) return toast('当前没有可复制的 Cookie', true)
    try {
      await navigator.clipboard.writeText(val)
      toast('Cookie 已复制到剪贴板')
    } catch {
      prompt('复制以下 Cookie：', val)
    }
  }

  const save = async () => {
    try {
      await api('/admin/api/quark/config', {
        method: 'PUT',
        body: JSON.stringify({
          cookie: cookie.trim() || null,
          user_agent: ua,
          referer,
          link_cache_ttl_secs: Number(ttl),
          link_cache_capacity: Number(cap),
          scan_rate_limit_ms: Number(rate),
        }),
      })
      toast('夸克配置已保存并热生效')
      load()
    } catch (e) {
      toast(e.message, true)
    }
  }

  const test = async () => {
    setTesting(true)
    try {
      const r = await api('/admin/api/quark/test', { method: 'POST' })
      toast(`连接成功，根目录共 ${r.root_items} 项`)
    } catch (e) {
      toast(`连接失败：${e.message}`, true)
    } finally {
      setTesting(false)
    }
  }

  const clearCache = async () => {
    await api('/admin/api/quark/cache/clear', { method: 'POST' })
    toast('直链缓存已清空')
  }

  if (!cfg) return null

  return (
    <div className="space-y-6">
      <div className="flex items-center gap-3">
        <div>
          <h2 className="text-xl font-bold">夸克网盘设置</h2>
          <p className="text-xs text-zinc-400">配置保存在 SQLite 中，修改后立即生效无需重启服务。</p>
        </div>
        <Badge tone={cfg.cookie_configured ? 'ok' : 'warn'}>
          {cfg.cookie_configured ? `已配置 (${cfg.cookie_masked})` : '未配置'}
        </Badge>
      </div>

      <div className="card space-y-4">
        <div className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <label className="text-xs text-zinc-400">Cookie（留空则保留当前值）</label>
            {cfg.cookie_configured && (
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => setShowCurrentCookie((v) => !v)}
                  className="btn-sec px-2 py-1 text-xs"
                >
                  {showCurrentCookie ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
                  {showCurrentCookie ? '隐藏当前' : '查看当前'}
                </button>
                <button
                  type="button"
                  onClick={copyCookie}
                  className="btn-sec px-2 py-1 text-xs"
                >
                  <Copy className="h-3.5 w-3.5" /> 复制
                </button>
              </div>
            )}
          </div>
          {showCurrentCookie && cfg.cookie && (
            <textarea
              className="input min-h-[84px] border-white/[0.1] bg-zinc-950/70 font-mono text-xs text-zinc-300"
              value={cfg.cookie}
              readOnly
              onFocus={(e) => e.target.select()}
            />
          )}
          <textarea
            className="input min-h-[96px] font-mono text-xs"
            value={cookie}
            onChange={(e) => setCookie(e.target.value)}
            placeholder="从浏览器 pan.quark.cn 复制完整 Cookie（留空保留当前值）..."
          />
        </div>
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
          <div>
            <label className="mb-1 block text-xs text-zinc-400">User-Agent</label>
            <input className="input font-mono text-xs" value={ua} onChange={(e) => setUa(e.target.value)} />
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">Referer</label>
            <input className="input font-mono text-xs" value={referer} onChange={(e) => setReferer(e.target.value)} />
          </div>
        </div>
        <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
          <div>
            <label className="mb-1 block text-xs text-zinc-400">直链缓存 TTL（秒）</label>
            <input className="input" type="number" value={ttl} onChange={(e) => setTtl(e.target.value)} />
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">缓存容量</label>
            <input className="input" type="number" value={cap} onChange={(e) => setCap(e.target.value)} />
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">扫描请求间隔（ms）</label>
            <input className="input" type="number" value={rate} onChange={(e) => setRate(e.target.value)} />
          </div>
        </div>
        <div className="flex flex-wrap gap-2 pt-2">
          <button onClick={save} className="btn-primary"><Save className="h-4 w-4" /> 保存配置</button>
          <button onClick={test} disabled={testing} className="btn-sec">
            {testing ? <Loader2 className="h-4 w-4 animate-spin" /> : <CheckCircle2 className="h-4 w-4" />}
            测试连通性
          </button>
          <button onClick={clearCache} className="btn-sec"><Trash2 className="h-4 w-4" /> 清空直链缓存</button>
        </div>
      </div>
    </div>
  )
}
