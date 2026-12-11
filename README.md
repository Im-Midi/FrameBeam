<div align="center">

<img src="docs/logo.png" width="112" alt="帧光播放器 FrameBeam Logo" />

# 帧光播放器 (FrameBeam)

**不到 1 MB 的纯 Rust 原生 Windows 全能媒体播放器 · 毫秒级冷启动 · KMPlayer 级专业操控 × 暂停即教学标注**

[![License: MIT](https://img.shields.io/badge/License-MIT-E84A92.svg)](./LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20(x64)-FF905C.svg)](#快速下载与安装)
[![Language](https://img.shields.io/badge/Pure%20Rust-Win32%20%2B%20GDI%2B%20%2B%20WASAPI-7B68EE.svg)](#从源码构建)
[![Binary Size](https://img.shields.io/badge/Single%20Binary-756.5%20KB-187E56.svg)](#为什么做帧光播放器)
[![English](https://img.shields.io/badge/Docs-English-2B2A28.svg)](./README.en.md)

[立即下载安装版 `FrameBeamSetup.exe` (推荐)](https://github.com/Im-Midi/FrameBeam/releases/latest) · [下载绿色便携单文件 `FrameBeam-Portable.exe`](https://github.com/Im-Midi/FrameBeam/releases/latest) · [English Manual](./README.en.md)

</div>

<p align="center">
  <img src="docs/hero-banner.png" alt="帧光播放器 FrameBeam Banner" width="100%" />
</p>

---

## ✨ 为什么做帧光播放器？

现代桌面视频播放器往往走向两个极端：要么套壳 Electron / WebView 动辄占用两三百 MB、打开要等好几秒；要么塞满侧边栏广告、诱导捆绑与后台驻留进程。而在做课程录屏、审片批注、写技术文档或剪辑复盘时，人们不得不反复执行 **“暂停视频 → 切截图软件 → 框选标注 → 贴图保存”** 的割裂流程。

**帧光播放器 (FrameBeam)** 采用 **纯 Rust + 原生 Win32 / GDI+ / Media Foundation / WASAPI** 编写：
- **零 Electron、零 WebView、零外部 DLL 捆绑、零广告、零管理员 UAC 弹窗**；
- 主程序单文件仅 **756.5 KB**，自包含单文件极光珠光安装程序仅 **954.5 KB**；
- 冷启动 `< 15 ms`，双击视频即刻硬解起播，并把 **KMPlayer 级专业播控** 与 **12 工具暂停即教学标注** 无缝融为一体。

---

## 🖼️ 界面预览

| 播放界面 · 媒体技术信息 OSD (`Tab`) & 播放列表抽屉 (`F3`) | 暂停即教学标注 (`Space` → `B`) · 12 种矢量/像素工具 |
| :---: | :---: |
| <img src="docs/player-osd-playlist.png" alt="帧光播放器主界面与OSD" /> | <img src="docs/player-annotating.png" alt="暂停即教学标注模式" /> |

| 一键渐变海报导出 (`Ctrl+S` / `Ctrl+C`) | 极光珠光安装向导 & 默认播放器自由选择 |
| :---: | :---: |
| <img src="docs/player-exported.png" alt="渐变海报标注导出效果" /> | <img src="docs/setup-choice.png" alt="安装程序默认播放器选择弹窗" /> |

---

## 🎯 核心亮点

- **⚡ 极致体积与毫秒级冷启动**
  - 纯 Rust 静态链接原生 Win32 API，单文件主程序 `756.5 KB`，无需安装运行库即可独立运行，冷启动 `< 15 ms`。
- **🎬 双引擎全格式通吃（45+ 音视频格式）**
  - **Tier 1（原生 GPU 硬件直解）**：直接调用 Windows Media Foundation (`IMFSourceReader`) 硬件管线，丝滑解码 `MP4 / M4V / MOV / WMV / AVI / MKV / MP3 / AAC / FLAC / WAV` 等主流格式，拖动进度条实时响应、CPU 占用极低。
  - **Tier 2（零转码全格式直通兜底）**：自动探测系统 PATH、WinGet 目录或同目录下的 `ffmpeg` / `ffprobe`，通过纯内存原始 `BGRA + 48kHz Float` 管道实时解码 `FLV / RMVB / RM / TS / M2TS / VOB / WebM / OGV / 3GP / DivX / Opus / APE / DSD` 等冷门与老旧封装，无需等待转码。
- **🎛️ 媲美 KMPlayer 64X 的专业播控体验**
  - **画面操控**：窗口尺寸一键预设（`1`–`5`）、宽高比循环切换（`F9`）、90° 旋转（`Ctrl+R`）、水平/垂直镜像（`Ctrl+H` / `Ctrl+V`）、画面无级缩放与平移（`+` / `-` / `Alt+方向键` / `0`）。
  - **实时色彩均衡**：亮度（`Q/W`）、对比度（`A/S`）、饱和度（`Z/X`）、一键复位（`E`）。
  - **WASAPI 音频引擎**：支持 **0% – 300% 软限幅过载放大**（大声量防破音）、声道切换（立体声 / 左 / 右 / 单声道）、预设均衡器（原声 / 教学人声增强 / 低音增强）、多音轨切换与音画同步微调。
  - **智能字幕引擎**：支持 `SRT / VTT / ASS / SSA / LRC`，自动识别 **UTF-8 / UTF-16 / GBK (CP936)** 编码不乱码；支持 MKV/MP4 内封字幕自动提取、时间轴偏移（`[` / `]`）与字号缩放（`Alt+F1 / F2`）。
  - **高效播控工具**：`Tab` 实时技术信息 OSD、`F3` 自然排序播放列表抽屉、`F5/F6/F7` A-B 区间复读、`P` 章节书签、自动断点续播、`Ctrl+U` 网络流 URL 播放、完整原生 Win32 右键菜单。
- **✏️ 暂停即教学标注（12 工具白板 + 海报级导出）**
  - 播放中按 `Space` 暂停，再按 `B` 或点击工具栏画笔按钮，即刻在当前视频帧上直接批注：
  - **12 种专业工具**：自由画笔、荧光笔、矢量箭头、直线、矩形、**1:1 正正方形**、**正圆 / Shift 椭圆**、中文 IME 文字气泡、**真实像素采样马赛克**、步骤序号 `①②③`、聚焦聚光灯（压暗其余区域）、八手柄自由裁剪。
  - **海报级美化导出**：内置 **9 套渐变底图 + 7 层柔和阴影 + 自定义水印 + 撤销/重做/清空**，一键复制高清图到 Windows 剪贴板（`Ctrl+C`）或保存无损 PNG（`Ctrl+S`）。
- **✨ 极光珠光单文件安装程序 & 干净的系统关联**
  - 自包含单文件 `FrameBeamSetup.exe`（`954.5 KB`，内嵌 LZMS 高压缩主程序载荷），安装前明确弹出双卡片询问是否设为系统默认音视频播放器（仅写入当前用户 `HKCU` 注册 38+ 常见格式，全程无需管理员权限），支持系统「应用和功能」一键完整卸载不留残留。

---

## 📊 与 KMPlayer 64X 核心能力对照

| 能力维度 | KMPlayer 64X | 帧光播放器 (FrameBeam v1.0) |
| --- | --- | --- |
| 安装包体积 | ~50–80 MB | **`954.5 KB`（主程序单文件 `756.5 KB`）** |
| 冷启动速度 | 1–2 秒 | **`< 15 ms` 原生 Win32 秒开** |
| 广告与捆绑 | 含侧边栏广告 / 推荐 | **100% MIT 开源，零广告零捆绑零 UAC** |
| 45+ 音视频格式 | 内置解码器 | **GPU Media Foundation + FFmpeg 零转码直通双引擎** |
| 画面操控（旋转 / 镜像 / 缩放 / 调色） | 支持 | **全支持（快捷键兼容 KMPlayer 习惯）** |
| 音量放大与声道 / EQ | 最高 200%+ | **0% – 300% 软限幅增益 + 人声 / 低音 EQ + 多音轨** |
| 字幕编码与同步 | 支持 | **SRT/VTT/ASS/SSA/LRC + GBK/UTF 自动识别 + 内封提取** |
| A-B 复读 / 书签 / 列表 / OSD | 支持 | **全支持（`F5-F7` / `P` / `F3` / `Tab`）** |
| **暂停教学标注与渐变海报导出** | 无 | **原生内置 12 工具 + 真实马赛克 + 9 套渐变底图导出** |

---

## ⌨️ 常用快捷键一览

| 快捷键 | 功能 | 快捷键 | 功能 |
| --- | --- | --- | --- |
| `Space` | 播放 / 暂停 | `←` / `→` | 后退 / 前进 5 秒（`Shift` 为 30 秒） |
| `F` / `D` | 逐帧前进 / 逐帧后退 | `C` / `X` / `Z` | 加速 / 减速 / 恢复 1.0× 倍速 |
| `↑` / `↓` | 音量 ±5%（最高 **300%**） | `M` | 静音切换 |
| `Enter` / `Alt+Enter` | 全屏切换 | `1` – `5` | 50% / 100% / 150% / 200% / 适应屏幕 |
| `F9` | 循环切换宽高比 | `Ctrl+R` / `Ctrl+H` / `Ctrl+V` | 旋转 90° / 水平镜像 / 垂直翻转 |
| `+` / `-` / `0` | 画面放大 / 缩小 / 复位 | `Q/W` `A/S` `Z/X` `E` | 亮度 / 对比度 / 饱和度 / 色彩复位 |
| `Tab` | 切换媒体技术信息 OSD | `F3` | 打开 / 关闭播放列表抽屉 |
| `F5` / `F6` / `F7` | A-B 复读起点 / 终点 / 取消 | `P` / `PageUp` / `PageDown` | 书签 / 上一集 / 下一集 |
| `[` / `]` | 字幕提前 / 延后 0.2s | `Alt+F1` / `Alt+F2` | 字幕缩小 / 放大 |
| `B` | **暂停进入 / 退出教学标注** | `Ctrl+C` / `Ctrl+S` | 复制标注图到剪贴板 / 保存无损 PNG |
| `Ctrl+O` / `Ctrl+U` | 打开本地文件 / 打开网络 URL | `Ctrl+Z` / `Ctrl+Y` | 标注撤销 / 重做 |

---

## 🚀 快速下载与安装

前往 [GitHub Releases 最新版本](https://github.com/Im-Midi/FrameBeam/releases/latest) 获取预编译二进制（Windows 10 / 11 x64）：

1. **安装版（推荐）**：下载运行 `FrameBeamSetup.exe`（`954.5 KB`），可按需选择「设为系统默认音视频播放器并安装」或「仅安装」。
2. **绿色便携版**：下载单文件 `FrameBeam-Portable.exe`（`756.5 KB`），拖入任意音视频即可秒开；右键菜单内亦可随时开启或取消系统默认播放器关联。

### 💻 命令行参数

```text
帧光播放器.exe [媒体文件路径] [--start <秒数>]
帧光播放器.exe --register-default      # 注册当前用户 38+ 格式为默认播放器
帧光播放器.exe --unregister-default    # 移除当前用户文件关联
帧光播放器.exe --smoke                 # 输出自检状态并退出
```

---

## 🛠️ 从源码构建

前置环境：Windows 10 / 11 (x64) + Rust `1.74+` (`x86_64-pc-windows-msvc`) + Visual Studio Build Tools / Windows SDK。

```powershell
git clone https://github.com/Im-Midi/FrameBeam.git
cd FrameBeam

# 一键执行单元测试并编译单文件主程序 + 自包含单文件安装程序
.\build-release.ps1
```

构建完成后将在项目根目录生成 `帧光播放器.exe` 与 `帧光播放器安装程序.exe`。

---

## 📄 开源许可

本项目采用 [MIT License](./LICENSE) 彻底开源，欢迎 Star、提 Issue、提交 PR 或基于本项目自由二次开发。
