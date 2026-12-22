# Quark-to-Jellyfin 后端服务概要设计与开发计划

> 本文档参考 [r_out.txt](./r_out.txt) 的架构思路，并结合当前工作区中的 [jellyfin-rs](./jellyfin-rs) 进行技术评估与方案设计，用于指导后续实现。

---

## 1. 背景与目标

### 1.1 核心诉求
构建一个 **All-in-One 单体后端服务**，将夸克网盘（Quark）映射为兼容 Jellyfin 协议的媒体服务器，替代“Emby/Jellyfin + AList + 反代脚本”的多容器拼接方案。

### 1.2 设计目标
- **极简部署**：单二进制可执行文件 + 内嵌 SQLite 数据库 + 单一配置文件（`config.toml`），无外部数据库依赖，适合 NAS 与家用服务器。
- **夸克网盘直连**：内置 Quark 驱动，支持目录遍历、`fid` 映射、直链获取、内存 LRU + TTL 缓存与过期自动刷新。
- **双模式流媒体引擎**：支持 **302 重定向** 与 **HTTP 流式代理（Proxy）** 两种模式，可按全局 / 媒体库 / 客户端 UA 动态分流；代理模式严格支持 HTTP `Range`（`206 Partial Content`）与断开即时取消上游。
- **最小可用 Jellyfin API**：优先覆盖选片、看图、播放、续播、外挂字幕所需的核心接口，预留 `/emby/*` 路由别名以兼容 Emby 客户端。
- **克制的元数据管理**：优先复用网盘同目录 `.nfo` 与海报图，按需接入 TMDB 补全并本地缓存；避免对网盘大文件做全量 `ffprobe` 触发风控。

### 1.3 非目标（当前阶段不做）
- 服务端实时转码（HLS / 码率自适应）。
- 直播电视、DVR、SyncPlay、完整插件生态。
- 多网盘通用抽象（当前聚焦 Quark，仅在内部保持 trait 边界便于未来扩展）。

---

## 2. 现状评估与技术选型

### 2.1 工作区 `jellyfin-rs` 评估
经检查 [jellyfin-rs](./jellyfin-rs) 源码，其优缺点如下：

| 维度 | `jellyfin-rs` 现状 | 与本项目目标的匹配度 |
| --- | --- | --- |
| 协议覆盖 | 完整的 Jellyfin/Emby 路由、`/emby` 前缀、DTO 字段、Vue 3 管理后台 | **高**，极具参考价值 |
| 数据库 | 强绑定 PostgreSQL（`sea-orm` + `sqlx-postgres`） | **低**，违背零外部依赖/SQLite 诉求 |
| 存储与扫描 | 面向本地文件系统（`walkdir`、`notify`、`ffprobe`） | **低**，缺少云盘存储抽象 |
| 远程流媒体 | 仅对 `.strm` 返回 `302` 重定向，无带自定义 Header 的 Proxy 与 `Range` 透传 | **中**，需大幅重写 |
| 工具链与协议 | 要求 Rust `1.97.1`（当前本机为 `1.95.0`）；`GPL-2.0-only` | **需注意** |

### 2.2 候选方案对比

| 方案 | 描述 | 优点 | 缺点 |
| --- | --- | --- | --- |
| **方案 A（推荐）** | **新建轻量 Rust 单体**（Axum + SQLite），参考 `jellyfin-rs` 的路由与 JSON 协议字段 | 100% 贴合单二进制 + SQLite 诉求；代码精简可控；兼容本机 Rust `1.95.0`；异步流式代理性能与取消语义优秀 | 需自行编写最小 Jellyfin API 子集 |
| 方案 B | 基于 `jellyfin-rs` 二次开发 | 复用现成全量 API 与 Vue 后台 | 需升级 Rust 至 `1.97.1+`；强依赖 PostgreSQL（或大改 ORM/迁移）；代码体量大，受 GPL-2.0 约束 |
| 方案 C | 新建 Go 单体（net/http/chi + SQLite） | 开发极快，本机已有 `go 1.27.0`，部署同样为单二进制 | 与 `jellyfin-rs` 语言不同，复用代码片段不如 Rust 直接 |

> **推荐结论**：采用 **方案 A（Rust + Axum + SQLite）**，把 `jellyfin-rs` 作为 Jellyfin/Emby API 路由和 DTO 字段的对照参考。

### 2.3 推荐技术栈（方案 A）
- **Web 框架**：`axum`（0.8）+ `tower-http`（CORS、Trace）
- **异步运行时**：`tokio`（多线程运行时、优雅退出）
- **HTTP 客户端**：`reqwest`（`rustls`、`stream`、`json`、`gzip`）
- **数据库**：`sqlx`（`sqlite` + `runtime-tokio` + 内置迁移）
- **缓存与去重**：`moka`（异步 LRU + TTL，内置 `try_get_with` 防并发击穿）
- **配置与序列化**：`serde`、`serde_json`、`toml`
- **ID 与时间**：`uuid`（v4/v5）、`chrono`
- **密码与鉴权**：`argon2`（或初期单用户配置 + Token）
- **日志**：`tracing`、`tracing-subscriber`

---

## 3. 总体架构设计

### 3.1 系统架构图

