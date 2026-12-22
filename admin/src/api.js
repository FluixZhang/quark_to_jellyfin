let token = localStorage.getItem('qtj_token') || ''
let onUnauthorized = () => {}

export function getToken() {
  return token
}

export function setToken(t) {
  token = t || ''
  if (token) localStorage.setItem('qtj_token', token)
  else localStorage.removeItem('qtj_token')
}

export function setUnauthorizedHandler(fn) {
  onUnauthorized = fn
}

export async function api(url, opts = {}) {
  const headers = { 'Content-Type': 'application/json', ...(opts.headers || {}) }
  if (token) headers['X-Emby-Token'] = token
  const res = await fetch(url, { ...opts, headers })
  if (res.status === 401) {
    setToken('')
    onUnauthorized()
    throw new Error('登录已失效，请重新登录')
  }
  const text = await res.text()
  let data = {}
  try {
    data = text ? JSON.parse(text) : {}
  } catch {
    data = { raw: text }
  }
  if (!res.ok) {
    throw new Error(data.error || `请求失败 (HTTP ${res.status})`)
  }
  return data
}

export async function login(username, password) {
  const res = await fetch('/Users/AuthenticateByName', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ Username: username, Pw: password }),
  })
  const data = await res.json().catch(() => ({}))
  if (!res.ok) throw new Error(data.error || '用户名或密码错误')
  setToken(data.AccessToken)
  return data
}

export function formatBytes(bytes) {
  if (!bytes || bytes <= 0) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  let i = 0
  let v = bytes
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024
    i++
  }
  return `${v.toFixed(i >= 2 ? 2 : 0)} ${units[i]}`
}

export function formatTime(ts) {
  if (!ts) return '—'
  return new Date(ts * 1000).toLocaleString('zh-CN', { hour12: false })
}
