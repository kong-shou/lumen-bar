# LumenBar · 介绍页

LumenBar 的落地页，纯静态、零构建、可离线打开。

```
site/
├── index.html      # 页面（所有文案与结构）
├── style.css       # 设计语言：暗底 + 金→紫→蓝极光渐变 + 玻璃光条
├── main.js         # 48 频段模拟频谱、6 种光学样式、控制面板、音源抽屉
└── vendor/         # GSAP 3.12.5 + ScrollTrigger（本地固定版本，不依赖 CDN）
```

## 预览

直接双击 `index.html`，或在该目录起一个静态服务：

```powershell
cd site
python -m http.server 8080
# 打开 http://localhost:8080
```

## 发布到 GitHub Pages

1. 把 `site/` 提交进仓库（例如 `docs/` 或 `site/`）。
2. Settings → Pages → Source 选 `Deploy from a branch`，目录选 `/site`（或 `/docs`）。
3. 保存后等一分钟，页面会出现在 `https://<用户名>.github.io/lumen-bar/`。

下载按钮指向 GitHub Releases 的 latest：

- `https://github.com/kong-shou/lumen-bar/releases/latest/download/lumen-bar-windows-x64.zip`
- `https://github.com/kong-shou/lumen-bar/releases/latest/download/lumen-bar-windows-x64.zip.sha256`

## 交互

| 位置 | 动作 | 效果 |
| --- | --- | --- |
| 首屏光条 | 右键 / 点 ↑ | 从光条上方展开光学控制面板，带指向箭头与遮罩 |
| 首屏光条 | 点频谱 / 滚轮 | 切换 6 种光谱样式 |
| 首屏光条 | 点封面 / 播放键 | 切歌条目、播放暂停状态 |
| 01 形态 | 悬停任意一行 | 首屏光条同步切到该宽度（456 / 236 / 156） |
| 02 光谱 | 点任意卡片 | 上方放映台与首屏光条一起换样式 |
| 03 歌词 | 行内 / 悬浮 / 关闭 | 切换扫光歌词的落点 |
| 04 音源 | 拖动胶囊 / 滚轮 / 点喇叭 | 调音量、静音（右侧演示是真交互） |

## 无障碍与降级

- `prefers-reduced-motion: reduce`：关闭滚动动效与逐帧绘制，只留静态画面。
- 地址后加 `?static=1`：跳过所有动画与固定舞台，适合截图、打印或做视觉比对。
