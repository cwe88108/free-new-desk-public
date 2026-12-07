# Free New Desk

**在 Windows 桌面管理自己的点播、直播和音乐库。**

Free New Desk 是一款面向 **Windows 11 x64** 的 TVBox / FongMi 风格桌面影音播放器：导入你自有或已获授权的配置，集中浏览、搜索和播放；也可以直接从本地音乐文件夹开始，或连接 NAS 上的 SMB / WebDAV 音乐库。

**软件不内置、不推荐任何第三方影视源。** 首次打开没有影视内容，需要自行添加合法来源；体验本地音乐不需要影视配置。

**当前版本 V1.8.1（全模块四季 UI 焕新 · Android 伴侣生态升级 · 4K 源海报与分页修复）** · [下载安装版](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/Free-New-Desk-Setup-1.8.1-x64.exe) · [Android 伴侣 APK](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/Free-New-Desk-Companion-1.8.1.apk) · [校验清单](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/SHA256SUMS-PUBLIC.txt) · [问题反馈](https://github.com/cwe88108/free-new-desk-public/issues)

TVBox/FongMi-style media player for Windows 11 x64, rebuilt in V1.8.0 on a lightweight **Tauri 2 (Rust) + WebView2 + C++ PlayerHost (libmpv)** architecture for faster startup, lower memory usage, and responsive concurrent operations. No third-party video sources are included; bring your own authorized configuration.

## V1.8.0 底层重构与响应速度提升

V1.8.0 对桌面端底层宿主、进程通信与并发调度链路进行了全面重构，在完整保留全部点播、直播、NAS 与本地音乐能力的前提下，显著压缩体积并全面提升交互响应速度：

| 维度 | V1.7.0 传统架构 | V1.8.0 重构架构 | 实际收益 |
| --- | --- | --- | --- |
| **桌面宿主层** | Electron（内置独立 Chromium） | **Tauri 2 (Rust) + Windows 11 原生 WebView2** | 安装包体积由 ~143.9 MiB 降至 **61.96 MiB（含内置 Android 伴侣 APK，缩减约 57%）**，冷启动更快、常驻内存更低 |
| **侧进程通信** | 串行请求阻塞读写 | **Rust 全双工异步多路复用 NDJSON 路由 + 冷启动后台预热** | 消除大配置/高负载下的界面卡顿与「正在读取导入源」假死，来源页与多模块并发读写毫秒级响应 |
| **播放器同步** | 高频 IPC 轮询 | **独立 C++ `PlayerHost` + 4 KiB SeqLock 共享内存 + 命名管道协同** | 进度采样与歌词时间轴同步零阻塞，切台、切集、拖拽与窗口缩放更跟手 |
| **海报与图片加载** | 渲染端直连受防盗链/CORS 限制 | **Rust 原生异步 `fnd-image` 代理（L1 内存 + L2 磁盘双层缓存）** | 异步连接池并发拉取、自动处理防盗链 Referer，海报墙滚动流畅、二次访问即时命中 |
| **聚合搜索与历史** | 串行慢搜、难即时中止 | **点播/直播多源高并发流式搜索 + 真实请求取消 + 历史表无损迁移** | 搜索响应大幅提速，输入变化或切换时即时中断旧任务不拖慢后续操作，播放进度稳定留存 |

## 先看看界面

以下是 **V1.4.17 打包应用的历史真实截图**，用于展示主要模块和操作方式。

<table>
<tr>
<td width="50%"><img alt="V1.4.17 直播历史界面" src="docs/screenshots/v1.4.17-live.webp"><br/><em>直播：频道、多线路与节目表</em></td>
<td width="50%"><img alt="V1.4.17 点播历史界面" src="docs/screenshots/v1.4.17-vod.webp"><br/><em>点播：分类、筛选、搜索与详情</em></td>
</tr>
<tr>
<td width="50%"><img alt="V1.4.17 播放器历史界面" src="docs/screenshots/v1.4.17-player.webp"><br/><em>播放器：原生播放与常用控制</em></td>
<td width="50%"><img alt="V1.4.17 音乐历史界面" src="docs/screenshots/v1.4.17-music.webp"><br/><em>音乐：音乐库、封面、歌词与队列</em></td>
</tr>
</table>

## 下载与安装

| 你想怎么用 | 下载 V1.8.1 |
| --- | --- |
| 正常安装，创建桌面与开始菜单快捷方式（Tauri 2 + WebView2 轻量架构，内置伴侣 APK） | [Windows x64 安装版](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/Free-New-Desk-Setup-1.8.1-x64.exe) |
| 搭配 Android 手机 / 电视盒子运行 DEX/JAR 点播源（秋庭鎏金单主题 + 宣纸鎏金羽翼图标） | [Android 伴侣 APK](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/Free-New-Desk-Companion-1.8.1.apk) |
| 核对下载文件 | [SHA256 校验值](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/SHA256SUMS-PUBLIC.txt) |
| 查看本次安装包对应的构建输入 | [源码快照](https://github.com/cwe88108/free-new-desk-public/releases/download/v1.8.1/Free-New-Desk-Source-1.8.1-public.zip) |

- **系统：** 主要开发与实测环境是 Windows 11 x64；Windows 10 x64 的完整兼容性尚未验证。
- **运行环境：** 发行包自带 libmpv 与 WebView2 引导组件，无需另装 VLC / FFmpeg；只有使用纯 JVM JAR 来源时才需另备 Java 17+。
- **签名：** Windows 安装程序未进行发布者代码签名，不具有可信发布者签名。可用上方 SHA256 文件核对下载内容，校验值不等于发布者签名。
- **升级：** 先退出旧程序并备份本人数据。更多版本见 [全部发行](https://github.com/cwe88108/free-new-desk-public/releases)。

## 三步开始使用

1. **下载并安装。** 运行 Windows x64 安装程序并启动。首次没有影视内容是正常状态。
2. **添加自己的内容，任选一种方式。**
   - **先体验音乐：** 在音乐模块添加本地音乐文件夹；已有网络音乐库也可添加 SMB / WebDAV。
   - **使用点播或直播：** 在「来源」页粘贴自有或已获授权的 TVBox / FongMi 配置 URL、`sites` / `lives` JSON，或选择本地配置文件；直播列表支持 M3U / TXT / JSON。
3. **选择内容播放。** 音乐库添加后选择曲目；影视配置导入后先查看来源兼容性明细和健康检查结果，再按需启用来源。涉及外部可执行代码时，先审核代码，再批准当前版本执行。

> [示例配置](examples/tvbox-sample.json) 仅说明格式，里面的 `example.invalid` 是无效占位地址，**不是可播放的演示源**。请替换为自己的合法接口；没有影视配置时，可先体验本地音乐。

配置默认保存在用户应用数据目录中的 `free-new-desk-public`。迁移请使用界面提供的导入功能。不要向公开 Issue 上传个人来源地址、账号凭据、令牌或诊断包。

## 能做什么

| 场景 | 功能 |
| --- | --- |
| **集中管理点播** | 分类、筛选、分页、详情、收藏、历史、剧集与线路；多来源并发搜索。 |
| **看直播和节目表** | M3U / TXT / JSON、IPTV 多线路、XMLTV / gzip EPG、频道收藏、最近节目与节目预约。 |
| **在桌面播放** | 独立 C++ PlayerHost + LGPL libmpv，原生视频窗口嵌入主窗口；硬件解码、字幕、音轨、倍速、比例、截图、全屏、画中画与播放队列。 |
| **整理自己的音乐** | 本地 / SMB / WebDAV 音乐库，曲目与艺人封面、手动封面、在线同步歌词、队列、进度记忆与 CUE 分段。 |
| **连接 NAS** | 原生 smb-helper 会话管理，共享目录连接、凭据冲突处理与错误提示。 |
| **检查和整理来源** | 来源分组、批量启停、健康检查、Source Audit 与 JSON 审计报告导出。 |
| **排查运行问题** | 分项缓存清理、日志目录、JVM / Plugin / libmpv 运行诊断与更新通道设置。 |

配置兼容覆盖 CMS XML / JSON、Type4、JS Spider、Drpy / Drpy2、XYQ、XBPQ，以及可选 JVM Spider / Plugin Host。**协议支持不等于每个来源都能播放**，实际结果取决于来源响应、执行环境和媒体兼容性；不承诺依赖 Android 环境的 JAR 完全兼容。

早期兼容性基线见 [V1.4.7 的 V2 影视仓兼容状态](docs/compatibility-v2-status.md)。

## 使用前需要知道

### 安全与更新

- JS Spider、JAR Spider 与 Plugin 不进入 Renderer；渲染界面保持 `contextIsolation`、Sandbox 与 WebSecurity 隔离。
- 外部可执行来源默认不自动获得运行授权；代码或配置变化后应重新审核。进程隔离不能代替对来源代码的审核。
- 更新检查只匿名查询本仓库的 GitHub Releases，无需 GitHub 账号或令牌，不使用第三方配置提供的软件更新地址。
- 发现更新后打开发行页面，当前不提供静默下载安装；检查失败不会伪报“已是最新”，同版本号重新打包不会被识别为更高版本。
- 安全问题请按 [SECURITY.md](SECURITY.md) 报告，不要在公开 Issue 中提交凭据、私人来源地址、诊断包或可利用细节。

### 内容与责任

本软件是空壳播放器，只提供配置导入、解析、直播、节目表和播放能力，不内置第三方影视源。请仅导入本人自有或已获授权的配置与内容，并自行承担合法合规责任。

开发者不提供、推荐、背书或担保任何第三方来源，其可用性、内容和使用条件由来源提供者决定。软件按**“原样”**提供，不提供任何明示或暗示担保；兼容性与测试通过情况不构成内容或服务保证。

## V1.8.1 完整更新内容

### 一、全模块四季 UI 焕新与交互体验升级
- **春夏秋冬四套完整主题底图**：补齐春山新雨与秋庭鎏金侧栏左下角及页头艺术氛围底图，优化导航柔边遮罩与磨砂底色可读性。
- **全 10 大桌面模块精致重构**：
  - **来源管理与设置诊断**：精简页头层级、新增 4 列 KPI 概览与一行式快捷导入条、瘦身 6 列来源表与弹出菜单、按需滑出审计抽屉；设置页改顶部 6 胶囊锚点导航，优化 Android 伴侣与 Java 黄金双卡及运行环境版本抽屉。
  - **首页 / 点播 / 直播 / 播放器**：首页采用四季意境页头与续播横幅 + 5 列直达选集收藏墙；点播页收敛为两行顶控 + 按需滑出详情抽屉，无详情时 6 列全宽海报墙；直播页恢复顶栏与断流自动换线开关、5 列单行不折行测速表；播放器合并一体化双行播控底座与双 Tab 队列/轨控侧栏。
  - **音乐 / 聚合搜索 / 收藏 / 历史**：音乐页消除双层标签冲突并新增无损音质徽标与浮岛 Dock；聚合搜索区分最近搜索与热门建议并按需滑出详情抽屉；收藏与历史移除冗余空栏改规范时间线表与轻量操作菜单。
- **Android 伴侣端「秋庭鎏金」单主题与新图标**：零第三方依赖纯原生重构伴侣主界面，新增状态遥测格、Wi-Fi/ADB 就地复制、重置令牌二次确认弹窗与悬浮窗权限引导，换装「宣纸鎏金羽翼」全密度 App 图标。

### 二、Android 伴侣协同、4K 海报与分页能力修复
- **伴侣远程配置中心与扫码登录**：支持桌面端弹窗直接操作伴侣端爬虫配置菜单、表单与二维码展示，扫码登录完成后自动轮询刷新状态；新增本地配置中心安全弹窗。
- **接口原序保留与伴侣全源聚合搜索**：保留导入配置的原始子源排序（无排序时智能排序），修正伴侣模式下 `T3_JAR` 子源兼容检查与多源并发聚合搜索。
- **4K 海报防盗链与自适应铺满修复**：升级 Rust 原生 `fnd-image` 协议支持解析 TVBox `@Headers` / `@Referer` / `@User-Agent` / `@Cookie` 后缀、中转图床自动解包回退与 Referer 自适应重试；统一修复海报 `object-fit: cover` 自适应铺满。
- **点播分类「加载更多」与分页修复**：修复未返回 `pagecount` 或返回极大占位总页数的爬虫被锁死在首页的问题，恢复并增强列表底部「加载更多资源（追加下一页）」与「上一页 / 下一页」双模式翻页。

[查看 V1.8.1 发行说明](https://github.com/cwe88108/free-new-desk-public/releases/tag/v1.8.1) · [查看 V1.8.0 发行说明](https://github.com/cwe88108/free-new-desk-public/releases/tag/v1.8.0) · [查看历史版本](https://github.com/cwe88108/free-new-desk-public/releases)

## 开发与构建

需要 Windows x64、Node.js >=24.18.1、Rust 1.80+（Tauri 2 构建）、JDK 17、CMake 与 Visual Studio C++ Build Tools。使用源码前请先阅读下方许可说明。

```powershell
npm ci
npm run verify
# 构建 Tauri 2 轻量安装版（Route A）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-tauri-route-a.ps1
# 或构建传统 Electron 发行版
npm run package:win
```

构建产物位于 `dist/releases`。更多步骤见 [开发说明](docs/README-dev.md)（其中部分版本介绍为历史内容）。发行源码快照对应安装包的构建输入。构建清单与校验文件见 [V1.8.1 Release](https://github.com/cwe88108/free-new-desk-public/releases/tag/v1.8.1)。

## 第三方与许可

感谢 TVBox / FongMi / 猫影视的接口与配置格式生态，以及 Tauri、Rust、WebView2、Electron、libmpv、Vue、TypeScript、Vite 等组件与工具。第三方组件、各自许可证及 libmpv 构建来源见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。致谢不表示推荐或担保任何第三方影视源。

**本项目为源码可见（source-available）项目，并非采用开放源代码许可证的项目。** 根据 [LICENSE](LICENSE)，公开源码不授予一般性的再分发、修改、再许可或商业使用授权；这些用途需要版权所有者的明确许可。第三方组件遵循各自许可证。

## 反馈

遇到问题或有功能建议，请到 [Issues](https://github.com/cwe88108/free-new-desk-public/issues)，说明软件版本、系统版本和复现步骤，提交前移除个人来源地址与敏感信息。

如果 Free New Desk 对你有用，欢迎点个 Star，方便以后再找到它。
