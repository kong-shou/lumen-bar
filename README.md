<div align="center">
  <img src="assets/lumen-bar.png" width="96" height="96" alt="LumenBar Icon" />
  <h1>LumenBar</h1>
  <p><strong>极简高颜值的 Windows 11 任务栏光学音频频谱与媒体控制条</strong></p>
  <p>
    <img src="https://img.shields.io/badge/OS-Windows%2011-0078D4?style=flat-square&logo=windows11&logoColor=white" alt="Windows 11" />
    <img src="https://img.shields.io/badge/Rust-2021-DEA584?style=flat-square&logo=rust&logoColor=white" alt="Rust" />
    <img src="https://img.shields.io/badge/Render-Direct2D%20%2B%20DComp-6C5CE7?style=flat-square" alt="Direct2D + DirectComposition" />
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-green?style=flat-square" alt="MIT License" /></a>
  </p>
  <p>简体中文 · <a href="README.en.md">English</a></p>
</div>

<!-- 预览截图 / 演示动图占位：上传截图至仓库（如 docs/preview.gif）后取消下行注释即可展示
![LumenBar Preview](docs/preview.gif)
-->

LumenBar 是一款使用纯 **Rust** 与 **Win32 / Direct3D11 / Direct2D1 / DirectComposition** 编写的轻量级桌面工具。它原生停靠在 Windows 11 任务栏左侧空白区域，将系统实时音频频谱、多音源音量控制、SMTC 媒体控制与网易云音乐双语滚动歌词融入任务栏。

---

## 核心特性

- **原生任务栏光学融合**
  - 自动探测 Windows 11 任务栏（`Shell_TrayWnd`）左侧可用空白区域与 DPI 缩放，严格贴合任务栏高度平铺展示。
  - 自动跟随系统任务栏深浅色，全屏视频/游戏场景自动避让。
- **3 种布局模式与平滑形变动画**
  - **标准平铺 (`Standard`)**：专辑封面、歌曲信息、频谱、快捷控制与音源入口完整展开。
  - **光学主角 (`OpticalFocus`)**：平时聚焦于专辑封面与光学频谱主舞台，悬停或切歌时丝滑展开媒体控制区。
  - **极简紧凑 (`Compact`)**：最小宽度常驻任务栏，支持在行内歌词模式下自动复用歌名区域显示歌词。
- **4 种光学频谱与 4 套配色主题**
  - 频谱样式：**棱镜光柱**、**极光双生波**、**光子丝弦**、**星尘光阵**。
  - 配色主题：**封面动态取色**（自动提取专辑封面主色调）、**星夜流金**、**极光棱镜**、**琥珀暖光**。
  - 外框与光晕随低频节拍实时脉动。
- **实时多音源抽屉（WASAPI + Session 管理）**
  - 通过 WASAPI Loopback 计算 48 频段实时频谱，并读取系统各发声进程会话。
  - 采用状态分级 + 滞后保护 + 鼠标悬停锁定顺序，防止多个音源胶囊在活跃度变化时来回跳动。
  - 支持滚轮单应用调音与点击快速静音。
- **网易云音乐双语单行滚动歌词**
  - 自动关联 WinRT SMTC 播放信息，结合网易云本地播放队列（`playingList`）精准匹配曲目并缓存歌词。
  - 支持 **任务栏内歌词**、**上方悬浮歌词**（鼠标穿透）、**不显示** 三种模式切换。
  - 原文与中文翻译合并为单行高亮滚动展示，带平滑弹出与淡出动画，支持在右键菜单快速微调时间轴偏移（`-0.5s` / `0.0s` / `+0.5s`）。
- **纯 Direct2D 光学控制面板**
  - 自定义无透明实体光学右键菜单，零第三方前端框架依赖，发布版单文件体积约 `1.8 MB`。

---

## 快速开始

### 方式一：直接下载发布版（推荐）

1. 前往仓库的 [Releases](../../releases) 页面，下载最新的 `lumen-bar-windows-x64.zip`。
2. 解压到任意目录后，直接双击运行 `lumen-bar.exe`。
3. 如需开机自启，右键任务栏上的 LumenBar 或托盘图标，在弹出菜单中开启 **「开机自动启动」** 即可。

### 方式二：从源码编译

**环境要求：**
- Windows 10 / Windows 11（推荐 Windows 11，针对居中/左侧任务栏空白区域优化）
- [Rust 工具链](https://rustup.rs/)（MSVC 工具链）
- Visual Studio Build Tools（包含 Windows 10/11 SDK 与 `rc.exe`，用于编译内嵌图标资源）

```powershell
git clone https://github.com/<your-username>/lumen-bar.git
cd lumen-bar

# 运行单元测试
cargo test --locked

# 构建 Release 单文件
cargo build --release --locked

# 启动桌面自检（渲染若干帧后自动退出）
.\target\release\lumen-bar.exe --smoke-test
```

---

## 交互与操作指南

| 区域 / 手势 | 操作 | 效果 |
| --- | --- | --- |
| 专辑封面 / 模式按钮 | 左键点击 | 循环切换布局模式（标准平铺 → 光学主角 → 极简紧凑） |
| 频谱区域 / 样式按钮 | 左键点击 / 滚轮 | 切换 4 种光学频谱样式 |
| 播放控制按钮 | 左键点击 | 上一曲 / 播放暂停 / 下一曲（SMTC） |
| 抽屉开关 / 托盘图标 | 左键点击 | 展开 / 收起任务栏内多音源抽屉 |
| 音源胶囊 | 左键点击 | 静音 / 取消静音对应进程音频 |
| 音源胶囊 | 鼠标滚轮 | 调节对应进程音量（±5%） |
| 配色圆点 | 左键点击 | 切换动态取色 / 预设光学主题 |
| 主条 / 托盘图标 | 右键点击 | 打开 / 关闭自定义光学控制面板（歌词模式、翻译开关、时间轴偏移、自启等） |
| 主条任意位置 | `Alt` + 左键拖动 | 在任务栏空白区域微调水平停靠位置 |

---

## 配置与数据位置

LumenBar 不会修改系统文件，所有个人配置与本地缓存均保存在用户目录下：

- **配置文件**：`%APPDATA%\LumenBar\config.json`（保存布局、频谱样式、配色、歌词模式、时间轴偏移、水平偏移等）
- **歌词缓存**：`%APPDATA%\LumenBar\lyrics_cache\`
- **开机自启项**（仅在手动开启时写入）：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\LumenBar`

---

## 更新日志

详见 [CHANGELOG.md](CHANGELOG.md)。

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
