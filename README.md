# Free New Desk

**面向 Windows 11 x64 的下一代纯原生桌面影音播放器 — 纯 Rust 零 Node 架构 + 本机无头安卓引擎 + V2.1.0 专业影院级播放器控制台（原生 `libass` 弹幕、双语副字幕、150% 音频增益、跨源片头片尾记忆、跨源秒切与全屏玻璃伴随控台）。**

Free New Desk 让你在 Windows 桌面统一管理自己的点播、直播与音乐库：导入你自有或已获授权的 TVBox / 影视仓 / FongMi 配置，无需额外准备安卓手机或电视盒子，即可直接通过内置的**本机无头安卓引擎**在 Windows 后台原生运行主流 DEX/JAR 安卓接口（同时也完整保留局域网真机伴侣模式）；也可以开箱直接管理本地音乐文件夹，或连接 NAS 上的 SMB / WebDAV 音乐库。

**软件不内置、不推荐任何第三方影视源。** 首次打开没有影视内容，需要自行添加合法来源；体验本地音乐不需要影视配置。

**当前版本 V2.1.0（影院级三层控制台 · 原生 `libass` GPU 60fps 水平弹幕 · 在线/双语字幕 · 跨源片头片尾与换源 · 全屏磨砂玻璃伴随控台 · 39.37 MiB 零 Node）** · [下载 Windows 安装版 (39.37 MiB)](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.1.0/Free-New-Desk-Setup-2.1.0-x64.exe) · [下载 Android 伴侣 APK (3.02 MiB)](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.1.0/Free-New-Desk-Companion-2.1.0.apk) · [SHA256 校验清单](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.1.0/SHA256SUMS-PUBLIC.txt) · [问题反馈](https://github.com/cwe88108/free-new-desk-public/issues)

TVBox/FongMi-style desktop media player for Windows 11 x64, built on **Pure Rust + Tauri 2 + WebView2 + QuickJS-NG + C++ PlayerHost (libmpv)** with **zero `node.exe` runtime**. **V2.1.0** introduces a redesigned **3-layer cinema player console** with zero-HWND-occlusion side context panels, a native **libass 60fps GPU danmaku engine**, **online/local/bilingual subtitles**, **150% audio boost & night voice normalization**, **cross-source intro/outro skip memory**, **progress-preserving cross-source switching**, **6-mode aspect & HDR tone mapping**, and a **frosted-glass fullscreen overlay**, alongside the built-in **Local Headless Android Companion Host** for standalone Windows compatibility with Android DEX/JAR sources. No third-party video sources are included; bring your own authorized configuration.

---

## V2.1.0 重磅升级：影院级播放器控制台全栈增强

V2.1.0 对标专业客厅/桌面观影体验，从 C++ `libmpv` 播放宿主、Pure Rust 后端到 Vue 3 前端完成全栈重构，并彻底退役历史 Electron / Node 遗留代码（安装包反降近 1 MiB 至 **39.37 MiB**）：

### 1. 三层融合影院控制台 + 右侧零遮挡联动面板
- **解决 Win32 原生视频 HWND 遮挡痛点**：原右上角「画面比例 / 截图 / 画中画 / 全屏」全部归位底部控台，顶栏大幅减负；所有专业调节面板（弹幕 / 字幕 / 音轨 / 片头片尾 / 选集 / 换源 / 更多画质诊断）均在右侧 336px 抽屉**原地零遮挡切换**，视频画布不缩放、不重挂载、零黑屏闪烁。
- **三域自适应控台**：点播展示完整三层控台（含悬停时间戳预览与片头/片尾琥珀色区间标记）；直播自动切换为 `LIVE` 徽章 + 实时 EPG 节目进度条与精简 6 键控制舱；音乐模式自动隐藏视频专属控件。
- **完整键盘快捷键矩阵**：`Space` 播停、`← / →` 快退快进、**长按 `→` 临时 2.0× 倍速（松手恢复）**、`↑ / ↓` 音量 ±5%（最高 150%）、`D / S / A / E / I` 秒开弹幕/字幕/音轨/选集/片头尾、`Z / X` 字幕偏移 ±0.1s、`[ / ]` 倍速微调、`F / P / M / Ctrl+S / Backspace / Esc`。

### 2. 原生 `libass` GPU 60fps 水平弹幕引擎
- **默认关闭零开销**：关闭状态不发网络请求、不编译轨道、零内存占用；开启时分离式胶囊左半一键快切开关、右半展开细调抽屉。
- **多源弹幕与防碰撞排轨**：自动按优先级支持源内自带 `danmakuUrl`、爱奇艺公开 zlib XML、腾讯公开 barrage JSON，并支持手动重搜及导入本地（`.xml / .json / .gz`）或网络链接弹幕；Rust 端 O(N) 确定性物理防碰撞算法编译为标准 `1920×1080` ASS 矢量流，直入 `libmpv` 原生 GPU 合成，窗口 / 画中画 / 全屏帧精确同步。
- **实时热调参**：支持「顶部 1/4 / 上半屏 1/2 / 全屏」显示区域、不透明度（50%–100%）、字号、滚动速度（0.8×–1.25×）、屏蔽固定与彩色特殊弹幕、时间轴偏移（±0.5s / ±2s）毫秒级热替换。

### 3. 三合一字幕系统 + 桌面独享双语副字幕
- **内封 + 在线搜索 + 本地/拖拽挂载**：完整解析内封字幕编码与语言标签；内置免鉴权公开中文字幕检索，支持 `.gz / .zip` 安全防穿越自动解压、UTF-16 自动转码与 SQLite 持久化绑定（下次续播自动挂载）；支持选择本地字幕或直接拖放至控制台/侧栏秒挂。
- **双语副字幕（`secondary-sid`）与影院样式预设**：任意内封或外挂字幕均可一键「设为副字幕」同屏显示中英双语；提供「白字描边 / 柔和黑底 / 暖黄影院」3 套影院预设（兼容 ASS 样式覆盖）、字号缩放、垂直位置滑块与 ±0.1s / ±0.5s 偏移步进。

### 4. 音轨规格透明化、跨源片头片尾记忆、跨源换源与全屏玻璃控台
- **专业音轨与声音控制**：直接展示音轨编码（AAC / EAC3 / DTS / TrueHD）、声道数（2.0 / 5.1 / 7.1）与采样率；支持 **0–150% 软件音量增益**、**夜间人声动态均衡（`dynaudnorm`）**、±50ms / ±200ms 音画延迟微调与首选音轨语言记忆。
- **跨源归一化剧名片头/片尾跳过**：SQLite 跨源共享同一部剧的片头/片尾跳过设置，进度条首尾琥珀区间直观高亮；起播自动跳过片头并滑出 4.2 秒撤销条（支持 `Backspace` 一键回退），片尾自动无缝切下一集。
- **4 列选集网格 & 保留进度跨源换源**：选集面板自动滚动高亮当前集并支持正/倒序；本源多线路秒切与跨源并发聚合搜索自动匹配集数，**保留当前播放时间点无缝续播**。
- **6 档画面比例与画质工具箱**：支持适应 / 满屏裁切 / 16:9 / 4:3 / 拉伸填充 / 原始 1:1、旋转 90°、水平镜像、HDR→SDR 色调映射（`auto / bt.2446a / hable / reinhard / clip`）、亮度/对比度/饱和度、硬解开关、缓冲预设（10s / 20s / 60s）与 A-B 区间循环。
- **全屏沉浸磨砂玻璃伴随控台**：独立透明无焦点夺取置顶伴随窗（顶部双信息胶囊 + 底部双行控台 + 右侧音轨/字幕/选集/线路玻璃抽屉），光标移动自动唤醒、3.2 秒空闲优雅隐藏。

---

## 核心基石：纯 Rust 零 Node 架构 & 本机无头安卓引擎

### 1. 100% 纯 Rust + Tauri 2 + QuickJS-NG（0 `node.exe`）
- **全面零 Node 化**：安装包彻底移除 `node.exe` 与全部历史 Electron / Node 侧车，全部业务 RPC、SQLite WAL 存储、流媒体与防盗链图片代理、直播/EPG 解析、音乐库与 NAS（SMB/WebDAV）扫描、弹幕/字幕引擎全部以 Rust 原生运行。
- **嵌入式 QuickJS-NG 原生沙箱**：直接隔离执行 JS Spider / Drpy / Drpy2 与加解密算法（AES/RSA/MD5/HMAC/Pako），彻底告别多进程冷启开销。

| 架构演进维度 | V1.7.0（Electron） | V1.8.1（Tauri + Node Sidecar） | V2.0.0（纯 Rust 零 Node） | **V2.1.0（全栈影院控台 + 工程瘦身）** |
| --- | --- | --- | --- | --- |
| **桌面宿主与后端** | Electron + Node | Tauri 2 + `node.exe` Sidecar | 100% 纯 Rust（0 `node.exe`） | **100% 纯 Rust（彻底退役遗留 Node 代码）** |
| **安装包体积（x64）** | ~143.9 MiB | 61.96 MiB | 40.28 MiB | **39.37 MiB（缩减约 73%）** |
| **安卓 DEX/JAR 兼容** | 需外部安卓设备 | 需外部安卓设备 | 内置本机无头安卓引擎 | **内置本机无头安卓引擎 + 伴侣 V2.1.0** |
| **播放器控制台能力** | 基础播控 | 基础播控 | 4 KiB SeqLock 共享内存 | **三层影院控台 + 原生弹幕/双语字幕/全屏玻璃窗** |

### 2. 「本机无头安卓引擎」— 单台 Windows 电脑彻底兼容安卓接口
- **零窗口后台原生运行 Android 15 + ARM64 转译**：默认启用 Berberis `arm64-v8a` 转译，100% 兼容依赖原生 `.so` 的加壳 DEX/JAR 4K 源与网盘配置中心；自动推送伴侣 APK、零接触令牌配对、建立 `127.0.0.1:18765` 回环隧道。
- **国内免代理、免 JDK 一键在线安装**：内置多源测速下载器（腾讯云镜像 / Google 国内直连 CDN），支持 HTTP 206 断点续传、暂停/继续/取消、一键复用本机已有 Android SDK 与离线 ZIP 导入。
- **合规环境自检 & 企业级稳定性自愈**：支持标准 UAC 一键开启 WHPX / 放行仅限 `127.0.0.1` 回环防火墙、托管目录安全隔离、桌面弹窗直连网盘配置中心、DASH/M3U8 本地动态端口转发与跨休眠时钟漂移自愈；同时卡片底部全程保留手机/电视盒子局域网真机伴侣配对入口。

---

## 全面兼容主流 TVBox / 影视仓接口生态

| 接口 / 协议类型 | V2.1.0 支持方式与能力说明 |
| --- | --- |
| **Android DEX / JAR（主流加壳 4K 源 / 网盘源）** | **本机无头安卓引擎**（单机即开即用）或 **外部真机 Android 伴侣** 双模式原生执行，支持分类、筛选、详情、多线路/DASH/M3U8/本地动态代理播放、桌面网页配置中心、扫码登录与多源并发聚合搜索 |
| **JS Spider / Drpy / Drpy2** | 嵌入式 **QuickJS-NG** 原生沙箱隔离执行（零 Node 依赖），支持脚本执行哈希授权审计 |
| **CMS XML / JSON & Type4** | Rust 原生高速解析，支持多分类、高级筛选与并发聚合搜索 |
| **XYQ / XBPQ & 单仓 / 多仓配置** | 支持 URL / JSON / 本地文件快捷导入，自动识别多仓结构并严格保留原始子源排序 |
| **纯 JVM JAR / Plugin Host（可选）** | 独立 JVM / 插件宿主隔离运行（按需使用，需本机备有 Java 17+） |
| **直播源与 EPG 节目表** | 支持 M3U / TXT / JSON 直播列表、多线路测速、断流自动换线、XMLTV / gzip 节目表（`tvg-id` / 频道名三重智能匹配）与节目预约 |

> **兼容性说明**：协议与运行时支持不等于每个外部来源均保证可播放，实际效果取决于用户自行导入的来源响应、上游站点状态、网络环境与媒体编码兼容性。

---

## 下载与安装（V2.1.0）

| 你想怎么用 | 下载 V2.1.0 |
| --- | --- |
| **Windows 11 x64 安装版**（纯 Rust + Tauri 2 零 Node 架构，内置最新伴侣 APK，**39.37 MiB**） | [Free-New-Desk-Setup-2.1.0-x64.exe](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.1.0/Free-New-Desk-Setup-2.1.0-x64.exe) |
| **Android 伴侣 APK（V2.1.0）**（可选独立安装至手机 / 平板 / 电视盒子，3.02 MiB） | [Free-New-Desk-Companion-2.1.0.apk](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.1.0/Free-New-Desk-Companion-2.1.0.apk) |
| **核对下载文件完整性** | [SHA256SUMS-PUBLIC.txt](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.1.0/SHA256SUMS-PUBLIC.txt) |
| **查看本次安装包对应的脱敏源码快照** | [Free-New-Desk-Source-2.1.0-public.zip](https://github.com/cwe88108/free-new-desk-public/releases/download/v2.1.0/Free-New-Desk-Source-2.1.0-public.zip) |

- **系统要求：** 主要开发与实测环境为 **Windows 11 x64**（使用本机无头安卓引擎需 CPU 支持虚拟化并开启 Windows 虚拟机监控程序平台 WHPX）；Windows 10 x64 的完整兼容性尚未逐项验证。
- **运行环境：** 安装包已自带 LGPL `libmpv` 与 WebView2 引导组件，**无需安装 Node.js、VLC、FFmpeg 或 JDK**；本机无头安卓引擎可在软件内国内免代理一键下载安装。
- **签名提示：** Windows 安装程序未进行商业发布者代码签名。请使用上方 `SHA256SUMS-PUBLIC.txt` 核对下载文件完整性（校验值不等于发布者签名）。
- **升级建议：** 升级前请先完全退出旧程序并备份个人数据。历史版本见 [全部发行](https://github.com/cwe88108/free-new-desk-public/releases)。

---

## 快速开始

### 一、单机一键开启「本机无头安卓引擎」（推荐）
1. 运行 `Free-New-Desk-Setup-2.1.0-x64.exe` 安装并打开 Free New Desk。
2. 进入左侧 **「设置 → Android 伴侣」**：
   - 若本机尚未安装安卓运行时，根据顶部自检胶囊提示一键开启 WHPX / 放行回环防火墙，点击 **「国内免代理一键下载安装」**（或点击「检测本机已有引擎」直接复用已有 Android SDK / 导入离线 ZIP）。
   - 组件就绪后点击 **「启动本机引擎」**，软件将在后台无窗口启动 Android 15 引擎并自动安装、配对内置伴侣。
3. 前往 **「来源」** 页顶部快捷导入条，导入自有或已获授权的 TVBox / 影视仓配置，即可在 Windows 桌面直接浏览、配置、搜索并流畅播放安卓 DEX/JAR 接口。

### 二、外部手机 / 电视盒子局域网配对（可选）
1. 在「设置 → Android 伴侣」底部常驻展开的局域网配对区导出或下载 `Free-New-Desk-Companion-2.1.0.apk`，安装到同一局域网内的安卓手机、平板或电视盒子上并启动。
2. 复制伴侣端显示的 **Wi-Fi 地址与配对令牌**（或使用 USB/网络 ADB 转发），填入桌面端保存并测试连通即可。

### 三、开箱体验本地与 NAS 音乐库
- 无需导入任何影视配置，直接进入 **「音乐」** 页添加本地音乐文件夹，或连接 NAS 的 **SMB / WebDAV** 共享目录，即可享受无损音质徽标、曲目/艺人封面、在线同步歌词、CUE 分段与浮岛播放 Dock。

> [示例配置](examples/tvbox-sample.json) 仅用于说明 JSON 格式，其中的 `example.invalid` 为无效占位地址，**不是可播放的演示源**。请替换为本人合法来源。

配置默认保存在用户应用数据目录中的 `org.free-new-desk.desktop`。请勿向公开 Issue 上传个人来源地址、账号凭据、配对令牌或诊断包。

---

## 功能全景

| 模块 | 核心能力 |
| --- | --- |
| **影院级播放器（V2.1.0 全新升级）** | 独立 C++ `PlayerHost` + LGPL `libmpv`，三层融合控台 + 7 个右侧零遮挡联动面板；原生 `libass` 60fps 水平弹幕、在线/本地/双语副字幕与 3 套影院预设、150% 音频增益与夜间人声均衡、跨源片头片尾记忆、4 列选集网格、跨源保留进度换源、6 档画面比例与 HDR 色调映射、全屏磨砂玻璃伴随窗。 |
| **本机无头安卓引擎** | 单机无窗口后台运行 Android 15 + ARM64 转译、国内免代理断点续传一键安装、已有 SDK 复用与离线 ZIP 导入、合规 UAC 虚拟化/防火墙引导、时钟漂移自愈与托管目录安全隔离。 |
| **点播** | 分类、高级筛选、加载更多与翻页、按需滑出详情抽屉、6 列高清海报墙、收藏、历史、剧集与多线路切换、网盘网页配置中心弹窗。 |
| **聚合搜索** | 多来源高并发流式聚合搜索（支持本机引擎/外部伴侣 DEX/JAR 与 QuickJS/CMS 混搜）、实时中止旧任务、最近搜索与热门建议。 |
| **直播与 EPG** | M3U / TXT / JSON、IPTV 多线路、测速表、断流自动换线、XMLTV / gzip 节目表、频道收藏、最近节目与节目预约。 |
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
<td width="50%"><img alt="播放器界面（秋庭鎏金）" src="docs/screenshots/v1.8.1-player-autumn.webp"><br/><em>播放器（秋庭鎏金）：4K HEVC/d3d11va 硬解、东方意境画布、影院控台与右侧联动面板</em></td>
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
- **进程与渲染隔离**：QuickJS-NG 沙箱、本机无头安卓引擎 / 外部伴侣均与渲染层隔离；外部图片、弹幕与在线字幕统一经由带 `OutboundPolicy::PublicOnly` SSRF 防护与大小限流的 Rust 代理拉取；本机引擎端口转发与防火墙规则严格限定在 `127.0.0.1` 回环地址。
- **显式执行授权**：外部可执行来源默认不自动获得运行授权；代码或配置变更后需重新审核，进程隔离不能代替对来源可信度的审核；涉及开启 WHPX 或添加回环防火墙规则时均通过标准 Windows UAC 弹窗由用户本人确认。
- **透明更新检查**：更新检查仅匿名查询本公开仓库 GitHub Releases，无需账号或令牌，不使用第三方配置提供的软件更新地址；发现新版本后引导前往发行页手动下载，不静默安装。
- 安全漏洞请按 [SECURITY.md](SECURITY.md) 报告，请勿在公开 Issue 提交凭据、私人来源地址或诊断包。

### 内容与责任声明
本软件为纯空壳本地播放器，仅提供配置导入、解析、直播、节目表、音乐管理与媒体播放能力，**不内置任何第三方影视源**。请仅导入本人自有或已获授权的配置与内容，并自行承担合法合规责任。

开发者不提供、推荐、背书或担保任何第三方来源，其可用性、内容和使用条件由来源提供者决定。软件按**“原样”**提供，不提供任何明示或暗示担保；兼容性与测试通过情况不构成内容或服务保证。

[查看 V2.1.0 发行说明](https://github.com/cwe88108/free-new-desk-public/releases/tag/v2.1.0) · [查看 V2.0.0 发行说明](https://github.com/cwe88108/free-new-desk-public/releases/tag/v2.0.0) · [查看全部版本](https://github.com/cwe88108/free-new-desk-public/releases) · [早期 V2 兼容基线](docs/compatibility-v2-status.md)

---

## 开发与构建

构建环境要求：Windows x64、Node.js >=24.18.1（仅用于前端构建）、Rust 1.80+（纯 Rust Tauri 2 宿主构建）、JDK 17（仅用于编译 Android 伴侣 APK）、CMake 与 Visual Studio C++ Build Tools。使用源码前请先阅读下方许可说明。

```powershell
npm ci
npm run check:public-sanitization
npm run lint
npm run build
# 构建 Android 伴侣 V2.1.0 APK
node scripts/build-android-companion.mjs
# 构建纯 Rust 零 Node Tauri 2 安装版（自动跑 Rust 单元测试、内嵌伴侣 APK 与 48 MiB 体积门禁）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-tauri-route-a.ps1
```

构建产物位于 `apps/desktop-tauri/target/release/bundle/nsis` 与 `dist/releases`。更多说明见 [开发文档](docs/README-dev.md)。发行源码快照与构建校验文件见 [V2.1.0 Release](https://github.com/cwe88108/free-new-desk-public/releases/tag/v2.1.0)。

## 第三方与许可

感谢 TVBox / FongMi / 猫影视的配置与接口生态，以及 Tauri、Rust、QuickJS-NG、WebView2、libmpv、Vue、TypeScript、Vite、OkHttp 等组件与开源工具。第三方组件、各自许可证及 `libmpv` 构建来源见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。致谢不代表推荐或担保任何第三方影视源。

**本项目为源码可见（source-available）项目，并非采用开放源代码许可证的项目。** 根据 [LICENSE](LICENSE)，公开源码不授予一般性的再分发、修改、再许可或商业使用授权；此类用途需获得版权所有者的明确许可。第三方组件遵循各自许可证。

## 反馈

遇到问题或有功能建议，欢迎在 [Issues](https://github.com/cwe88108/free-new-desk-public/issues) 提交，请注明软件版本、系统版本与复现步骤，并在提交前移除个人来源地址与敏感信息。

如果 Free New Desk 对你有帮助，欢迎点个 Star 收藏！