```mermaid
flowchart TB
    Client["Jellyfin / Emby 客户端<br/>(Web / Infuse / VidHub / Tsukimi)"]

    subgraph Server["quark-to-jellyfin 单体服务"]
        API["Jellyfin API 协议层<br/>(鉴权 / 路由 / DTO / /emby 别名)"]
        LibSvc["媒体库与扫描服务<br/>(目录同步 / .nfo / 字幕关联 / TMDB)"]
        PlaySvc["播放与会话服务<br/>(PlaybackInfo / 进度 / 活跃会话)"]
        StreamEngine["双模式流媒体引擎<br/>(策略路由: 302 vs Proxy)"]
        Admin["轻量 Web 管理页 (Phase 3)<br/>(Cookie / 缓存状态 / 策略开关)"]

        subgraph Quark["夸克网盘驱动层 (Quark Driver)"]
            QCache["直链缓存<br/>(LRU + TTL + Singleflight)"]
            QClient["Quark HTTP API 客户端<br/>(Cookie / 列表 / 直链 / 刷新)"]
        end

        DB[("SQLite 数据库<br/>(库 / 媒体 / 字幕 / 进度 / 用户)")]
        Disk[("本地缓存目录<br/>(海报 / 背景图)")]
    end

    QuarkAPI["夸克网盘 API<br/>(drive-pc.quark.cn)"]
    QuarkCDN["夸克下载直链 CDN"]
    TMDB["TMDB API (可选)"]

    Client -->|HTTP / Range| API
    Client -.->|302 直连| QuarkCDN
    API --> LibSvc
    API --> PlaySvc
    API --> StreamEngine
    API --> Admin

    LibSvc --> QClient
    LibSvc --> DB
    LibSvc --> Disk
    LibSvc -.->|按需刮削| TMDB

    PlaySvc --> DB
    StreamEngine --> QCache
    QCache --> QClient
    StreamEngine -->|Proxy 流式拉取<br/>带 Cookie/UA/Referer| QuarkCDN
    QClient --> QuarkAPI
```

### 3.2 目录结构规划

```text
quark-to-jellyfin/
├── Cargo.toml
├── config.example.toml
├── migrations/                  # SQLite 迁移脚本
│   └── 0001_init.sql
├── src/
│   ├── main.rs                  # 入口、日志、信号处理
│   ├── config.rs                # 配置加载与环境变量覆盖
│   ├── state.rs                 # AppState（DB、QuarkDriver、配置、缓存）
│   ├── db/                      # SQLite 初始化与 DAO 查询
│   ├── quark/                   # 夸克网盘驱动层
│   │   ├── mod.rs
│   │   ├── client.rs            # 列目录、获取直链、Header/Cookie 管理
│   │   ├── cache.rs             # LRU + TTL + 并发合并 + 失效刷新
│   │   └── models.rs            # 夸克接口请求/响应模型
│   ├── library/                 # 媒体库与元数据层
│   │   ├── mod.rs
│   │   ├── scanner.rs           # 增量扫描与虚拟路径映射
│   │   ├── parser.rs            # 文件名解析（电影/剧集 SxxExx）
│   │   ├── sidecar.rs           # 同目录 .nfo / 图片 / 外挂字幕匹配
│   │   └── tmdb.rs              # TMDB 刮削与图片缓存 (Phase 3)
│   ├── streaming/               # 双模式流媒体引擎
│   │   ├── mod.rs
│   │   ├── policy.rs            # 302 vs Proxy 分流规则
│   │   ├── redirect.rs          # 302 模式响应
│   │   └── proxy.rs             # 代理模式（Range 透传、403 重试、取消）
│   ├── api/                     # Jellyfin API 协议层
│   │   ├── mod.rs               # 路由注册（含 /emby 别名预留）
│   │   ├── auth.rs              # MediaBrowser Authorization / api_key 解析
│   │   ├── system.rs            # /System/Info/Public
│   │   ├── users.rs             # /Users/AuthenticateByName, /Users/{id}
│   │   ├── items.rs             # /Views, /Items, /Items/{id}, /Search/Hints
│   │   ├── playback.rs          # /PlaybackInfo, /Videos/{id}/stream, /Subtitles
│   │   ├── sessions.rs          # /Sessions/Playing, /Progress, /Stopped
│   │   └── images.rs            # /Items/{id}/Images/{imageType}
│   └── admin/                   # 管理接口与静态页 (Phase 3)
└── tests/                       # 集成测试（Mock Quark 上游 + Range/403 测试）
```

### 3.3 配置文件草案（最小引导 `config.example.toml`）

**夸克参数、媒体库列表、流媒体全局开关、TMDB 配置均不写死在配置文件中**，统一在后台管理端配置并持久化到 SQLite（支持运行时热生效）。`config.toml` 仅保留启动引导所需的最小项（同样支持环境变量覆盖）：

```toml
[server]
host = "0.0.0.0"
port = 8096
server_name = "Quark Jellyfin"
data_dir = "./data"              # SQLite 数据库与本地图片缓存目录

[auth]
# 仅在首次启动且数据库无用户时用于初始化管理员账号
username = "admin"
password = "change-me"
```

> **后台动态配置项（存入 SQLite `app_settings` / `libraries`）**：
> - 夸克配置：`cookie`、`user_agent`、`referer`、`link_cache_ttl_secs`（默认 `600`）、`link_cache_capacity`（默认 `2048`）、`scan_rate_limit_ms`（默认 `200`）
> - 流媒体全局开关：`stream_mode`（`proxy` | `redirect`，默认 `proxy`）、`proxy_connect_timeout_secs`（默认 `15`）、`proxy_max_concurrent`（默认 `64`）
> - 同步配置：`scan_interval_secs`（定时兜底间隔，默认 `3600`，`0` 关闭）、`webhook_debounce_secs`（默认 `15`）、`webhook_delay_secs`（默认 `3`）
> - 媒体库列表：在 `libraries` 表中通过后台自由新增、编辑、删除（不再写死 `[[libraries]]`）

---

## 4. 核心模块概要设计

