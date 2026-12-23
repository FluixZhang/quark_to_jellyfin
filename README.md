# quark-to-jellyfin

将夸克网盘代理为兼容 **Jellyfin 12.4** 协议的媒体服务端（Rust + Axum + SQLite，内置 React + Tailwind 管理后台）。

- **服务端口**：默认 `8096`
- **管理后台**：`http://<host>:8096/admin`
- **Docker 镜像**：`ghcr.io/fluixzhang/quark-to-jellyfin:latest`（多架构 `linux/amd64` / `linux/arm64`，由 GitHub Actions 自动构建）
- **已适配客户端**：AFinity（Jellyfin 12.0+）、Tsukimi、Findroid（Android）、Streamyfin 等

---

## 核心特性

- **夸克网盘媒体库代理**
  - 支持多级嵌套剧集目录扫描、剧集/季/集解析（含动画/字幕组尾部集号与 `END`/`FIN`/`完结` 后缀）。
  - 同 TMDB 剧集自动合并（跳过存在集号重叠的重复版本目录）。
  - 支持 `Season` / `Episode` 图片继承（`Primary`: `Episode → Season → Series`、`Season → Series`；`Backdrop`: `Episode/Season → Series`；输出 `SeriesPrimaryImageTag`）。
- **流媒体代理与转码**
  - 并发分片预取 + 内存 LRU 缓存（单流背压控制、空闲自动清理）。
  - **标准 `MaxStreamingBitrate` 自适应码率切换**（支持 `hybrid` 智能混合 / `quark_only` / `local_only` / `off`）：客户端切画质/码率时优先匹配夸克云端 `v2/play` 最优档位（0 CPU、省带宽），无可用档位或切换非默认音轨时自动回退本机限流 FFmpeg 动态 VOD HLS 软转（支持按需起停、并发/线程/最高分辨率保护与空闲回收）。
  - 可选 **夸克云端转码播放源**（`v2/play`，支持渐进式 MP4 与 HLS `.m3u8` 重写/分片代理，带 `.quark.cn` 域名 SSRF 防护）。
  - 可选 **服务端 HTTP Matroska 实时音频转码**（`ffmpeg` 视频直拷 + 内封字幕直拷 + 音频转 `AAC 2.0`）。
  - **`ffprobe` 智能探测与缓存**：首次播放或后台点击「明细」时探测真实视频/音轨/内封字幕并缓存到 SQLite，默认优先标记 `AAC (≤2ch)` 为 `DefaultAudioStreamIndex`。
- **后台管理功能**（`/admin`）
  - 仪表盘：夸克连通性、24h 网络速率曲线（上游下载 / 代理出口）、分片缓存状态、当前活跃连接（双层读取/缓存进度条 + 媒体明细弹窗 + 断开）。
  - 媒体库与刮削：库管理、TMDB 搜索与绑定、手动调整集信息、OpenSubtitles 字幕拉取。
  - 网盘文件管理：浏览与删除夸克文件，联动刷新关联媒体库。
  - 链接转存与定时追更：支持递归目录 diff 转存，任务日志打印完整新增/跳过路径。
  - 后台任务中心、用户管理（首启自动创建 `admin` 并在控制台打印初始密码）、夸克/TMDB/OpenSubtitles/流媒体代理配置。

---

## 目录结构

```text
.
├── src/
│   ├── main.rs              # 入口、后台采样/缓存回收/定时任务、HTTP 服务
│   ├── config.rs            # 启动配置与运行时设置结构
│   ├── state.rs             # AppState、活跃流、网速计数、日志环缓冲
│   ├── tasks.rs             # 统一后台任务与日志追踪
│   ├── api/                 # Jellyfin 12.4 兼容 API
│   │   ├── mod.rs           # 路由注册（含大小写镜像与 /emby 前缀）
│   │   ├── system.rs        # /System/Info、/System/Info/Public (12.4.0)、/System/Info/Storage
│   │   ├── auth.rs          # 登录、Token 解析、User Policy/SessionInfo DTO
│   │   ├── items.rs         # 库、剧集、季、集、搜索、Suggestions、图片标签继承
│   │   ├── dto.rs           # BaseItemDto / MediaSourceInfo / MediaStream / 时长换算
│   │   ├── images.rs        # 海报/背景图代理、继承回退与本地缓存
│   │   └── playback.rs      # PlaybackInfo、原画/夸克转码/AAC 转码流路由与进度
│   ├── streaming/
│   │   ├── mod.rs           # 单流透传、夸克转码 MP4/HLS 代理、ffmpeg AAC 代理
│   │   ├── chunked.rs       # 并发分片预取 + LRU 缓存 + StreamTap
│   │   └── probe.rs         # ffprobe 探测与 media_probe_cache 读写
│   ├── quark/               # 夸克 API 客户端、直链缓存、递归 diff 转存
│   ├── library/             # 目录扫描、文件名解析、TMDB 刮削/合并、字幕拉取
│   ├── admin/               # 管理后台 API 与自动追更调度
│   └── db/                  # SQLite 初始化、模型与 runtime settings
├── admin/                   # React + Vite + Tailwind 前端（vite-plugin-singlefile 内嵌）
├── migrations/              # SQLite 初始化迁移脚本
├── Dockerfile               # 三阶段构建（node → rust → debian-slim + ffmpeg）
├── docker-compose.yml       # host 网络模式部署示例
└── config.example.toml      # 可选静态配置模板
```

