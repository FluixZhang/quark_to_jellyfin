import React from 'react'

const STYLES = {
  ok: 'bg-emerald-500/12 text-emerald-300 border-emerald-500/25',
  warn: 'bg-amber-500/12 text-amber-300 border-amber-500/25',
  err: 'bg-rose-500/12 text-rose-300 border-rose-500/25',
  info: 'bg-violet-500/15 text-violet-300 border-violet-500/25',
  muted: 'bg-white/[0.05] text-zinc-300 border-white/[0.08]',
}

export default function Badge({ tone = 'muted', children, className = '' }) {
  return (
    <span
      className={`inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-md border px-2 py-0.5 text-[11px] font-medium tracking-tight ${STYLES[tone] || STYLES.muted} ${className}`}
    >
      {children}
    </span>
  )
}