### 4.1 夸克网盘驱动层（Quark Driver）
- **鉴权管理**：维护 Cookie、`User-Agent`、`Referer`；支持运行时通过 `RwLock` 热更新 Cookie（无需重启服务）。
- **核心接口封装**：
  - `list_dir(pdir_fid, page, size)`：分页遍历目录，返回文件/文件夹列表（`fid`、`file_name`、`size`、`dir`、`updated_at`、`format_type`）。
  - `get_download_url(fid)`：获取文件下载直链及可能伴随的响应 Cookie（如 `__puus`）。
- **直链缓存（`moka`）**：
  - Key：`fid`；Value：`CachedLink { url, extra_headers, fetched_at }`。
  - TTL 默认 600 秒（保守值，避免逼近上游过期临界点）。
  - **并发合并（Singleflight）**：播放器打开大文件时往往同时发多个 `Range` 请求，使用 `try_get_with` 确保同一 `fid` 仅触发一次上游直链请求。
- **失效与刷新**：提供 `invalidate_and_refresh(fid, failed_url)`，当上游返回 `403`/`401` 时，仅当缓存中的 URL 与失败 URL 一致时才驱逐并重新拉取（防止并发下重复刷新风暴）。

### 4.2 媒体库与元数据层（SQLite）

#### 核心表结构
- `users`：`id`, `username`, `password_hash`, `is_admin`, `created_at`
- `access_tokens`：`token`, `user_id`, `device_id`, `device_name`, `app_name`, `created_at`, `last_used_at`
- `libraries`：`id`, `name`, `collection_type`（`movies`/`tvshows`/`mixed`）, `quark_fid`, `quark_path_cache`, `last_scanned_at`, `created_at`
- `api_keys`：`id`, `name`, `key_hash`, `created_at`, `last_used_at`（供 Webhook / 自动转存工具与 Jellyfin 外部接口鉴权）
- `media_items`：
  - `id`（UUID v5：文件类基于 `quark_fid`；虚拟 `Series`/`Season` 基于 `(library_id, series_root_fid)` 或 `(series_id, season_number)`，保证重启/重命名不丢观看进度）
  - `library_id`, `parent_id`, `series_id`, `season_id`, `item_type`（`Folder`/`Movie`/`Series`/`Season`/`Episode`）
  - `name`, `sort_name`, `original_title`, `overview`, `year`, `premiere_date`
  - `season_number`, `episode_number`, `episode_end_number`（支持合集/连播如 `S01E01-E02`）
  - `quark_fid`（文件/目录唯一索引，虚拟季可为空）, `quark_parent_fid`, `virtual_path`, `container`, `file_size`, `updated_at`
  - `tmdb_id`, `imdb_id`, `poster_path`, `backdrop_path`, `nfo_fid`, `nfo_updated_at`
  - `scrape_status`（`pending`/`done`/`failed`/`locked`）, `metadata_locked`（手动绑定后锁定，不被同步覆盖）
  - `scan_generation`（用于扫描结束后清理已删除项）
- `media_subtitles`：`id`, `item_id`, `stream_index`, `quark_fid`, `file_name`, `language`, `title`, `codec`（`srt`/`ass`/`ssa`/`vtt`）, `is_default`
- `user_data`：`user_id`, `item_id`, `playback_position_ticks`, `played`, `play_count`, `last_played_at`, `is_favorite`
- `sync_jobs`：`id`, `library_id`, `target_fid`（可空，空表示全库）, `trigger_source`（`manual`/`webhook`/`schedule`）, `status`（`queued`/`running`/`done`/`failed`）, `added_count`, `updated_count`, `deleted_count`, `error_message`, `started_at`, `finished_at`
- `app_settings`：`key`, `value`（持久化 ServerId、Quark 配置、全局流模式开关、TMDB Key、Webhook 参数等）

#### 4.2.1 夸克与媒体库同步策略（含自动转存触发）

**核心原则：同步（发现文件）与刮削（拉取元数据/图片）解耦。** 新剧集转存后，同步应在几秒内把基础条目写入 SQLite，客户端立刻可见可播；刮削与图片下载交由后台异步队列按限速慢慢补全。

##### 1. 三种同步粒度
- **全库增量扫描（Scheduled / Manual）**：从 `library.quark_fid` 开始递归遍历（BFS），对比 `quark_fid`、`updated_at`、`file_size`、`file_name`：
  - 未变化：仅更新 `scan_generation`，跳过解析与重新入队刮削。
  - 新增/变化：写入或更新 `media_items`，标记 `scrape_status = pending`。
  - 删除：扫描**完整成功**后，删除该库下 `scan_generation < current_gen` 的文件记录，并清理无子项的空 `Season`/`Series`（若扫描中途因网络/Cookie 失败，**不执行删除**，防止误清空整个库）。
- **定向子树扫描（Webhook / 局部刷新，核心）**：当自动转存工具只往某个剧集目录丢了 1 集新片时，仅从指定的 `target_fid`（或通过 `path` 反查到的 `fid`）向下扫描，**只对 `virtual_path LIKE '<target_path>/%'` 且属于该子树的记录做 `scan_generation` 对比清理**，几百毫秒到几秒即可完成，极省 API 额度。
- **单目录跳过优化（可选）**：记录目录的 `updated_at`，在定时快速巡检模式下若目录未变更可跳过（全量兜底扫描仍建议完整遍历，避免网盘深层子目录变更不冒泡更新父目录时间）。

##### 2. 支持“夸克自动转存”触发同步的机制
针对 `quark-auto-save`、脚本、定时任务等自动转存工具，提供 **Webhook 优先 + 定时兜底** 的双通道：

