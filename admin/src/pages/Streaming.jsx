import React, { useEffect, useState } from 'react'
import { Save } from 'lucide-react'
import { api } from '../api'

export default function Streaming({ toast }) {
  const [conc, setConc] = useState(64)
  const [timeout, setTimeoutVal] = useState(15)
  const [chunkSizeMb, setChunkSizeMb] = useState(8)
  const [chunkConc, setChunkConc] = useState(4)
  const [cacheSizeMb, setCacheSizeMb] = useState(256)
  const [cacheIdleSecs, setCacheIdleSecs] = useState(600)
  const [rateLimitMbps, setRateLimitMbps] = useState(0)
  const [enableTranscode, setEnableTranscode] = useState(false)
  const [enableAudioTranscode, setEnableAudioTranscode] = useState(false)
  const [transcodeMode, setTranscodeMode] = useState('hybrid')
  const [ffmpegMaxConc, setFfmpegMaxConc] = useState(1)
  const [ffmpegMaxThreads, setFfmpegMaxThreads] = useState(4)
  const [ffmpegMaxHeight, setFfmpegMaxHeight] = useState(1080)
  const [ffmpegAvailable, setFfmpegAvailable] = useState(null)
  const [ffmpegVersion, setFfmpegVersion] = useState('')

  const loadConfig = async () => {
    try {
      const c = await api('/admin/api/streaming/config')
      setConc(c.proxy_max_concurrent)
      setTimeoutVal(c.proxy_connect_timeout_secs)
      setChunkSizeMb(c.proxy_chunk_size_mb ?? 8)
      setChunkConc(c.proxy_chunk_concurrency ?? 4)
      setCacheSizeMb(c.proxy_cache_size_mb ?? 256)
      setCacheIdleSecs(c.proxy_cache_idle_clear_secs ?? 600)
      setRateLimitMbps(c.proxy_rate_limit_mbps ?? 0)
      setEnableTranscode(!!c.enable_transcode_sources)
      setEnableAudioTranscode(!!c.enable_audio_transcode)
      setTranscodeMode(c.transcode_mode || 'hybrid')
      setFfmpegMaxConc(c.ffmpeg_max_concurrent ?? 1)
      setFfmpegMaxThreads(c.ffmpeg_max_threads ?? 4)
      setFfmpegMaxHeight(c.ffmpeg_max_height ?? 1080)
      setFfmpegAvailable(!!c.ffmpeg_available)
      setFfmpegVersion(c.ffmpeg_version || '')
    } catch (e) {
      toast(e.message, true)
    }
  }

  useEffect(() => {
    loadConfig()
  }, [])

  const save = async () => {
    try {
      await api('/admin/api/streaming/config', {
        method: 'PUT',
        body: JSON.stringify({
          proxy_max_concurrent: Number(conc),
          proxy_connect_timeout_secs: Number(timeout),
          proxy_chunk_size_mb: Number(chunkSizeMb),
          proxy_chunk_concurrency: Number(chunkConc),
          proxy_cache_size_mb: Number(cacheSizeMb),
          proxy_cache_idle_clear_secs: Number(cacheIdleSecs),
          proxy_rate_limit_mbps: Number(rateLimitMbps),
          enable_transcode_sources: enableTranscode,
          enable_audio_transcode: enableAudioTranscode,
          transcode_mode: transcodeMode,
          ffmpeg_max_concurrent: Number(ffmpegMaxConc),
          ffmpeg_max_threads: Number(ffmpegMaxThreads),
          ffmpeg_max_height: Number(ffmpegMaxHeight),
        }),
      })
      toast('代理参数已保存')
      loadConfig()
    } catch (e) {
      toast(e.message, true)
    }
  }

  return (
    <div className="space-y-6">
      <div>
        <h2 className="text-xl font-bold">流媒体代理</h2>
        <p className="text-xs text-zinc-400">配置多线程分片预取、内存 LRU 缓存、转码播放源与上游连接参数；分片缓存状态与活跃连接可在「仪表盘」查看。</p>
      </div>

      <div className="card space-y-4">
        <div className="space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <div className="text-sm font-semibold text-zinc-100">自适应码率切换策略（MaxStreamingBitrate）</div>
              <p className="mt-0.5 text-xs text-zinc-400">
                对接 AFinity / Findroid / Jellyfin 客户端原生的画质与码率切换菜单。智能混合模式下优先路由至夸克云端转码（0 CPU 负担、省带宽），
                在夸克无可用档位或切换非默认音轨时自动回退至本机 FFmpeg 限流动态 HLS 软转。
              </p>
            </div>
          </div>
          <div className="grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-4">
            <div className="md:col-span-2 lg:col-span-1">
              <label className="mb-1 block text-xs text-zinc-400">转码路由策略</label>
              <select
                className="input"
                value={transcodeMode}
                onChange={(e) => setTranscodeMode(e.target.value)}
              >
                <option value="hybrid">智能混合（夸克优先 + 本机兜底）</option>
                <option value="quark_only">仅夸克云端（0 CPU 负担）</option>
                <option value="local_only">仅本机 FFmpeg（动态 HLS）</option>
                <option value="off">关闭自适应码率转码</option>
              </select>
            </div>
            {(transcodeMode === 'hybrid' || transcodeMode === 'local_only') && (
              <>
                <div>
                  <label className="mb-1 block text-xs text-zinc-400">本机转码最大并发路数</label>
                  <input
                    className="input"
                    type="number"
                    min={1}
                    max={4}
                    value={ffmpegMaxConc}
                    onChange={(e) => setFfmpegMaxConc(e.target.value)}
                  />
                  <p className="mt-1 text-[11px] text-zinc-500">范围 1–4；无 GPU 虚拟机建议 1</p>
                </div>
                <div>
                  <label className="mb-1 block text-xs text-zinc-400">单路 FFmpeg 线程上限</label>
                  <input
                    className="input"
                    type="number"
                    min={1}
                    max={16}
                    value={ffmpegMaxThreads}
                    onChange={(e) => setFfmpegMaxThreads(e.target.value)}
                  />
                  <p className="mt-1 text-[11px] text-zinc-500">范围 1–16；推荐设为核数的一半（如 4）</p>
                </div>
                <div>
                  <label className="mb-1 block text-xs text-zinc-400">本机转码最高分辨率</label>
                  <select
                    className="input"
                    value={ffmpegMaxHeight}
                    onChange={(e) => setFfmpegMaxHeight(Number(e.target.value))}
                  >
                    <option value={720}>720p</option>
                    <option value={1080}>1080p（推荐）</option>
                    <option value={1440}>1440p</option>
                    <option value={2160}>2160p</option>
                  </select>
                  <p className="mt-1 text-[11px] text-zinc-500">4K 原盘软转时自动降至此上限</p>
                </div>
              </>
            )}
          </div>
        </div>

        <div className="border-t border-zinc-800/80 pt-4">
          <label className="flex cursor-pointer items-start justify-between gap-4">
            <div className="space-y-1">
              <div className="text-sm font-semibold text-zinc-100">在版本列表中展示夸克转码源（原画 / 转码手动切换）</div>
              <p className="text-xs text-zinc-400">
                开启后，支持多版本的播放器（如 Tsukimi）在「版本 / 播放源」下拉框中也能手动看到夸克云端各清晰度档位。
              </p>
            </div>
            <input
              type="checkbox"
              checked={enableTranscode}
              onChange={(e) => setEnableTranscode(e.target.checked)}
              className="mt-1 h-4 w-4 shrink-0 accent-violet-500"
            />
          </label>
        </div>

        <div className="border-t border-zinc-800/80 pt-4">
          <label className="flex cursor-pointer items-start justify-between gap-4">
            <div className="space-y-1.5">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-sm font-semibold text-zinc-100">启用服务端音频转码（原画 · AAC 兼容）</span>
                {ffmpegAvailable === true && (
                  <span className="rounded-full bg-emerald-500/15 px-2 py-0.5 text-[11px] font-medium text-emerald-300">
                    ffmpeg 已就绪
                  </span>
                )}
                {ffmpegAvailable === false && (
                  <span className="rounded-full bg-amber-500/15 px-2 py-0.5 text-[11px] font-medium text-amber-300">
                    未检测到 ffmpeg
                  </span>
                )}
              </div>
              <p className="text-xs text-zinc-400">
                针对 Android TV / ExoPlayer 无法解码 E-AC-3 (DDP 5.1) 等音轨的情况：保留原画视频流直接复制（Copy）与全部内封字幕，
                仅将音频实时转码为 AAC 2.0，通过 HTTP Matroska 流输出。输入侧复用分片缓存，不写临时文件。
              </p>
              {ffmpegVersion && (
                <p className="truncate text-[11px] text-zinc-500" title={ffmpegVersion}>{ffmpegVersion}</p>
              )}
            </div>
            <input
              type="checkbox"
              checked={enableAudioTranscode}
              onChange={(e) => setEnableAudioTranscode(e.target.checked)}
              className="mt-1 h-4 w-4 shrink-0 accent-violet-500"
            />
          </label>
        </div>
      </div>

      <div className="card space-y-4">
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-3">
          <div>
            <label className="mb-1 block text-xs text-zinc-400">分片大小 (MB)</label>
            <input
              className="input"
              type="number"
              min={2}
              max={32}
              value={chunkSizeMb}
              onChange={(e) => setChunkSizeMb(e.target.value)}
            />
            <p className="mt-1 text-[11px] text-zinc-500">范围 2–32，推荐 8–16（限速账号可设为 2–4）</p>
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">单流并发预取数</label>
            <input
              className="input"
              type="number"
              min={0}
              max={16}
              value={chunkConc}
              onChange={(e) => setChunkConc(e.target.value)}
            />
            <p className="mt-1 text-[11px] text-zinc-500">范围 0–16，推荐 4–8；0 表示关闭分片回退单连接</p>
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">内存缓存上限 (MB)</label>
            <input
              className="input"
              type="number"
              min={0}
              max={4096}
              value={cacheSizeMb}
              onChange={(e) => setCacheSizeMb(e.target.value)}
            />
            <p className="mt-1 text-[11px] text-zinc-500">范围 0–4096；0 表示不缓存</p>
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">空闲自动清空缓存（秒）</label>
            <input
              className="input"
              type="number"
              min={0}
              max={86400}
              value={cacheIdleSecs}
              onChange={(e) => setCacheIdleSecs(e.target.value)}
            />
            <p className="mt-1 text-[11px] text-zinc-500">无活跃连接持续该时长后清空缓存与统计；0 表示关闭</p>
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">最大上游并发连接</label>
            <input className="input" type="number" min={1} value={conc} onChange={(e) => setConc(e.target.value)} />
            <p className="mt-1 text-[11px] text-zinc-500">所有活跃流与分片拉取共享此上限</p>
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">上游连接超时（秒）</label>
            <input className="input" type="number" min={5} value={timeout} onChange={(e) => setTimeoutVal(e.target.value)} />
            <p className="mt-1 text-[11px] text-zinc-500">单个上游请求建立连接超时</p>
          </div>
          <div>
            <label className="mb-1 block text-xs text-zinc-400">单流出口限速 (MB/s)</label>
            <input
              className="input"
              type="number"
              min={0}
              max={500}
              value={rateLimitMbps}
              onChange={(e) => setRateLimitMbps(e.target.value)}
            />
            <p className="mt-1 text-[11px] text-zinc-500">防止播放器（如 Tsukimi/mpv）开播瞬时拉满缓存；0 表示不限速</p>
          </div>
        </div>
        <button onClick={save} className="btn-primary"><Save className="h-4 w-4" /> 保存</button>
      </div>
    </div>
  )
}
