# Free New Desk

**面向 Windows 11 x64 的下一代纯原生桌面影音播放器 — V2.0.0 底层架构彻底重构（纯 Rust 零 Node），全新集成「本机无头安卓引擎」，单台电脑即可完整兼容主流 TVBox / 影视仓安卓接口。**

Free New Desk 让你在 Windows 桌面统一管理自己的点播、直播与音乐库：导入你自有或已获授权的 TVBox / 影视仓 / FongMi 配置，无需额外准备安卓手机或电视盒子，即可直接通过内置的**本机无头安卓引擎**在 Windows 后台原生运行主流 DEX/JAR 安卓接口（同时也完整保留局域网真机伴侣模式）；也可以开箱直接管理本地音乐文件夹，或连接 NAS 上的 SMB / WebDAV 音乐库。

**软件不内置、不推荐任何第三方影视源。** 首次打开没有影视内容，需要自行添加合法来源；体验本地音乐不需要影视配置。

**当前版本 V2.0.0（纯 Rust 零 Node 架构彻底重构 · 本机无头安卓引擎免代理一键安装 · 100% 单机兼容安卓接口）** · [下载 Windows 安装版 (40.28 MiB)](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.0.0/Free-New-Desk-Setup-2.0.0-x64.exe) · [下载 Android 伴侣 APK (3.02 MiB)](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.0.0/Free-New-Desk-Companion-2.0.0.apk) · [SHA256 校验清单](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.0.0/SHA256SUMS-PUBLIC.txt) · [问题反馈](https://github.com/cwe88108/free-new-desk-public/issues)

TVBox/FongMi-style desktop media player for Windows 11 x64, completely re-architected in **V2.0.0** on **Pure Rust + Tauri 2 + WebView2 + QuickJS-NG + C++ PlayerHost (libmpv)** with **zero `node.exe` runtime**, featuring a new built-in **Local Headless Android Companion Host** for 100% standalone Windows compatibility with Android DEX/JAR interfaces, domestic proxy-free one-click engine installation, a redesigned **Four-Season UI**, and local/SMB/WebDAV music library support. No third-party video sources are included; bring your own authorized configuration.

---

## 核心里程碑：V2.0.0 两大底层突破

### 1. 底层架构彻底重构 — 纯 Rust + Tauri 2 + QuickJS-NG，彻底消除 Node.js / Electron

V2.0.0 完成了从早期的 Electron、到 V1.8.x 过渡态 Node Sidecar、再到 **100% 纯 Rust 原生后端（Route B Zero-Node）** 的彻底重构：

- **安装包彻底移除 `node.exe` 与全部 Node 运行时侧车**：所有 **91 个业务 RPC 接口**、SQLite WAL 数据存储、异步流媒体代理、防盗链图片服务、直播/EPG（`roxmltree`）解析、音乐元数据与 NAS（SMB/WebDAV）扫描、配置与健康审计全部以 Rust 原生执行。
- **内置 QuickJS-NG 原生 JS 爬虫沙箱**：使用 `rquickjs` 替代独立 Node 进程直接沙箱运行 JS Spider / Drpy / Drpy2 与加解密算法（AES/RSA/MD5/HMAC/Pako），彻底告别多进程冷启开销与 IPC 序列化瓶颈。
- **体积极致精简、内存大幅下降**：Windows 安装包体积由 V1.7.0 的 ~143.9 MiB、V1.8.1 的 61.96 MiB 锐减至 **40.28 MiB**（含 `libmpv`、C++ `PlayerHost` 与内置 Android 伴侣 APK）；冷启动工作集内存低至 **~31 MB**，高频并发读请求亚毫秒级响应。

| 架构演进维度 | V1.7.0（Electron） | V1.8.1（Tauri + Node Sidecar） | **V2.0.0（纯 Rust 零 Node 架构）** |
| --- | --- | --- | --- |
| **桌面宿主与前端** | Electron（内置 Chromium） | Tauri 2 + WebView2 | **Tauri 2 (Rust) + 原生 WebView2** |
| **后端业务引擎** | Node.js 主进程 + 子进程 | 独立 `node.exe` Sidecar | **100% 纯 Rust 原生分发（0 `node.exe`）** |
| **JS 爬虫运行环境** | Node Worker 进程 | Node Worker 进程 | **嵌入式 QuickJS-NG 原生沙箱** |
| **安装包体积（x64）** | ~143.9 MiB | 61.96 MiB | **40.28 MiB（缩减约 72%）** |
| **安卓 DEX/JAR 兼容** | 需外部安卓设备 | 需外部安卓手机/电视盒子 | **内置本机无头安卓引擎，单台电脑直接兼容** |
| **播放器同步链路** | 高频 IPC 轮询 | C++ `PlayerHost` + 共享内存 | **C++ `PlayerHost` + 4 KiB SeqLock 零阻塞共享内存** |

---

### 2. 全新「本机无头安卓引擎」模块 — 单台 Windows 电脑彻底兼容安卓接口

过去在 Windows 桌面使用 TVBox / 影视仓生态的加壳 `DEX/JAR` 爬虫（尤其是 4K 网盘源、加壳原生 `.so` 源与配置中心），必须额外准备一台安卓手机或电视盒子常开伴侣 App。**V2.0.0 新增「本机无头安卓伴侣引擎（Local Headless Android Companion Host）」，彻底打通单机兼容闭环：**

- **零窗口后台原生运行 Android 15 + ARM64 转译**：
  - 在 Windows 11 本机后台静默运行 Android 15（API 35）无头引擎，默认启用 Google Berberis `arm64-v8a` 转译安装伴侣进程，**100% 兼容依赖 `arm64-v8a` 原生 `.so` 的加壳 DEX/JAR 点播源与 4K 网盘接口**。
  - 启动时自动完成伴侣 APK 推送、随机强令牌零接触配对、`127.0.0.1:18765` 回环隧道建立，无需手动扫码或复制令牌。
- **国内免代理、免 JDK 一键在线下载安装**：
  - 内置纯 Rust 多源测速下载器，自动优选**腾讯云国内镜像**与 **Google 国内直连 CDN**，直拉 `platform-tools`、`emulator` 与 `Android 15 x86_64` 系统镜像（无需安装 JDK / Android Studio，无需代理网络）。
  - 完整支持 **HTTP 206 断点续传、暂停 / 继续 / 取消**、防 Zip Slip 安全解压、自定义安装盘符与剩余磁盘空间实时检测。
  - 支持**一键检测并复用本机已有 Android SDK / 模拟器**，也支持导入离线 ZIP 压缩包。
- **一键合规环境就绪 & 极简安全隔离**：
  - 「设置 → Android 伴侣」提供 **WHPX 硬件虚拟化 / 回环防火墙 / 引擎组件** 3 项环境自检胶囊，支持通过标准 Windows UAC 弹窗一键开启 WHPX 或添加仅限 `127.0.0.1` 本地回环的防火墙放行规则（绝不对外网/局域网暴露端口）。
  - 「清理托管引擎」具备严格路径隔离保护，仅清理软件托管目录与受管 AVD，**绝不触碰用户外部已安装的 Android Studio SDK**。
- **深度兼容性与企业级稳定性自愈**：
  - **网盘网页配置中心直连**：桌面 WebView2 弹窗自动拦截并映射模拟器内网配置地址（`10.0.2.15`）及爬虫动态端口，直接在 Windows 窗口完成扫码/Cookie 配置。
  - **全链路本地流媒体代理修复**：伴侣 V2.0.0 升级弹性线程池（16–128）与按源/按 JAR 细粒度并发锁（消除单慢源拖死全局）；自动透传并改写本地动态端口的 `301/302` 跨协议重定向 `Location`；自动将 DASH MPD / M3U8 清单内嵌的本地动态端口（如 `127.0.0.1:2525` 等）改写为经 `18765/local-forward` 转发，支持 `HTTP 206 Range` 分段秒播。
  - **零崩溃网络与跨休眠时钟自愈**：采用零崩溃 QEMU SLiRP 有线网络 + 三路高速 DNS（`223.5.5.5` / `114.114.114.114` / `8.8.8.8`）；启动与运行期持续比对宿主机与模拟器时钟，自动校正 Quick Boot 快照恢复或 Windows 休眠唤醒后的时钟漂移，防止时间戳签名接口与防盗链播放链接失效；面对 Windows 休眠导致的 WHPX 僵尸进程支持多槽位自动避让，无需重启电脑即可一键恢复。
- **双模式无缝切换**：卡片底部**全程常驻展开**「手机 / 电视盒子 / 外部模拟器局域网配对」区域，用户可随时在「本机无头引擎」与「外部真机安卓伴侣」之间自由切换。

---

## 全面兼容主流 TVBox / 影视仓接口生态

| 接口 / 协议类型 | V2.0.0 支持方式与能力说明 |
| --- | --- |
| **Android DEX / JAR（主流加壳 4K 源 / 网盘源）** | **本机无头安卓引擎**（单机即开即用）或 **外部真机 Android 伴侣** 双模式原生执行，支持分类、筛选、详情、多线路/DASH/M3U8/本地动态代理播放、桌面网页配置中心、扫码登录与多源并发聚合搜索 |
| **JS Spider / Drpy / Drpy2** | 嵌入式 **QuickJS-NG** 原生沙箱隔离执行（零 Node 依赖），支持脚本执行哈希授权审计 |
| **CMS XML / JSON & Type4** | Rust 原生高速解析，支持多分类、高级筛选与并发聚合搜索 |
| **XYQ / XBPQ & 单仓 / 多仓配置** | 支持 URL / JSON / 本地文件快捷导入，自动识别多仓结构并严格保留原始子源排序 |
| **纯 JVM JAR / Plugin Host（可选）** | 独立 JVM / 插件宿主隔离运行（按需使用，需本机备有 Java 17+） |
| **直播源与 EPG 节目表** | 支持 M3U / TXT / JSON 直播列表、多线路测速、断流自动换线、XMLTV / gzip 节目表与节目预约 |

**画质与浏览体验细节：**
- **原生防盗链 4K 海报代理**：Rust 原生 `fnd-image` 协议（L1 内存 + L2 磁盘双层缓存）完整解析 `@Headers` / `@Referer` / `@User-Agent` / `@Cookie` 后缀与中转图床回退，各界面统一 `object-fit: cover` 自适应铺满。
- **点播分类「加载更多」与流畅翻页**：底部同时支持**「加载更多资源（追加下一页）」**与**「上一页 / 下一页」**，右侧详情改为按需滑出抽屉，收起时呈现 **6 列全宽高清海报墙**。

> **兼容性说明**：协议与运行时支持不等于每个外部来源均保证可播放，实际效果取决于用户自行导入的来源响应、上游站点状态、网络环境与媒体编码兼容性。

---

## 下载与安装（V2.0.0）

| 你想怎么用 | 下载 V2.0.0 |
| --- | --- |
| **Windows 11 x64 安装版**（纯 Rust + Tauri 2 零 Node 架构，内置最新伴侣 APK，**40.28 MiB**） | [Free-New-Desk-Setup-2.0.0-x64.exe](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.0.0/Free-New-Desk-Setup-2.0.0-x64.exe) |
| **Android 伴侣 APK（V2.0.0）**（可选独立安装至手机 / 平板 / 电视盒子，含本机/局域网代理流与并发锁升级，3.02 MiB） | [Free-New-Desk-Companion-2.0.0.apk](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.0.0/Free-New-Desk-Companion-2.0.0.apk) |
| **核对下载文件完整性** | [SHA256SUMS-PUBLIC.txt](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.0.0/SHA256SUMS-PUBLIC.txt) |
| **查看本次安装包对应的脱敏源码快照** | [Free-New-Desk-Source-2.0.0-public.zip](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.0.0/Free-New-Desk-Source-2.0.0-public.zip) |

- **系统要求：** 主要开发与实测环境为 **Windows 11 x64**（使用本机无头安卓引擎需 CPU 支持虚拟化并开启 Windows 虚拟机监控程序平台 WHPX）；Windows 10 x64 的完整兼容性尚未逐项验证。
- **运行环境：** 安装包已自带 LGPL `libmpv` 与 WebView2 引导组件，**无需安装 Node.js、VLC、FFmpeg 或 JDK**；本机无头安卓引擎可在软件内国内免代理一键下载安装。
- **签名提示：** Windows 安装程序未进行商业发布者代码签名。请使用上方 `SHA256SUMS-PUBLIC.txt` 核对下载文件完整性（校验值不等于发布者签名）。
- **升级建议：** 升级前请先完全退出旧程序并备份个人数据。历史版本见 [全部发行](https://github.com/cwe88108/free-new-desk-public/releases)。

---

## 快速开始

### 一、单机一键开启「本机无头安卓引擎」（推荐）
1. 运行 `Free-New-Desk-Setup-2.0.0-x64.exe` 安装并打开 Free New Desk。
2. 进入左侧 **「设置 → Android 伴侣」**：
   - 若本机尚未安装安卓运行时，根据顶部自检胶囊提示一键开启 WHPX / 放行回环防火墙，点击 **「国内免代理一键下载安装」**（或点击「检测本机已有引擎」直接复用已有 Android SDK / 导入离线 ZIP）。
   - 组件就绪后点击 **「启动本机引擎」**，软件将在后台无窗口启动 Android 15 引擎并自动安装、配对内置伴侣。
3. 前往 **「来源」** 页顶部快捷导入条，导入自有或已获授权的 TVBox / 影视仓配置，即可在 Windows 桌面直接浏览、配置、搜索并流畅播放安卓 DEX/JAR 接口。

### 二、外部手机 / 电视盒子局域网配对（可选）
1. 在「设置 → Android 伴侣」底部常驻展开的局域网配对区导出或下载 `Free-New-Desk-Companion-2.0.0.apk`，安装到同一局域网内的安卓手机、平板或电视盒子上并启动。
2. 复制伴侣端显示的 **Wi-Fi 地址与配对令牌**（或使用 USB/网络 ADB 转发），填入桌面端保存并测试连通即可。

### 三、开箱体验本地与 NAS 音乐库
- 无需导入任何影视配置，直接进入 **「音乐」** 页添加本地音乐文件夹，或连接 NAS 的 **SMB / WebDAV** 共享目录，即可享受无损音质徽标、曲目/艺人封面、在线同步歌词、CUE 分段与浮岛播放 Dock。

> [示例配置](examples/tvbox-sample.json) 仅用于说明 JSON 格式，其中的 `example.invalid` 为无效占位地址，**不是可播放的演示源**。请替换为本人合法来源。

配置默认保存在用户应用数据目录中的 `org.free-new-desk.desktop`。请勿向公开 Issue 上传个人来源地址、账号凭据、配对令牌或诊断包。

---

## 功能全景

| 模块 | 核心能力 |
| --- | --- |
| **本机无头安卓引擎** | 单机无窗口后台运行 Android 15 + ARM64 转译、国内免代理断点续传一键安装、已有 SDK 复用与离线 ZIP 导入、合规 UAC 虚拟化/防火墙引导、时钟漂移自愈与托管目录安全隔离。 |
| **点播** | 分类、高级筛选、加载更多与翻页、按需滑出详情抽屉、6 列高清海报墙、收藏、历史、剧集与多线路切换、网盘网页配置中心弹窗。 |
| **聚合搜索** | 多来源高并发流式聚合搜索（支持本机引擎/外部伴侣 DEX/JAR 与 QuickJS/CMS 混搜）、实时中止旧任务、最近搜索与热门建议。 |
| **直播与 EPG** | M3U / TXT / JSON、IPTV 多线路、测速表、断流自动换线、XMLTV / gzip 节目表、频道收藏、最近节目与节目预约。 |
| **原生播放器** | 独立 C++ `PlayerHost` + LGPL `libmpv`，原生视频窗口嵌入主窗口；硬件解码、字幕、音轨、倍速、画面比例、截图、全屏、画中画与播放队列。 |
| **音乐库与 NAS** | 本地 / SMB / WebDAV 音乐库，原生 `smb-helper` 会话管理、曲目与艺人封面、手动封面、无损徽标、在线同步歌词、队列、进度记忆与 CUE 分段。 |
| **来源管理与审计** | 4 列 KPI 概览、快捷导入、来源分组、保留原序、批量启停、健康检查、Source Audit 与 JSON 审计报告导出。 |
| **设置与运行诊断** | 四季意境主题切换、本机无头安卓引擎控制台与局域网配对、分项缓存清理、日志目录、运行环境诊断与自动更新检查。 |

---

## 四季意境 UI 预览与主题比对

以下为真实渲染界面预览（使用全脱敏演示数据展示，无任何真实第三方影视源）：

### 五大核心界面（首页 · 点播 · 直播 · 播放器 · 音乐）

<p>
  <img alt="首页界面（春山新雨）" src="docs/screenshots/v1.8.1-home-spring.webp" width="100%"/>
  <br/><em>首页（春山新雨）：四季意境页头、1 大 4 小续播横幅、5 列收藏直达墙与运行概览</em>
</p>

<table>
<tr>
<td width="50%"><img alt="点播界面（春山新雨）" src="docs/screenshots/v1.8.1-vod-spring.webp"><br/><em>点播（春山新雨）：两行顶控、6 列全宽 4K 海报墙与底部「加载更多资源」</em></td>
<td width="50%"><img alt="直播界面（夏花流火）" src="docs/screenshots/v1.8.1-live-summer.webp"><br/><em>直播（夏花流火）：断流自动换线、分组频道、多线路测速表与 EPG 节目单</em></td>
</tr>
<tr>
<td width="50%"><img alt="播放器界面（秋庭鎏金）" src="docs/screenshots/v1.8.1-player-autumn.webp"><br/><em>播放器（秋庭鎏金）：4K HEVC/d3d11va 硬解、东方意境画布、双行播控底座与播放队列</em></td>
<td width="50%"><img alt="音乐界面（凛冬初雪）" src="docs/screenshots/v1.8.1-music-winter.webp"><br/><em>音乐（凛冬初雪）：本地与 NAS SMB/WebDAV 无损曲库、同步歌词与浮岛播放 Dock</em></td>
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
- **进程与渲染隔离**：QuickJS-NG 沙箱、本机无头安卓引擎 / 外部伴侣均与渲染层隔离；外部图片统一经由带 SSRF 防护的 Rust `fnd-image` 协议代理；本机引擎端口转发与防火墙规则严格限定在 `127.0.0.1` 回环地址。
- **显式执行授权**：外部可执行来源默认不自动获得运行授权；代码或配置变更后需重新审核，进程隔离不能代替对来源可信度的审核；涉及开启 WHPX 或添加回环防火墙规则时均通过标准 Windows UAC 弹窗由用户本人确认。
- **透明更新检查**：更新检查仅匿名查询本公开仓库 GitHub Releases，无需账号或令牌，不使用第三方配置提供的软件更新地址；发现新版本后引导前往发行页手动下载，不静默安装。
- 安全漏洞请按 [SECURITY.md](SECURITY.md) 报告，请勿在公开 Issue 提交凭据、私人来源地址或诊断包。

### 内容与责任声明
本软件为纯空壳本地播放器，仅提供配置导入、解析、直播、节目表、音乐管理与媒体播放能力，**不内置任何第三方影视源**。请仅导入本人自有或已获授权的配置与内容，并自行承担合法合规责任。

开发者不提供、推荐、背书或担保任何第三方来源，其可用性、内容和使用条件由来源提供者决定。软件按**“原样”**提供，不提供任何明示或暗示担保；兼容性与测试通过情况不构成内容或服务保证。

[查看 V2.0.0 发行说明](https://github.com/cwe88108/free-new-desk-public/releases/tag/v2.0.0) · [查看 V1.8.1 发行说明](https://github.com/cwe88108/free-new-desk-public/releases/tag/v1.8.1) · [查看全部版本](https://github.com/cwe88108/free-new-desk-public/releases) · [早期 V2 兼容基线](docs/compatibility-v2-status.md)

---

## 开发与构建

构建环境要求：Windows x64、Node.js >=24.18.1（仅用于前端构建）、Rust 1.80+（纯 Rust Tauri 2 宿主构建）、JDK 17（仅用于编译 Android 伴侣 APK）、CMake 与 Visual Studio C++ Build Tools。使用源码前请先阅读下方许可说明。

```powershell
npm ci
npm run check:public-sanitization
npm run lint
npm run build
# 构建 Android 伴侣 V2.0.0 APK
node scripts/build-android-companion.mjs
# 构建纯 Rust 零 Node Tauri 2 安装版（自动跑 Rust 单元测试、内嵌伴侣 APK 与 48 MiB 体积门禁）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-tauri-route-a.ps1
```

构建产物位于 `apps/desktop-tauri/target/release/bundle/nsis` 与 `dist/releases`。更多说明见 [开发文档](docs/README-dev.md)。发行源码快照与构建校验文件见 [V2.0.0 Release](https://github.com/cwe88108/free-new-desk-public/releases/tag/v2.0.0)。

## 第三方与许可

感谢 TVBox / FongMi / 猫影视的配置与接口生态，以及 Tauri、Rust、QuickJS-NG、WebView2、libmpv、Vue、TypeScript、Vite、OkHttp 等组件与开源工具。第三方组件、各自许可证及 `libmpv` 构建来源见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。致谢不代表推荐或担保任何第三方影视源。

**本项目为源码可见（source-available）项目，并非采用开放源代码许可证的项目。** 根据 [LICENSE](LICENSE)，公开源码不授予一般性的再分发、修改、再许可或商业使用授权；此类用途需获得版权所有者的明确许可。第三方组件遵循各自许可证。

## 反馈

遇到问题或有功能建议，欢迎在 [Issues](https://github.com/cwe88108/free-new-desk-public/issues) 提交，请注明软件版本、系统版本与复现步骤，并在提交前移除个人来源地址与敏感信息。

如果 Free New Desk 对你有帮助，欢迎点个 Star 收藏！