```mermaid
flowchart LR
    Tool["自动转存工具<br/>(quark-auto-save / 脚本)"] -->|HTTP POST + API Key<br/>fid / path / library_id| WH["同步触发入口<br/>(防抖 Debounce 15s<br/>+ 延迟 Delay 3s)"]
    Cron["定时调度器<br/>(如每小时兜底)"] --> Queue["按库串行任务队列<br/>(同库互斥 / 合并重复任务)"]
    WH -->|合并为单次子树/库任务| Queue
    Queue --> Scanner["限速增量扫描器<br/>(仅写入基础文件记录)"]
    Scanner --> DB[("SQLite")]
    Scanner -->|入队 pending| ScrapeQ["异步刮削队列<br/>(.nfo / TMDB / 封面)"]
```

- **多协议触发入口**（均使用 `api_keys` 鉴权，支持 `X-API-Key` 或 `?api_key=`）：
  1. **专用定向 Webhook**：`POST /admin/api/webhooks/sync`
     - 支持参数：`{ "library_id": "...", "fid": "...", "path": "/剧集/庆余年/Season 02" }`（全可选；都不传则刷新全部库；传 `fid` 或 `path` 则自动定位所属媒体库并只扫该子树）。
  2. **兼容标准 Jellyfin 刷新接口**（很多现有转存工具已原生内置 Jellyfin/Emby 刷新回调，无需改脚本）：
     - `POST /Library/Refresh`：触发全库增量扫描。
     - `POST /Library/Media/Updated`：接收 `Updates: [{ Path, UpdateType }]`，自动映射到定向子树扫描。
- **防抖合并（Debounce & Coalescing）**：自动转存常在几秒内连续保存 5–20 集并连续发多次 Webhook。内存中按 `(library_id, target_fid)` 维护防抖窗口（默认 `15s`）：窗口内重复请求合并为 1 次；若同库收到全库刷新，则吸收尚未执行的子树任务。
- **轻微延迟（Delay）**：触发后等待 `webhook_delay_secs`（默认 `3s`），规避网盘刚转存完时列目录接口偶发的短暂最终一致性延迟。
- **同库互斥与限速**：同一媒体库同一时刻只跑一个扫描任务（避免并发写 `scan_generation` 错乱）；两次 `list_dir` 之间间隔 `scan_rate_limit_ms`（默认 `200ms`），防触发夸克风控。
- **无 Webhook 场景兜底**：若用户转存方式无法发回调，依赖 `scan_interval_secs` 定时增量扫描；未来也可在后台开启“仅轮询指定追更目录”。

#### 4.2.2 剧集识别绑定与元数据刮削流水线

##### 1. 分类与文件名解析（Parser）
- **目录类型约束**：`movies` 库下的视频直接归为电影；`tvshows` 库按剧集解析；`mixed` 库通过是否匹配季/集特征（或存在 `tvshow.nfo`、`Season xx` 子目录）自动分流。
- **强兼容中文与网盘命名**：
  - 清洗发布组与技术标签：`[...]`、`【...】`、`2160p`/`4K`/`HDR`/`REMUX`/`WEB-DL`/`H265`/`AAC` 等。
  - 提取**显式 ID 标签**（最高准确度）：`{tmdb-12345}`、`[tmdbid=12345]`、`{imdb-tt1234567}`。
  - 提取**季/集号**（按优先级）：
    1. `S01E05`、`S1E5`、`S01E05-E06` / `S01E05E06`（多集）
    2. `1x05`
    3. 中文：`第1季 第05集`、`第05集`、`第5话`、`EP05` / `E05`
    4. 番剧/扁平命名：` - 05 `、`[05]`（在 `tvshows` 库中生效）
    5. 季目录回退：父目录为 `Season 02` / `S02` / `第二季` → `season = 2`；`Specials` / `SP` / `OVA` → `season = 0`；均缺失时默认 `season = 1`。

##### 2. 剧集 / 季 / 集 稳定绑定策略
- **剧集（`Series`）绑定**：
  - 标准目录（`/剧集/剧名 (2024)/Season 01/xxx.mkv` 或 `/剧集/剧名/xxx.mkv`）：以 `(library_id, series_root_fid)` 为主分组键，创建或复用虚拟 `Series` 记录，**保证同一文件夹下的所有集永远归属同一部剧，不会因某集文件名略有差异而拆成两部剧**。
  - 扁平目录（用户把不同剧全丢在库根目录）：按解析出的归一化标题 + 年份分组；若后续刮削出相同 `tmdb_id`，自动合并到同一 `Series`。
- **季（`Season`）绑定**：以 `(series_id, season_number)` 唯一绑定。
- **集（`Episode`）绑定**：
  - 以文件 `quark_fid` 唯一标识一条 `Episode` 记录，关联 `(series_id, season_id, episode_number)`。
  - **洗版/替换（更高质量文件覆盖）**：若新文件与旧文件同属 `(series_id, season_number, episode_number)` 且旧文件在本次扫描中被删除，可将旧 `Episode` 的 `user_data`（观看进度/已看状态）迁移到新记录（可选开关）。
- **人工纠偏与锁定**：在管理后台可对任意剧集/电影搜索 TMDB 重新绑定，并支持单集手动改季/集号；修改后置 `metadata_locked = true`，后续自动同步只追加新集，**绝不覆盖用户修正过的绑定与元数据**。

