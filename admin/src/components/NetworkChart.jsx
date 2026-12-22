import React, { useEffect, useRef, useState } from 'react'
import { ArrowDownToLine, ArrowUpFromLine, Gauge } from 'lucide-react'
import { api, formatBytes } from '../api'

const RANGES = [
  { id: '15m', label: '15分' },
  { id: '1h', label: '1小时' },
  { id: '6h', label: '6小时' },
  { id: '24h', label: '24小时' },
]

function formatSpeed(bps) {
  if (!bps || bps <= 0) return '0 B/s'
  return `${formatBytes(bps)}/s`
}

function formatAxisTime(ts, showSeconds) {
  if (!ts) return ''
  const d = new Date(ts * 1000)
  const hh = String(d.getHours()).padStart(2, '0')
  const mm = String(d.getMinutes()).padStart(2, '0')
  if (!showSeconds) return `${hh}:${mm}`
  const ss = String(d.getSeconds()).padStart(2, '0')
  return `${hh}:${mm}:${ss}`
}

function buildPaths(coords, baselineY) {
  if (coords.length === 0) return { line: '', area: '' }
  if (coords.length === 1) {
    const [x, y] = coords[0]
    return {
      line: `M ${x.toFixed(1)} ${y.toFixed(1)} L ${x.toFixed(1)} ${y.toFixed(1)}`,
      area: '',
    }
  }
  const line = coords
    .map(([x, y], i) => `${i === 0 ? 'M' : 'L'} ${x.toFixed(1)} ${y.toFixed(1)}`)
    .join(' ')
  const firstX = coords[0][0].toFixed(1)
  const lastX = coords[coords.length - 1][0].toFixed(1)
  const area = `${line} L ${lastX} ${baselineY.toFixed(1)} L ${firstX} ${baselineY.toFixed(1)} Z`
  return { line, area }
}

