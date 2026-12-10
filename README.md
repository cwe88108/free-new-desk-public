# Free New Desk

**面向 Windows 11 x64 的现代桌面影音播放器 — 全面兼容主流 TVBox / 影视仓接口，搭配全新 Android 伴侣，四季意境 UI 全面焕新。**

Free New Desk 让你在 Windows 桌面统一管理自己的点播、直播与音乐库：导入你自有或已获授权的 TVBox / 影视仓 / FongMi 配置，借助内置 **Android 伴侣** 原生运行 DEX/JAR 接口，享受流畅的点播、直播、并发聚合搜索与原生播放体验；也可以开箱直接管理本地音乐文件夹，或连接 NAS 上的 SMB / WebDAV 音乐库。

**软件不内置、不推荐任何第三方影视源。** 首次打开没有影视内容，需要自行添加合法来源；体验本地音乐不需要影视配置。

**当前版本 V1.8.1（Android 伴侣焕新 · TVBox/影视仓深度兼容 · 全模块四季 UI 重构）** · [下载 Windows 安装版](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/Free-New-Desk-Setup-1.8.1-x64.exe) · [下载 Android 伴侣 APK](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/Free-New-Desk-Companion-1.8.1.apk) · [SHA256 校验清单](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/SHA256SUMS-PUBLIC.txt) · [问题反馈](https://github.com/cwe88108/free-new-desk-public/issues)

TVBox/FongMi-style desktop media player for Windows 11 x64 built on **Tauri 2 (Rust) + WebView2 + C++ PlayerHost (libmpv)**, featuring a redesigned **Four-Season UI** across all 10 desktop modules, an upgraded **Android Companion** for native DEX/JAR spider execution, broad TVBox/FongMi source compatibility, and local/SMB/WebDAV music library support. No third-party video sources are included; bring your own authorized configuration.

---

## 核心亮点：V1.8.1 三大全面升级

### 1. Android 伴侣全面升级 — 打通 Windows 桌面原生运行 DEX/JAR 接口

针对传统桌面端难以直接运行 Android 生态 `DEX/JAR` 爬虫的痛点，Free New Desk 提供了深度协同的 **Android 伴侣（Free New Desk Companion）**，在 V1.8.1 中实现了体验与视觉的全面跃升：

- **局域网 Wi-Fi / ADB 双通道配对**：Windows 安装包已内置最新伴侣 APK，可在 Android 手机、平板或电视盒子上快速安装；在桌面「设置 → Android 伴侣」中填入局域网地址或开启 ADB 转发即可配对，将依赖 Android 运行时的 DEX/JAR 接口交由伴侣原生执行。
- **桌面端远程配置中心与扫码登录**：支持将伴侣端爬虫的配置菜单、输入表单与二维码直接透传至 Windows 桌面弹窗操作，扫码登录完成后自动轮询刷新状态，告别在电视盒子上用遥控器逐字输入的繁琐。
- **「秋庭鎏金」纯原生 UI 与全新应用图标**：零第三方 UI 依赖彻底重构伴侣界面，换装全新**「宣纸鎏金羽翼」**全密度应用图标（`mdpi`–`xxxhdpi` 方形与圆形适配）；新增运行状态遥测格、Wi-Fi/ADB 地址与配对令牌一键复制、重置令牌二次确认弹窗以及前台保活与悬浮窗权限引导。
- **伴侣全源并发聚合搜索与接口原序**：完善伴侣模式下 `T3_JAR` 子源兼容判定与多源并发聚合搜索，导入配置严格保留原始子源顺序。

### 2. 全面兼容主流 TVBox / 影视仓接口生态

围绕主流 TVBox、影视仓（FongMi）与猫影视配置规范进行深度适配，并重点攻克高画质/4K 子源的海报加载与分页难题：

| 接口 / 协议类型 | 支持方式与能力说明 |
| --- | --- |
| **Android DEX / JAR（TVBox / 影视仓主流 JAR）** | 通过 **Android 伴侣** 原生运行，支持分类浏览、筛选、详情、多线路播放、远程配置弹窗、扫码登录与多源并发聚合搜索 |
| **JS Spider / Drpy / Drpy2** | 独立沙箱工作进程隔离运行（不进入渲染层），支持脚本执行授权审计 |
| **CMS XML / JSON & Type4** | 原生高速解析，支持多分类、高级筛选与并发搜索 |
| **XYQ / XBPQ & 单仓 / 多仓配置** | 支持 URL / JSON / 本地文件快捷导入，自动识别多仓结构并严格保留原始子源排序 |
| **纯 JVM JAR / Plugin Host（可选）** | 独立 JVM / 插件宿主隔离运行，需本机备有 Java 17+ |
| **直播源与 EPG 节目表** | 支持 M3U / TXT / JSON 直播列表、多线路测速、断流自动换线、XMLTV / gzip 节目表与节目预约 |

**高画质 / 4K 子源关键体验强化：**
- **原生防盗链海报解析与比例铺满**：升级 Rust 原生 `fnd-image` 协议，完整解析 TVBox `@Headers` / `@Referer` / `@User-Agent` / `@Cookie` 图片后缀，支持中转图床自动解包回退与 Referer 自适应重试；统一修复各页面海报 `object-fit: cover` 自适应铺满，消除黑边、裁切错位与缺图。
- **点播分类「加载更多」与分页修复**：修复未返回总页数（`pagecount`）或返回极大占位页数的爬虫被锁死在首页的问题，提供列表底部**「加载更多资源（追加下一页）」**与**「上一页 / 下一页」**双模式流畅翻页。

> **兼容性说明**：协议支持不等于每个外部来源均保证可播放，实际效果取决于用户自行导入的来源响应、网络环境与媒体编码兼容性。

### 3. 全模块 UI 重构与四季主题美化

对桌面端全部 **10 大功能模块** 进行了系统级重构与视觉美化，统一排版留白、卡片层次与色彩对比度，兼顾大屏浏览效率与东方审美质感：

- **四季意境主题体系**：内置 **春山新雨、夏花流火、秋庭鎏金、凛冬初雪** 四套完整主题，补全春夏秋冬艺术氛围底图、侧栏柔边艺术插画与磨砂层可读性优化，一键随心切换。
- **10 大桌面模块精致焕新**：
  - **首页**：四季意境页头、沉浸式续播横幅与 5 列收藏直达海报墙，打开软件即刻接续观看。
  - **点播**：顶部收敛为两行精炼筛选与分类栏，右侧详情改为**按需滑出抽屉**；收起抽屉时呈现 **6 列全宽高清海报墙**，大画幅浏览更畅快。
  - **直播**：重构清晰顶栏、新增**断流自动换线**快捷开关与 5 列单行不折行测速频道表，切台直观利落。
  - **播放器**：整合一体化双行播控底座与双 Tab 队列/音轨字幕侧栏，减少画面遮挡，支持全屏、画中画、硬解、倍速与截图。
  - **音乐**：消除双层标签冗余，统一单层清爽布局，新增无损音质徽标、在线同步歌词与底部浮岛播放 Dock。
  - **聚合搜索 / 收藏 / 历史**：搜索页清晰区分最近搜索与热门建议并配按需详情抽屉；收藏与历史升级规范时间线列表与轻量操作菜单。
  - **来源管理**：精简页头层级，新增 **4 列 KPI 概览**、**一行式快捷导入条**、瘦身 6 列来源表与按需滑出审计抽屉，批量启停与源健康检查一目了然。
  - **设置与诊断**：升级顶部 **6 胶囊锚点导航**，优化 **Android 伴侣与 Java 黄金双卡** 布局与运行环境版本抽屉，排障与配置更直观。

---

## 轻量底层架构（Tauri 2 + WebView2 + C++ PlayerHost）

自 V1.8.0 起，桌面端底层宿主、进程通信与并发调度链路全面迁移至轻量高性能架构，并在 V1.8.1 中持续打磨：

| 维度 | 传统 Electron 架构（V1.7.0） | 现代轻量架构（V1.8.x） | 实际收益 |
| --- | --- | --- | --- |
| **桌面宿主层** | Electron（内置独立 Chromium） | **Tauri 2 (Rust) + Windows 11 原生 WebView2** | 安装包体积由 ~143.9 MiB 降至 **61.96 MiB（含内置 Android 伴侣 APK，缩减约 57%）**，冷启动更快、常驻内存更低 |
| **侧进程通信** | 串行请求阻塞读写 | **Rust 全双工异步多路复用 NDJSON 路由 + 冷启动后台预热** | 消除大配置/高负载下的界面卡顿与假死，来源页与多模块并发读写毫秒级响应 |
| **播放器同步** | 高频 IPC 轮询 | **独立 C++ `PlayerHost` + 4 KiB SeqLock 共享内存 + 命名管道** | 进度采样与歌词时间轴同步零阻塞，切台、切集、拖拽与窗口缩放更跟手 |
| **海报与图片加载** | 渲染端直连受防盗链/CORS 限制 | **Rust 原生异步 `fnd-image` 代理（L1 内存 + L2 磁盘双层缓存）** | 异步连接池并发拉取、原生解析 TVBox 防盗链头与回退重试，海报墙滚动流畅 |
| **聚合搜索与历史** | 串行慢搜、难即时中止 | **点播/直播多源高并发流式搜索 + 真实请求取消 + 历史表无损迁移** | 搜索响应大幅提速，切换关键词即时中断旧任务，播放进度稳定留存 |

---

## 下载与安装

| 你想怎么用 | 下载 V1.8.1 |
| --- | --- |
| **Windows 11 x64 安装版**（Tauri 2 + WebView2 轻量架构，内置最新伴侣 APK，61.96 MiB） | [Free-New-Desk-Setup-1.8.1-x64.exe](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/Free-New-Desk-Setup-1.8.1-x64.exe) |
| **Android 伴侣 APK**（用于手机 / 平板 / 电视盒子运行 DEX/JAR 接口，秋庭鎏金主题 + 宣纸鎏金羽翼图标，3.02 MiB） | [Free-New-Desk-Companion-1.8.1.apk](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/Free-New-Desk-Companion-1.8.1.apk) |
| **核对下载文件完整性** | [SHA256SUMS-PUBLIC.txt](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/SHA256SUMS-PUBLIC.txt) |
| **查看本次安装包对应的脱敏源码快照** | [Free-New-Desk-Source-1.8.1-public.zip](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/Free-New-Desk-Source-1.8.1-public.zip) |

- **系统要求：** 主要开发与实测环境为 **Windows 11 x64**；Windows 10 x64 的完整兼容性尚未逐项验证。
- **运行环境：** 安装包已自带 LGPL `libmpv` 与 WebView2 引导组件，无需另装 VLC / FFmpeg；仅在使用本地纯 JVM JAR 来源时需另备 Java 17+。
- **签名提示：** Windows 安装程序未进行商业发布者代码签名。请使用上方 `SHA256SUMS-PUBLIC.txt` 核对下载文件完整性（校验值不等于发布者签名）。
- **升级建议：** 升级前请先完全退出旧程序并备份个人数据。历史版本见 [全部发行](https://github.com/cwe88108/free-new-desk-public/releases)。

---

## 快速开始

### 三步上手桌面端
1. **下载并安装**：运行 `Free-New-Desk-Setup-1.8.1-x64.exe` 并启动。首次打开没有影视内容属于正常空壳状态。
2. **添加自己的内容（任选一种）**：
   - **体验音乐库**：进入「音乐」页添加本地音乐文件夹，或直接连接 NAS 上的 SMB / WebDAV 共享目录。
   - **导入影视或直播配置**：在「来源」页顶部的快捷导入条粘贴自有或已获授权的 TVBox / 影视仓配置 URL、`sites` / `lives` JSON，或选择本地配置文件；直播支持 M3U / TXT / JSON。
3. **检查来源并开始播放**：导入后可在「来源」页查看兼容类型与健康检查状态，按需启用来源；涉及外部可执行脚本/JAR 时，请先审核来源可信度再授权运行。

### 搭配 Android 伴侣使用 DEX/JAR 来源
1. 将 `Free-New-Desk-Companion-1.8.1.apk`（也可在桌面「设置 → Android 伴侣」中直接导出）安装到同一局域网内的 Android 手机、平板或电视盒子上并启动。
2. 在伴侣界面按引导授予前台保活权限，一键复制 **Wi-Fi 地址与配对令牌**（或通过 USB/网络 ADB 转发）。
3. 在桌面端「设置 → Android 伴侣」填入地址与令牌并测试连通；连接成功后，所有兼容的 DEX/JAR 子源、远程配置扫码登录与多源聚合搜索即可在 Windows 桌面直接无缝运行。

> [示例配置](examples/tvbox-sample.json) 仅用于说明 JSON 格式，其中的 `example.invalid` 为无效占位地址，**不是可播放的演示源**。请替换为本人合法来源；暂无影视配置时，可先体验本地或 NAS 音乐库。

配置默认保存在用户应用数据目录中的 `free-new-desk-public`。请勿向公开 Issue 上传个人来源地址、账号凭据、配对令牌或诊断包。

---

## 功能全景

| 模块 | 核心能力 |
| --- | --- |
| **点播** | 分类、高级筛选、加载更多与翻页、按需滑出详情抽屉、收藏、历史、剧集与多线路切换；原生防盗链 4K 海报加载。 |
| **聚合搜索** | 多来源高并发流式聚合搜索（支持伴侣 DEX/JAR 与本地 JS/CMS 混搜）、实时中止旧任务、最近搜索与热门建议。 |
| **直播与 EPG** | M3U / TXT / JSON、IPTV 多线路、测速表、断流自动换线、XMLTV / gzip 节目表、频道收藏、最近节目与节目预约。 |
| **原生播放器** | 独立 C++ `PlayerHost` + LGPL `libmpv`，原生视频窗口嵌入主窗口；硬件解码、字幕、音轨、倍速、画面比例、截图、全屏、画中画与播放队列。 |
| **音乐库与 NAS** | 本地 / SMB / WebDAV 音乐库，原生 `smb-helper` 会话管理、曲目与艺人封面、手动封面、无损徽标、在线同步歌词、队列、进度记忆与 CUE 分段。 |
| **来源管理与审计** | 4 列 KPI 概览、快捷导入、来源分组、保留原序、批量启停、健康检查、Source Audit 与 JSON 审计报告导出。 |
| **设置与运行诊断** | 四季主题切换、Android 伴侣配对与远程配置中心、分项缓存清理、日志目录、JVM / Plugin / libmpv 运行环境诊断与更新检查。 |

---

## V1.8.1 界面预览与四季主题比对

以下为 **V1.8.1 真实渲染界面**（使用全脱敏演示数据展示，无任何真实第三方影视源）：

### 五大核心界面（首页 · 点播 · 直播 · 播放器 · 音乐）

<p>
  <img alt="V1.8.1 首页界面（春山新雨）" src="docs/screenshots/v1.8.1-home-spring.webp" width="100%"/>
  <br/><em>首页（春山新雨）：四季意境页头、1 大 4 小续播横幅、5 列收藏直达墙与运行概览</em>
</p>

<table>
<tr>
<td width="50%"><img alt="V1.8.1 点播界面（春山新雨）" src="docs/screenshots/v1.8.1-vod-spring.webp"><br/><em>点播（春山新雨）：两行顶控、6 列全宽 4K 海报墙与底部「加载更多资源」</em></td>
<td width="50%"><img alt="V1.8.1 直播界面（夏花流火）" src="docs/screenshots/v1.8.1-live-summer.webp"><br/><em>直播（夏花流火）：断流自动换线、分组频道、多线路测速表与 EPG 节目单</em></td>
</tr>
<tr>
<td width="50%"><img alt="V1.8.1 播放器界面（秋庭鎏金）" src="docs/screenshots/v1.8.1-player-autumn.webp"><br/><em>播放器（秋庭鎏金）：4K HEVC/d3d11va 硬解、东方意境画布、双行播控底座与播放队列</em></td>
<td width="50%"><img alt="V1.8.1 音乐界面（凛冬初雪）" src="docs/screenshots/v1.8.1-music-winter.webp"><br/><em>音乐（凛冬初雪）：本地与 NAS SMB/WebDAV 无损曲库、同步歌词与浮岛播放 Dock</em></td>
</tr>
</table>

### 四季意境主题同屏比对

<table>
<tr>
<td width="50%"><img alt="春山新雨主题" src="docs/screenshots/v1.8.1-vod-spring.webp"><br/><em>春山新雨 · 柔绿宣纸质感与春叶白花侧栏插画</em></td>
<td width="50%"><img alt="夏花流火主题" src="docs/screenshots/v1.8.1-vod-summer.webp"><br/><em>夏花流火 · 暖杏朱红撞色与繁花侧栏插画</em></td>
</tr>
<tr>
<td width="50%"><img alt="秋庭鎏金主题" src="docs/screenshots/v1.8.1-vod-autumn.webp"><br/><em>秋庭鎏金 · 温润米金宣纸与银杏侧栏插画</em></td>
<td width="50%"><img alt="凛冬初雪主题" src="docs/screenshots/v1.8.1-vod-winter.webp"><br/><em>凛冬初雪 · 极简水墨素白与雪山侧栏插画</em></td>
</tr>
</table>

---

## 安全、更新与免责声明

### 安全与更新机制
- **进程与渲染隔离**：JS Spider、JAR Spider 与 Plugin 均不进入渲染层；界面保持沙箱与 WebSecurity 隔离，外部图片统一经由带 SSRF 防护的 Rust `fnd-image` 协议代理。
- **显式执行授权**：外部可执行来源默认不自动获得运行授权；代码或配置变更后需重新审核，进程隔离不能代替对来源可信度的审核。
- **透明更新检查**：更新检查仅匿名查询本仓库 GitHub Releases，无需账号或令牌，不使用第三方配置提供的软件更新地址；发现新版本后引导前往发行页手动下载，不静默安装。
- 安全漏洞请按 [SECURITY.md](SECURITY.md) 报告，请勿在公开 Issue 提交凭据、私人来源地址或诊断包。

### 内容与责任声明
本软件为纯空壳本地播放器，仅提供配置导入、解析、直播、节目表、音乐管理与媒体播放能力，**不内置任何第三方影视源**。请仅导入本人自有或已获授权的配置与内容，并自行承担合法合规责任。

开发者不提供、推荐、背书或担保任何第三方来源，其可用性、内容和使用条件由来源提供者决定。软件按**“原样”**提供，不提供任何明示或暗示担保；兼容性与测试通过情况不构成内容或服务保证。

[查看 V1.8.1 发行说明](https://github.com/cwe88108/free-new-desk-public/releases/tag/v1.8.1) · [查看 V1.8.0 发行说明](https://github.com/cwe88108/free-new-desk-public/releases/tag/v1.8.0) · [查看全部版本](https://github.com/cwe88108/free-new-desk-public/releases) · [早期 V2 兼容基线](docs/compatibility-v2-status.md)

---

## 开发与构建

构建环境要求：Windows x64、Node.js >=24.18.1、Rust 1.80+（Tauri 2 构建）、JDK 17（Android 伴侣与 JVM 宿主构建）、CMake 与 Visual Studio C++ Build Tools。使用源码前请先阅读下方许可说明。

```powershell
npm ci
npm run verify
# 构建 Android 伴侣 APK
node scripts/build-android-companion.mjs
# 构建 Tauri 2 轻量安装版（自动内嵌伴侣 APK 与体积门禁检查）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-tauri-route-a.ps1
```

构建产物位于 `dist/releases`。更多说明见 [开发文档](docs/README-dev.md)。发行源码快照与构建校验文件见 [V1.8.1 Release](https://github.com/cwe88108/free-new-desk-public/releases/tag/v1.8.1)。

## 第三方与许可

感谢 TVBox / FongMi / 猫影视的配置与接口生态，以及 Tauri、Rust、WebView2、libmpv、Vue、TypeScript、Vite、QuickJS、OkHttp 等组件与开源工具。第三方组件、各自许可证及 `libmpv` 构建来源见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。致谢不代表推荐或担保任何第三方影视源。

**本项目为源码可见（source-available）项目，并非采用开放源代码许可证的项目。** 根据 [LICENSE](LICENSE)，公开源码不授予一般性的再分发、修改、再许可或商业使用授权；此类用途需获得版权所有者的明确许可。第三方组件遵循各自许可证。

## 反馈

遇到问题或有功能建议，欢迎在 [Issues](https://github.com/cwe88108/free-new-desk-public/issues) 提交，请注明软件版本、系统版本与复现步骤，并在提交前移除个人来源地址与敏感信息。

如果 Free New Desk 对你有帮助，欢迎点个 Star 收藏！