##### 3. 元数据刮削优先级链（克制、省请求）
1. **Level 0（已锁定）**：`metadata_locked = true` → 跳过刮削，仅保留/补充新集。
2. **Level 1（显式 ID）**：目录或文件名含 `tmdbid` / `imdbid` → 直接按 ID 查询，零歧义。
3. **Level 2（同目录 `.nfo`）**：若网盘同目录存在 `tvshow.nfo` / `movie.nfo` / `<video>.nfo`，且 `nfo_updated_at` 发生变化，则通过 Quark 接口拉取并解析（提取标题、简介、年份、`<tmdbid>`、季集标题等）；未变化则直接跳过不重复下载。
4. **Level 3（TMDB API，批量抓取）**：
   - 使用 `title + year` 搜索（优先 `language=zh-CN`，简介/图片缺失时回退 `en-US`），按名称相似度与年份差打分取最佳匹配。
   - **关键优化**：剧集刮削按**季**批量请求 `GET /tv/{tmdb_id}/season/{season_number}`，**1 次请求即可拿到整季所有分集的标题、简介、播出日期和剧照**，避免为每集单独请求。
5. **Level 4（兜底展示）**：未配置 TMDB Key、无 `.nfo` 或匹配失败时，直接使用清洗后的目录名/文件名作为标题，确保影片立即可播放。

##### 4. 旁路文件与图片缓存
- **外挂字幕**：同目录 `.srt`/`.ass`/`.ssa`/`.vtt` 按前缀匹配写入 `media_subtitles`（自动识别 `.zh`/`.chs`/`.cht`/`.eng` 语言标签）。
- **海报/背景图/剧照**：优先记录同目录 `poster.jpg`/`fanart.jpg` 的 `quark_fid`，缺失时记录 TMDB 图片路径；**采用懒加载**（客户端首次请求 `/Items/{id}/Images/{type}` 时再下载并缓存到 `data_dir/images/`），扫描期不批量下载图片。
- **不做全量 `ffprobe`**：避免扫描时大量拉取网盘直链触发风控；`PlaybackInfo` 优先由容器扩展名 + 旁路字幕构建，由播放器自行解封装探测。

### 4.3 Jellyfin API 协议层

#### 最小端点清单

| 分类 | 方法与路径 | 说明 | 阶段 |
| --- | --- | --- | --- |
| 系统 | `GET /System/Info/Public` | 返回 `Id`、`ServerName`、`Version`、`StartupWizardCompleted: true` | Phase 1 |
| 系统 | `GET /System/Info` | 完整服务器信息（鉴权后） | Phase 1 |
| 鉴权 | `POST /Users/AuthenticateByName` | 校验用户名/密码，签发 `AccessToken` 与 `User`/`SessionInfo` | Phase 1 |
| 鉴权 | `GET /Users/Me`、`GET /Users/{userId}` | 用户信息 | Phase 1 |
| 媒体库 | `GET /Users/{userId}/Views` | 首页媒体库列表 | Phase 1 |
| 列表 | `GET /Users/{userId}/Items` | 支持 `ParentId`、`Recursive`、`IncludeItemTypes`、`StartIndex`、`Limit`、`SortBy`、`SortOrder`、`SearchTerm`、`Filters` | Phase 1 |
| 详情 | `GET /Users/{userId}/Items/{itemId}`、`GET /Items/{itemId}` | 单条详情（含 `MediaSources`、`UserData`） | Phase 1 |
| 列表扩展 | `GET /Users/{userId}/Items/Resume`、`GET /Users/{userId}/Items/Latest`、`GET /Search/Hints` | 首页继续观看、最近添加、搜索 | Phase 2 |
| 剧集 | `GET /Shows/{seriesId}/Seasons`、`GET /Shows/{seriesId}/Episodes`、`GET /Shows/NextUp` | 剧集层级浏览 | Phase 2 |
| 播放信息 | `GET/POST /Items/{itemId}/PlaybackInfo` | 返回 `MediaSources`（关键字段见下文） | Phase 1 |
| 视频流 | `GET/HEAD /Videos/{itemId}/stream`、`GET/HEAD /Videos/{itemId}/stream.{container}` | 统一走双模式流媒体引擎（支持 `static=true`） | Phase 1 |
| 字幕流 | `GET/HEAD /Videos/{itemId}/{mediaSourceId}/Subtitles/{index}/Stream.{format}` | 通过 Proxy 透传夸克外挂字幕文件 | Phase 2 |
| 播放进度 | `POST /Sessions/Playing`、`/Sessions/Playing/Progress`、`/Sessions/Playing/Stopped` | 更新 `PositionTicks` 与已看状态 | Phase 2 |
| 已看/收藏 | `POST/DELETE /Users/{userId}/PlayedItems/{itemId}`、`/FavoriteItems/{itemId}` | 标记已看/收藏 | Phase 2 |
| 图片 | `GET /Items/{itemId}/Images/{imageType}` | 返回本地缓存图（未命中时按需从夸克/TMDB 拉取） | Phase 3 |
| 兼容 | `/emby/*` | 路由层嵌套别名（复用全部 handler） | Phase 3 |

#### 鉴权与关键字段约定
- **Token 提取**：同时兼容 `Authorization: MediaBrowser Token="..."`、`X-Emby-Token`、`X-MediaBrowser-Token` 以及 URL Query `api_key` / `ApiKey`。
- **`PlaybackInfo` 核心控制**：
  - `SupportsDirectPlay: true`、`SupportsDirectStream: true`、`SupportsTranscoding: false`
  - `DirectStreamUrl`: `/Videos/{itemId}/stream.{container}?static=true&mediaSourceId={itemId}&api_key={token}`（确保客户端永远回到本服务，由本服务掌握 302/Proxy 切换权）。
  - `MediaStreams`：包含外挂字幕流（`DeliveryMethod: "External"`，`DeliveryUrl` 指向字幕端点）。

