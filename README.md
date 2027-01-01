<div align="center">
  <img src="assets/lumen-bar.png" width="96" height="96" alt="LumenBar Icon" />
  <h1>LumenBar</h1>
  <p><strong>极简高颜值的 Windows 11 任务栏光学音频频谱与媒体控制条</strong></p>
  <p>
    <img src="https://img.shields.io/badge/OS-Windows%2011-0078D4?style=flat-square&logo=windows11&logoColor=white" alt="Windows 11" />
    <img src="https://img.shields.io/badge/Rust-2021-DEA584?style=flat-square&logo=rust&logoColor=white" alt="Rust" />
    <img src="https://img.shields.io/badge/Render-Direct2D%20%2B%20DComp-6C5CE7?style=flat-square" alt="Direct2D + DirectComposition" />
    <a href="https://github.com/kong-shou/lumen-bar/releases"><img src="https://img.shields.io/github/v/release/kong-shou/lumen-bar?style=flat-square&color=FF6B9D" alt="Latest Release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-green?style=flat-square" alt="MIT License" /></a>
  </p>
  <p>简体中文 · <a href="README.en.md">English</a></p>
</div>

<!-- 预览截图 / 演示动图占位：上传截图至仓库（如 docs/preview.gif）后取消下行注释即可展示
![LumenBar Preview](docs/preview.gif)
-->

LumenBar 是一款使用纯 **Rust** 与 **Win32 / Direct3D11 / Direct2D1 / DirectComposition** 编写的轻量级桌面工具。它原生停靠在 Windows 11 任务栏空白区域，将系统实时音频频谱、光学流光边框进度、自定义背景图、多音源音量控制、SMTC 媒体控制与逐字双语滚动歌词优雅融入任务栏。

---

## 核心特性

- **原生任务栏光学融合（居中 / 居左 / 多显示器）**
  - 自动探测 Windows 11 居中或靠左对齐任务栏的可用空白区域，支持 **自动 / 左侧 / 右侧** 停靠模式与 **多显示器屏幕切换**（`Shell_TrayWnd` + `Shell_SecondaryTrayWnd`）。
  - 自动跟随系统任务栏深浅色与 DPI 缩放，全屏视频/游戏场景自动避让。
- **3 种布局模式与平滑形变动画**
  - **标准平铺 (`Standard`)**：专辑封面、歌曲信息、频谱、快捷控制与音源入口完整展开。
  - **光学主角 (`OpticalFocus`)**：平时聚焦于专辑封面与光学频谱主舞台，悬停或切歌时丝滑展开媒体控制区。
  - **极简紧凑 (`Compact`)**：最小宽度常驻任务栏，支持在行内歌词模式下自动复用歌名区域显示歌词。
- **9 种光学频谱、细节开关与流光边框进度**
  - 频谱样式：**棱镜光柱**、**极光双波**、**光子丝弦**、**星尘光阵**、**液态玻璃**、**星轨脉冲**、**流光丝带**、**星河粒子**、**谐振脉冲**，并配以左右双侧平滑羽化渐变融合。
  - 细节控制：支持频谱 **灵敏度调节 (`0.50x ~ 1.80x`)** 与 **镜面倒影** 开关，外框、光晕与封面随重低音脉动（支持右键切换 **窗口闪动** 开关）。
  - **v3「孤峰山脉」频谱算法（Linear / Power / Punch）**：右键菜单「微调 & 系统」可实时切换 **Linear（线性山脉 · 固定默认 EQ）**、**Power（幂次孤峰 · 默认）** 与 **Punch（瞬态爆发）**；共享全曲 P90 参考 + +7 dB 低频托举 + Floor/Gamma 扩张让弱音贴地、真正的强峰孤立突出，密集母带不再顶满。
  - **光学边框进度条**：曲目播放进度直接以高光流光轮廓沿主条圆角边框顺时针行进。
- **自定义背景图与自适应遮罩**
  - 内置经过全景裁剪适配的示例背景，也可在右键菜单切换关闭或挑选任意本地图片（PNG/JPG/BMP/WebP）并调节背景浓度（`20% ~ 95%`）。
- **实时多音源抽屉 & 音频设备热切换无感重连**
  - 通过 WASAPI Loopback 计算 48 频段实时频谱，自动监测默认音频输出设备变更（插拔耳机、蓝牙音箱、显示器音频）并在后台瞬时重连。
  - 支持单应用滚轮调音与点击静音，悬停抽屉时锁定顺序防抖动。