---

## 本地开发

### 环境要求
- Rust（edition 2021）
- Node.js 22+ 与 `pnpm`
- 可选：`ffmpeg` / `ffprobe`（用于音频转码与媒体流探测）

### 构建与检查

```bash
# 1. 构建前端（产物 admin/dist/index.html 会被 Rust 嵌入）
cd admin && pnpm install --frozen-lockfile && pnpm build && cd ..

# 2. 后端检查与测试
cargo check --offline
cargo test --offline

# 3. 本地运行
cargo run
```

首次启动且数据库尚无管理员时，会自动创建 `admin` 用户并将随机密码打印到控制台日志（也可通过 `QTJ_ADMIN_USER` / `QTJ_ADMIN_PASSWORD` 指定）。

---

## Docker 部署与构建

镜像由 GitHub Actions 自动构建并发布到 GitHub Container Registry（`ghcr.io/fluixzhang/quark-to-jellyfin`，同时提供 `linux/amd64` 与 `linux/arm64`）。

```bash
# 拉取并启动
docker compose up -d

# 更新到最新镜像
docker compose pull && docker compose up -d

# 停止本地容器
docker compose down

# 本地改代码后自行构建并推送（需先用有 write:packages 权限的 token 登录）
echo "$GHCR_TOKEN" | docker login ghcr.io -u FluixZhang --password-stdin
docker build -t ghcr.io/fluixzhang/quark-to-jellyfin:latest .
docker push ghcr.io/fluixzhang/quark-to-jellyfin:latest
```

**自动构建触发规则**（详见 [`.github/workflows/docker.yml`](.github/workflows/docker.yml)）：

| 触发 | 产出的 tag |
| :--- | :--- |
| 推送到 `main` | `latest`、`main`、`sha-<短哈希>` |
| 推送 `v*` tag | 上述 + `1.2.3`、`1.2` |
| Pull Request | 仅验证构建，不推送 |
| 手动 `workflow_dispatch` | 同 `main` |

### 常用环境变量

| 变量 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `QTJ_HOST` | `0.0.0.0` | 监听地址 |
| `QTJ_PORT` | `8096` | 监听端口 |
| `QTJ_DATA_DIR` | `/app/data` | SQLite、图片与字幕缓存目录 |
| `QTJ_CONFIG` | `config.toml` | 可选配置文件路径 |
| `QTJ_ADMIN_USER` | `admin` | 首启管理员用户名 |
| `QTJ_ADMIN_PASSWORD` | 随机生成 | 首启管理员密码 |
| `QTJ_QUARK_COOKIE` | - | 可覆盖后台配置的夸克 Cookie |
| `QTJ_TMDB_API_KEY` | - | 可覆盖后台配置的 TMDB API Key |
| `QTJ_TMDB_BASE_URL` | `https://api.themoviedb.org/3` | 可覆盖 TMDB 接口地址 |
| `RUST_LOG` | `quark_to_jellyfin=info,tower_http=info` | 排查客户端请求时可加 `tower_http=debug` |
| `TZ` | `Asia/Shanghai` | 容器时区 |

> **网络提示**：`docker-compose.yml` 默认使用 `network_mode: host`，既能保留真实局域网客户端 IP，也可避免部分宿主代理/防火墙规则下 bridge 容器无法访问 TMDB API 的问题。

---

## 开发维护注意事项

1. **Docker 依赖缓存指纹**：[Dockerfile](Dockerfile) 第 11 步预编译依赖层使用 `cargo build --release --locked --quiet`，**不要**单独在预编译层加 `RUSTFLAGS`，否则会导致第 15 步全量重编所有依赖。
2. **Jellyfin 12.4 / AFinity / Findroid 兼容性**：
   - `System/Info` 与 `System/Info/Public` 版本号保持 `12.4.0`（满足 `jellyfin-sdk-kotlin` v1.9.x 3 段语义版本与 AFinity `>= 12.0` 要求）。
   - `jellyfin-sdk-kotlin` 对 ID 会传带短横线 UUID（`8-4-4-4-12`），新增接口查库前需 `replace('-', "")`。
   - `GET /Items?userId=...` 无筛选条件时应返回根目录媒体库视图（`CollectionFolder`）；支持 `Ids`/`ExcludeItemIds`/`NameStartsWith`/`Years`，重复查询参数（如多个 `includeItemTypes`）需用 `Query<Vec<(String, String)>>` 合并。
   - 必填字段：`UserData.{Key, ItemId}`、`MediaSourceInfo.TranscodingSubProtocol`、`MediaStream.IsOriginal`、`DisplayPreferencesDto` 尺寸/滚动/显示布尔、`ItemCounts` 全 12 计数、`ThemeMediaResult.OwnerId`、`SearchHint.Artists` 及非空布尔字段。
3. **夸克时长单位**：夸克接口返回的视频 `duration` 为**秒**（历史列名仍为 `duration_ms`），输出 Jellyfin `RunTimeTicks` 时统一走 `src/api/dto.rs::duration_to_ticks()`。
4. **夸克转码代理**：`v2/play` 返回的 MP4 与 HLS `.m3u8` / `.ts` 分片均校验 `Cookie + Referer + UA`（不带返回 `HTTP 412`），不可直接 302 给裸播放器。
5. **敏感文件**：不要提交 `cookie.txt`、`r_out.txt`、`config.toml`、`data/`、`*.db`。