### 4.4 双模式流媒体引擎（302 + Proxy）

#### 模式选择（全局单开关）
保持极简，暂不做按客户端 UA 或按媒体库的动态分发：
- 通过后台管理端（或环境变量）的**单一全局开关** `stream_mode` 切换：`proxy`（默认，兜底稳定）或 `redirect`（302）。
- 仅在调试时可选支持 URL Query 临时覆盖（如 `?mode=proxy` / `?mode=redirect`），方便不改全局设置对比验证两种模式。

#### 302 模式
- 从 `QuarkDriver` 获取缓存直链。
- 返回 `302 Found`、`Location: <url>`、`Cache-Control: no-store, no-cache, must-revalidate`（防止客户端缓存过期直链）。

#### 代理模式（Proxy）
- 组装上游请求头：夸克 `Cookie`（含直链接口可能附带的额外 Cookie）、`User-Agent`、`Referer`，并**原样透传**客户端的 `Range`、`If-Range`。
- `HEAD` 请求直接向上游发 `HEAD`（或 `GET Range: bytes=0-0` 兼容不支持 `HEAD` 的节点），仅返回响应头。
- 响应头透传：保留上游状态码（`200`/`206`/`416`）及 `Content-Type`、`Content-Length`、`Content-Range`、`Accept-Ranges`、`ETag`、`Last-Modified`。
- **零整文件缓冲**：通过 `Body::from_stream(upstream_resp.bytes_stream())` 流式 pipe；当客户端断开（如拖动进度条取消旧请求）时，Axum 会 drop 响应流，Tokio/Hyper 自动中止上游连接，避免偷跑流量。
- **并发控制**：使用 `tokio::sync::Semaphore`（`proxy_max_concurrent`）限制最大并发拉流数。
- **403/401 自动重试（至多 1 次）**：在发送响应头给客户端之前，若上游返回 `401`/`403`，调用 `invalidate_and_refresh` 刷新直链并重试一次；若仍失败则返回 `502 Bad Gateway`（若为 Cookie 失效则记录错误状态）。

#### 播放与 403 自动刷新时序图

```mermaid
sequenceDiagram
    participant C as 客户端播放器
    participant S as 流媒体引擎 (Proxy)
    participant Q as QuarkDriver (Cache)
    participant U as 夸克 API / CDN

    C->>S: GET /Videos/{id}/stream (Range: bytes=0-1048575)
    S->>Q: get_download_url(fid)
    alt 缓存命中
        Q-->>S: CachedLink (url_1)
    else 缓存未命中 (singleflight)
        Q->>U: 请求下载直链 API
        U-->>Q: url_1
        Q-->>S: CachedLink (url_1)
    end

    S->>U: GET url_1 (Range + Cookie/UA/Referer)
    alt 返回 206 Partial Content
        U-->>S: 206 + Content-Range + ByteStream
        S-->>C: 206 + 透传头 + ByteStream
    else 返回 403 Forbidden (直链过期)
        S->>Q: invalidate_and_refresh(fid, url_1)
        Q->>U: 重新请求下载直链 API
        U-->>Q: url_2
        S->>U: GET url_2 (Range + Cookie/UA/Referer)
        U-->>S: 206 + ByteStream
        S-->>C: 206 + ByteStream
    end
```

### 4.5 后端管理与运维功能（Admin）

参考 `jellyfin-rs` 的管理后台模块划分，同时保持本项目“轻量、零外部依赖、聚焦夸克网盘代理”的定位，管理端不引入重型前端工程（Node/pnpm），优先采用**单二进制内嵌静态资源**（`rust-embed` 或 `include_str!` 挂载到 `/admin`），通过 `/admin/api/*` JSON 接口交互。

#### 4.5.1 功能模块规划

| 模块 | 核心功能 | 优先级 | 说明 |
| --- | --- | --- | --- |
| **1. 仪表盘（Dashboard）** | 运行状态总览、活跃播放流数量、直链缓存命中率/条目数、夸克 Cookie 健康状态、最近一次扫描结果 | 高（Phase 3 首批） | 一眼看清服务是否正常、有没有被夸克限流 |
| **2. 夸克账号与直链管理** | 在线粘贴/热更新 `Cookie`、`User-Agent`、`Referer`；一键“测试连通性”（校验 Cookie 是否有效）；手动清空直链缓存；调整缓存 TTL | 高（Phase 3 首批） | 解决夸克 Cookie 过期必须 SSH 改配置重启的痛点 |
| **3. 媒体库管理** | 新增/编辑/删除媒体库（名称、类型 `movies`/`tvshows`/`mixed`、绑定夸克目录 `fid`）；**内置夸克目录树选择器**（调用后端 `list_dir` 浏览网盘并点选目录，无需手动抓包查 `fid`） | 高（Phase 3 首批） | 全部存 SQLite，不写死配置，极大降低使用门槛 |
| **4. 扫描、任务与 Webhook** | 手动触发全量/单库增量扫描；查看当前扫描进度与历史记录（已扫目录/新增/更新/删除/失败数）；配置定时扫描间隔、限速与防抖参数；管理 Webhook API Key（供自动转存工具回调） | 高（Phase 3 首批） | 配合定向子树扫描与 `sync_jobs` 表做可视化反馈 |
| **5. 流媒体开关（Streaming）** | **单一全局开关**一键切换 `proxy` / `redirect`（302）；配置代理并发上限与连接超时；查看当前活跃的 Proxy 连接（用户/片名/Range/已传输字节/客户端 UA）并支持手动断开 | 高（Phase 3 首批） | 暂不做复杂 UA 规则，后续有需要再扩展 |
| **6. 元数据与刮削（Metadata）** | 配置 TMDB API Key 与代理地址；查看刮削队列状态（待刮削/失败/已锁定）并支持重试；查看/手动清理本地图片缓存；针对单个剧集/电影**手动搜索 TMDB 绑定并锁定**、修正单集季/集号 | 中（Phase 3 后续） | 补齐“刮削错片”“剧集乱序”和“换封面”的兜底能力 |
| **7. 用户与访问控制（Users）** | 管理员修改密码；新增/禁用普通用户（家庭成员各自独立观看进度与收藏）；查看/吊销已签发的客户端 `AccessToken`（踢下线） | 中（Phase 3 后续） | 初期可单管理员，后续按需扩展 |
| **8. 日志与诊断（Logs）** | 查看内存环形缓冲区中的最近错误/警告日志（如 `403` 重试、Cookie 失效、扫描报错）；**直链诊断工具**（输入 `item_id` 或 `fid`，测试获取直链及上游 `HEAD`/`Range` 响应头，不暴露敏感 Cookie） | 中（Phase 3 后续） | NAS 部署时排查问题无需频繁翻容器日志 |