- **多源歌词 + 逐字卡拉 OK 扫光**
  - 支持 **网易云音乐**（本地队列 + YRC 逐字 + LRC）、**酷狗音乐**（本地 `.krc` 解密解析 + 元数据/时长补全），以及其他未专门适配播放器自动走 **网易云 / 酷狗 / LrcApi / LRCLIB** 通用网络 API 下载歌词。
  - 逐字卡拉 OK 扫光高亮显示，支持行内/上方悬浮/关闭切换、中文字幕翻译开关、`-0.5s/+0.5s` 时间轴校准，以及右键一键 **重载 / 换源** 切换候选歌词。
- **中 / 英双语界面 & 轻量更新检查**
  - 自动识别系统界面语言并支持菜单内手动切换（自动 / 简体中文 / English）。
  - 纯 Direct2D 实体不透明右键控制面板，内置 GitHub Releases 轻量检查更新入口，零 WebView / 第三方前端框架依赖，发布版单文件约 `2 MB`。

---

## 快速开始

### 方式一：直接下载发布版（推荐）

1. 前往仓库的 [Releases](https://github.com/kong-shou/lumen-bar/releases) 页面：
   - **安装版（推荐）**：下载 `LumenBar-Setup-*-x64.exe` 并运行。默认用户级安装无需管理员弹窗，自动保留 `%APPDATA%\LumenBar` 下的配置与歌词缓存，并将旧版便携/构建路径的开机自启无缝迁移至新安装目录。
   - **绿色便携版**：下载 `lumen-bar-windows-x64.zip` 解压后直接双击运行 `lumen-bar.exe`。
2. 右键任务栏上的 LumenBar 或系统托盘图标打开光学控制面板，随时调节模式、频谱、背景、歌词、停靠屏幕、语言及开机自启。

### 方式二：从源码编译

**环境要求：**
- Windows 10 / Windows 11（推荐 Windows 11）
- [Rust 工具链](https://rustup.rs/)（MSVC 工具链）
- Visual Studio Build Tools（包含 Windows 10/11 SDK 与 `rc.exe`，用于编译内嵌图标资源）

```powershell
git clone https://github.com/kong-shou/lumen-bar.git
cd lumen-bar

# 运行单元测试
cargo test --locked

# 构建 Release 单文件
cargo build --release --locked

# 启动桌面自检（渲染若干帧后自动退出）
.\target\release\lumen-bar.exe --smoke-test

# 构建 Windows 安装程序（需本机安装 Inno Setup 6，产物输出至 dist/）
.\scripts\build-installer.ps1
```

---

## 交互与操作指南

| 区域 / 手势 | 操作 | 效果 |
| --- | --- | --- |
| 专辑封面 / 模式按钮 | 左键点击 | 循环切换布局模式（标准平铺 → 光学主角 → 极简紧凑） |
| 频谱开关按钮（三柱图标） | 左键点击 | 开启 / 关闭频谱视觉显示（关闭时图标带斜杠） |
| 频谱区域 | 左键点击 / 滚轮 | 切换 9 种光学频谱样式（频谱开启时有效） |
| 播放控制按钮 | 左键点击 | 上一曲 / 播放暂停 / 下一曲（SMTC） |
| 播放信息板块（封面 / 歌名 / 控制区） | 鼠标滚轮 | 切换当前显示的活跃媒体应用（如网易云 / 酷狗 / Chrome 等） |
| 抽屉开关 / 托盘图标 | 左键点击 | 展开 / 收起任务栏内多音源抽屉 |
| 音源胶囊 | 左键点击 / 左键滑动 / 滚轮 / `Ctrl` + 滚轮 | 静音切换 / 直接拖动滑块调节音量 / 滚轮微调（±5%） / 按住 `Ctrl` 纵向翻页查看更多音源 |
| 配色圆点 | 左键点击 | 切换动态取色 / 预设光学主题 |
| 主条 / 托盘图标 | 右键点击 | 打开 / 关闭实体光学控制面板（样式/细节、歌词/换源、自定义背景、屏幕/停靠/语言、检查更新、自启等） |
| 主条任意位置 | `Alt` + 左键拖动 | 在任务栏空白区域微调水平停靠位置 |

---

## 配置与数据位置

- **配置文件**：`%APPDATA%\LumenBar\config.json`
- **歌词缓存**：`%APPDATA%\LumenBar\lyrics_cache\`
- **开机自启项**（仅在手动开启时写入）：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\LumenBar`

---

## 更新日志

详见 [CHANGELOG.md](CHANGELOG.md)。

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