export default function NetworkChart() {
  const [range, setRange] = useState('1h')
  const [data, setData] = useState(null)
  const [hoverIdx, setHoverIdx] = useState(null)
  const svgRef = useRef(null)

  useEffect(() => {
    let alive = true
    const load = () => {
      api(`/admin/api/metrics/network?range=${range}`)
        .then((res) => {
          if (alive) setData(res)
        })
        .catch(() => {})
    }
    load()
    const id = setInterval(load, 5000)
    return () => {
      alive = false
      clearInterval(id)
    }
  }, [range])

  const points = data?.points || []
  const current = data?.current || { rx_bps: 0, tx_bps: 0 }
  const peak = data?.peak || { rx_bps: 0, tx_bps: 0 }
  const totals = data?.totals || { rx_bytes: 0, tx_bytes: 0 }

  // SVG layout coordinates
  const W = 800
  const H = 190
  const padL = 62
  const padR = 14
  const padT = 14
  const padB = 24
  const plotW = W - padL - padR
  const plotH = H - padT - padB
  const baseY = padT + plotH

  const maxBps = Math.max(peak.rx_bps || 0, peak.tx_bps || 0, 1024 * 64) // min 64 KB/s scale
  // Round Y ceiling nicely
  const yMax = maxBps * 1.15

  const toX = (i) =>
    points.length <= 1 ? padL : padL + (i / (points.length - 1)) * plotW
  const toY = (bps) => baseY - Math.min(1, Math.max(0, bps / yMax)) * plotH

  const rxCoords = points.map((p, i) => [toX(i), toY(p.rx_bps)])
  const txCoords = points.map((p, i) => [toX(i), toY(p.tx_bps)])
  const rxPath = buildPaths(rxCoords, baseY)
  const txPath = buildPaths(txCoords, baseY)

  const yTicks = [0, 0.25, 0.5, 0.75, 1]
  const showSec = range === '15m'

  const handleMouseMove = (e) => {
    if (!svgRef.current || points.length === 0) return
    const rect = svgRef.current.getBoundingClientRect()
    const relX = ((e.clientX - rect.left) / rect.width) * W
    const frac = Math.min(1, Math.max(0, (relX - padL) / plotW))
    const idx = points.length === 1 ? 0 : Math.round(frac * (points.length - 1))
    setHoverIdx(idx)
  }

  const hovered = hoverIdx != null ? points[hoverIdx] : null
  const hoverX = hoverIdx != null ? toX(hoverIdx) : null

  return (
    <div className="card space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2">
          <h3 className="flex items-center gap-2 text-sm font-semibold">
            <Gauge className="h-4 w-4 text-violet-400" /> 网络速率
          </h3>
          <span className="text-[11px] text-zinc-500">每 5 秒采样 · 最多保留 24 小时</span>
        </div>
        <div className="flex items-center gap-1 rounded-lg border border-white/[0.07] bg-white/[0.02] p-0.5">
          {RANGES.map((r) => (
            <button
              key={r.id}
              onClick={() => {
                setHoverIdx(null)
                setRange(r.id)
              }}
              className={`rounded-md px-2.5 py-1 text-xs font-medium transition ${
                range === r.id
                  ? 'bg-white/[0.12] text-white'
                  : 'text-zinc-400 hover:text-zinc-200'
              }`}
            >
              {r.label}
            </button>
          ))}
        </div>
      </div>

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <div className="flex items-center justify-between rounded-xl border border-white/[0.06] bg-white/[0.02] px-3.5 py-2.5">
          <div className="flex items-center gap-2 text-xs text-zinc-400">
            <span className="h-2 w-2 rounded-full bg-emerald-400" />
            <ArrowDownToLine className="h-3.5 w-3.5 text-emerald-400" />
            <span>夸克下载</span>
            <span className="font-mono text-sm font-semibold tabular-nums text-emerald-300">
              {formatSpeed(hovered ? hovered.rx_bps : current.rx_bps)}
            </span>
          </div>
          <div className="text-[11px] tabular-nums text-zinc-500">
            峰值 {formatSpeed(peak.rx_bps)} · 累计 {formatBytes(totals.rx_bytes)}
          </div>
        </div>
        <div className="flex items-center justify-between rounded-xl border border-white/[0.06] bg-white/[0.02] px-3.5 py-2.5">
          <div className="flex items-center gap-2 text-xs text-zinc-400">
            <span className="h-2 w-2 rounded-full bg-violet-400" />
            <ArrowUpFromLine className="h-3.5 w-3.5 text-violet-400" />
            <span>代理出口</span>
            <span className="font-mono text-sm font-semibold tabular-nums text-violet-300">
              {formatSpeed(hovered ? hovered.tx_bps : current.tx_bps)}
            </span>
          </div>
          <div className="text-[11px] tabular-nums text-zinc-500">
            峰值 {formatSpeed(peak.tx_bps)} · 累计 {formatBytes(totals.tx_bytes)}
          </div>
        </div>
      </div>

      <div className="relative">
        <svg
          ref={svgRef}
          viewBox={`0 0 ${W} ${H}`}
          className="h-48 w-full select-none overflow-visible"
          onMouseMove={handleMouseMove}
          onMouseLeave={() => setHoverIdx(null)}
        >
          <defs>
            <linearGradient id="netRxGrad" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="#34d399" stopOpacity="0.28" />
              <stop offset="100%" stopColor="#34d399" stopOpacity="0.0" />
            </linearGradient>
            <linearGradient id="netTxGrad" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="#a78bfa" stopOpacity="0.28" />
              <stop offset="100%" stopColor="#a78bfa" stopOpacity="0.0" />
            </linearGradient>
          </defs>

          {/* Horizontal gridlines + Y labels */}
          {yTicks.map((f) => {
            const y = baseY - f * plotH
            const val = yMax * f
            return (
              <g key={f}>
                <line
                  x1={padL}
                  y1={y}
                  x2={W - padR}
                  y2={y}
                  stroke="rgba(255,255,255,0.06)"
                  strokeDasharray={f === 0 ? undefined : '3 4'}
                />
                <text
                  x={padL - 8}
                  y={y + 3.5}
                  textAnchor="end"
                  className="fill-zinc-500 text-[10px] font-mono"
                >
                  {formatSpeed(val)}
                </text>
              </g>
            )
          })}

          {/* Area fills */}
          {rxPath.area && <path d={rxPath.area} fill="url(#netRxGrad)" />}
          {txPath.area && <path d={txPath.area} fill="url(#netTxGrad)" />}

          {/* Lines */}
          {rxPath.line && (
            <path
              d={rxPath.line}
              fill="none"
              stroke="#34d399"
              strokeWidth="1.75"
              strokeLinejoin="round"
              strokeLinecap="round"
            />
          )}
          {txPath.line && (
            <path
              d={txPath.line}
              fill="none"
              stroke="#a78bfa"
              strokeWidth="1.75"
              strokeLinejoin="round"
              strokeLinecap="round"
            />
          )}

          {/* X axis labels */}
          {points.length > 0 && (
            <>
              <text x={padL} y={H - 6} textAnchor="start" className="fill-zinc-500 text-[10px] font-mono">
                {formatAxisTime(points[0].ts, showSec)}
              </text>
              {points.length > 2 && (
                <text
                  x={padL + plotW / 2}
                  y={H - 6}
                  textAnchor="middle"
                  className="fill-zinc-500 text-[10px] font-mono"
                >
                  {formatAxisTime(points[Math.floor(points.length / 2)].ts, showSec)}
                </text>
              )}
              {points.length > 1 && (
                <text x={W - padR} y={H - 6} textAnchor="end" className="fill-zinc-500 text-[10px] font-mono">
                  {formatAxisTime(points[points.length - 1].ts, showSec)}
                </text>
              )}
            </>
          )}

          {/* Hover crosshair & dots */}
          {hovered && hoverX != null && (
            <g>
              <line
                x1={hoverX}
                y1={padT}
                x2={hoverX}
                y2={baseY}
                stroke="rgba(255,255,255,0.22)"
                strokeDasharray="2 3"
              />
              <circle cx={hoverX} cy={toY(hovered.rx_bps)} r="3.5" fill="#34d399" stroke="#09090b" strokeWidth="1.5" />
              <circle cx={hoverX} cy={toY(hovered.tx_bps)} r="3.5" fill="#a78bfa" stroke="#09090b" strokeWidth="1.5" />
            </g>
          )}
        </svg>

        {hovered && hoverX != null && (
          <div
            className="pointer-events-none absolute top-2 rounded-lg border border-white/[0.12] bg-zinc-950/90 px-2.5 py-1.5 text-[11px] font-mono shadow-xl backdrop-blur"
            style={{
              left: `${Math.min(78, Math.max(8, (hoverX / W) * 100))}%`,
              transform: hoverX / W > 0.65 ? 'translateX(-100%)' : 'translateX(8px)',
            }}
          >
            <div className="mb-0.5 text-zinc-400">{formatAxisTime(hovered.ts, true)}</div>
            <div className="text-emerald-300">下载 {formatSpeed(hovered.rx_bps)}</div>
            <div className="text-violet-300">出口 {formatSpeed(hovered.tx_bps)}</div>
          </div>
        )}
      </div>
    </div>
  )
}