#### 4.5.2 管理接口草案（`/admin/api/*`）

- **鉴权与登录**：复用 Jellyfin 的 `users` 与 `access_tokens` 表，仅允许 `is_admin = true` 的账号访问（登录页直接调用 `/Users/AuthenticateByName` 或 `/admin/api/login`）。
- **核心接口**：
  - `GET /admin/api/status`：运行时长、Cookie 状态、缓存统计（命中/未命中/容量）、活跃流数、最近扫描摘要。
  - `GET/PUT /admin/api/quark/config`：读取（脱敏展示 Cookie 尾号）与热更新 Quark 配置。
  - `POST /admin/api/quark/test`：测试当前 Cookie 是否能正常列根目录。
  - `GET /admin/api/quark/dirs?fid=0`：浏览夸克目录（供前端目录选择器使用）。
  - `POST /admin/api/quark/cache/clear`：清空直链缓存。
  - `GET/POST/PUT/DELETE /admin/api/libraries`：媒体库 CRUD。
  - `POST /admin/api/libraries/{id}/scan`、`GET /admin/api/tasks/sync`：触发扫描与查询扫描进度/历史。
  - `POST /admin/api/webhooks/sync`：外部自动转存触发入口（支持 `library_id` / `fid` / `path` 定向子树同步 + 防抖合并）。
  - `GET/PUT /admin/api/streaming/config`：读写全局流模式开关（`proxy`/`redirect`）、并发上限与超时。
  - `GET /admin/api/streaming/active`、`DELETE /admin/api/streaming/active/{stream_id}`：查看与中止活跃代理流。
  - `GET/PUT /admin/api/metadata/config`、`POST /admin/api/metadata/cache/clear`、`POST /admin/api/items/{id}/bind`：TMDB 与图片缓存管理、单条媒体手动绑定 TMDB 并锁定。
  - `GET/POST/DELETE /admin/api/users`、`GET/DELETE /admin/api/tokens`、`GET/POST/DELETE /admin/api/api-keys`：用户、会话 Token 与 Webhook API Key 管理。
  - `GET /admin/api/logs`、`POST /admin/api/debug/probe`：最近日志与单文件直链探测。

#### 4.5.3 配置优先级与安全约束
- **生效优先级**：`环境变量` > `SQLite（管理端热更新）` > `config.toml` > `代码默认值`。
  - *说明*：首次启动从 `config.toml` 引导默认值；一旦在管理后台修改并保存，写入 SQLite `app_settings` 表并立即刷新内存中的 `RwLock` 状态，重启后依然保留。
- **安全与脱敏**：
  - `Cookie`、TMDB API Key 等敏感字段在 API 返回和日志输出中必须脱敏（仅返回是否已配置及末 6 位）。
  - 可选配置 `admin.enabled`（默认 `true`）与 `admin.bind_local_only`（若暴露公网，建议仅在内网开放 `/admin` 或配合反代鉴权）。
  - 诊断工具仅返回脱敏后的状态码与响应头，绝不向前端回传完整 Cookie 或上游敏感凭证。

---

## 5. 关键风险与应对

| 风险点 | 影响 | 应对措施 |
| --- | --- | --- |
| 夸克直链校验 UA / Referer / Cookie | 302 模式下通用播放器返回 403 无法播放 | 默认启用 `proxy` 模式；仅对确认兼容或特殊通道的客户端/库开启 `redirect` |
| 夸克接口风控 / 限速 | 扫描或频繁拖动时被临时封禁 | 直链 LRU+TTL 缓存 + singleflight 去重；扫描加入请求间隔限速；不做全量 `ffprobe` |
| 并发 `Range` 导致连接耗尽或偷跑流量 | 大文件打开/拖动卡顿、NAS 带宽占满 | 流式 pipe + drop 自动取消上游；配置连接池与 `Semaphore` 并发上限 |
| 夸克 Cookie 过期 | 无法列目录或获取直链 | 捕获鉴权错误并打标告警；支持配置/Web 后台热更新 Cookie |
| 不同客户端 Jellyfin 字段/路径差异 | 列表空白或无法点击播放 | 对照 `jellyfin-rs` 实现常见路由变体与 `Authorization` 解析；实机逐个验证 |

---

## 6. 分阶段开发计划

总周期预计 **2–3 周**（按个人业余/全职节奏可弹性调整），优先在第一阶段跑通端到端播放画面。

### Phase 0：脚手架与 Quark API 调研（1–2 天）
- [ ] 初始化 Cargo 工程、配置加载（`config.toml` + env）、`tracing` 日志、优雅退出。
- [ ] 调研并验证夸克网盘 PC Web API（列目录、获取下载直链、所需 Cookie/Header、直链有效期、是否返回额外 `__puus` Cookie）。
- [ ] 编写最小 CLI/集成验证脚本，确认能用本机 Cookie 拉取目录与直链（含 `Range` 206 响应）。
- **验收标准**：`cargo test` 通过；使用真实 Cookie 可列出指定目录并成功 `Range` 下载前 1MB。

### Phase 1：MVP — 跑通最小播放闭环（3–5 天）
- [ ] 实现 `QuarkDriver` 基础版（列目录、获取直链，暂用内存结构）。
- [ ] 实现最小 Jellyfin API：`/System/Info/Public`、`/System/Info`、`/Users/AuthenticateByName`、`/Users/{id}/Views`、`/Users/{id}/Items`、`/Items/{id}`、`/Items/{id}/PlaybackInfo`。
- [ ] 实现 `Authorization` / `X-Emby-Token` / `api_key` 鉴权中间件。
- [ ] 实现双模式流媒体引擎：`/Videos/{id}/stream`（含 `.container` 与 `HEAD`），完成 **Proxy 模式（Range 透传 + 断开取消）** 与 **302 模式（`no-store`）**。
- **验收标准**：使用 `curl` 验证 206/416/302 响应；使用 Jellyfin 客户端（如 Web / Infuse / Tsukimi）登录、浏览夸克目录、成功播放视频并任意拖动进度条。

### Phase 2：核心体验补齐（4–6 天）
- [ ] 接入 SQLite（`sqlx`）与迁移脚本，实现用户、Token、媒体库、媒体项、字幕、播放进度持久化。
- [ ] 实现 `moka` 直链缓存（LRU + TTL + singleflight）与 Proxy 403/401 自动刷新重试。
- [ ] 实现增量扫描器（定时 + 手动触发、限速、`scan_generation` 清理、UUID v5 稳定 `ItemId`）。
- [ ] 实现文件名解析与剧集层级 API（`/Shows/{id}/Seasons`、`/Episodes`、`/NextUp`）。
- [ ] 实现外挂字幕自动关联与字幕流端点（`.srt`/`.ass`/`.vtt`）。
- [ ] 实现播放进度与状态同步（`/Sessions/Playing/*`、已看/收藏、`/Items/Resume`、`/Items/Latest`、`/Search/Hints`）。
- [ ] 实现分流策略路由（Query > 媒体库 > UA 规则 > 全局默认）。
- **验收标准**：重启服务后进度不丢失；拖动进度条时日志显示直链缓存命中且无重复上游直链请求；外挂字幕可正常加载；模拟 403 可自动刷新直链并无感播放。

### Phase 3：元数据、管理页与生态完善（5–7 天）
- [ ] 实现旁路 `.nfo` 解析与同目录海报/背景图按需拉取 + 本地缓存（`/Items/{id}/Images/{type}`）。
- [ ] 按需接入 TMDB API 刮削（缺失元数据时补全）。
- [ ] 挂载 `/emby/*` 路由别名并验证 Emby 客户端兼容。
- [ ] 内嵌轻量 Web 管理页（单页 HTML/静态资源，使用 `include_str!` 或 `rust-embed` 打进单二进制）：
  - 在线更新 Quark Cookie（热生效）与状态检测
  - 触发媒体库扫描与查看状态
  - 查看直链缓存命中率与活跃代理流数量
  - 一键切换 302 / Proxy 默认策略
- [ ] 补充 `Dockerfile`、`docker-compose.yml` 与使用文档。
- **验收标准**：海报墙正常显示；可通过 Web 页面热更新 Cookie 并切换 302/Proxy；单二进制或单容器可一键启动运行。

---

## 7. 测试与验证策略

1. **单元测试**：
   - `Authorization` Header 与 Query 鉴权解析。
   - 电影 / 剧集文件名解析（`S01E01`、年份、多语言字幕后缀）。
   - 分流策略优先级匹配。
2. **集成测试（Mock 上游）**：
   - 使用本地 mock HTTP server 模拟夸克 API 与 CDN。
   - 验证 `Range` 透传（单段、后缀、越界 `416`）、`HEAD` 响应。
   - 验证并发请求同一 `fid` 仅触发 1 次上游直链调用（singleflight）。
   - 验证上游返回 `403` 时自动刷新直链并重试成功（且不无限循环）。
   - 验证客户端中途断开时上游请求被取消。
3. **客户端实机验证**：
   - `curl`（基础协议与 Header 回归脚本）
   - Jellyfin Web / 官方客户端
   - 第三方客户端（如 Infuse / VidHub / Tsukimi / SenPlayer）

---

## 8. 待确认事项（进入编码前）

1. **技术路线确认**：**已确认采用方案 A（新建 Rust + Axum + SQLite 单体，参考 `jellyfin-rs`）**。
2. **项目目录位置**：新 Rust 工程是否直接初始化在 `/home/kczhang/Projects/quark_to_jellyfin` 根目录（或单独子目录如 `quark-jellyfin/`）？
3. **首批目标客户端**：你最常用的播放器是哪 1–2 个？（例如 Infuse / VidHub / Tsukimi / Jellyfin Web / SenPlayer），便于在 Phase 1–2 优先对齐其特定字段和是否需要 `/emby` 前缀。
4. **默认流媒体模式**：是否认可默认使用 `proxy` 模式兜底（避免夸克 302 Header 校验失败），按需在配置中开启 `redirect`？
