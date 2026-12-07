# SnapTrans · 秒译 — 产品需求与技术架构设计（v0.1）

## 1. 产品定位
**SnapTrans（秒译）** 是一款面向 **Windows 桌面端** 的轻量级、低延迟即时翻译工具。核心理念是“**不打断当前工作流，秒级完成识别与翻译**”，通过全局快捷键、系统托盘常驻、截图 OCR、划词翻译与自定义大模型接入，满足阅读外文文档、看视频/图片生肉、写代码查报错等高频场景。

---

## 2. 核心功能规划（MVP 范围）

### 2.1 系统托盘与全局快捷键
- **系统托盘常驻**：开机自启（可选）、左键打开悬浮翻译窗、右键菜单（截图翻译、设置、暂停监听、退出）。
- **全局快捷键**：支持自定义组合键（默认 `Alt + Q` 截图翻译、`Alt + D` 划词翻译、`Alt + Space` 呼出悬浮输入窗）。

### 2.2 截图 OCR 翻译
- **全屏/多显示器遮罩**：支持多屏与高 DPI（125%/150%/200%）缩放适配。
- **框选交互**：鼠标拖拽框选区域，支持选区尺寸提示、右键/ESC 取消。
- **OCR 识别**：
  - 默认内置 **Windows 原生 OCR（`Windows.Media.Ocr`）**，离线免费、零模型体积、秒级响应。
  - 后续可扩展 RapidOCR / PaddleOCR (ONNX) 及多模态视觉大模型直译。
- **结果展示**：识别后自动触发翻译，在悬浮结果窗中流式展示。

### 2.3 划词 / 剪贴板快速翻译
- **快捷键划词**：按下划词快捷键时，自动模拟 `Ctrl + C`（并保护/恢复用户原剪贴板内容）获取当前选中文本并翻译。
- **剪贴板监听（可选开关）**：开启后，复制文本即自动弹出翻译结果。

### 2.4 轻量悬浮结果窗
- **交互设计**：无边框圆角 Fluent 卡片、支持拖拽、点击图钉**置顶（Pin）**、失焦自动隐藏（未置顶时）、`ESC` 快速关闭。
- **结果操作**：原文/译文对照显示、一键复制译文、流式输出（针对 LLM）、快速切换目标语言与翻译引擎。

### 2.5 多翻译引擎与自定义大模型接入
- **统一 Provider 抽象**：支持同时配置多个引擎并快速切换。
- **内置/兼容引擎**：
  - **OpenAI 兼容接口**：支持填入 `Base URL`、`API Key`、`Model Name`（覆盖 OpenAI、DeepSeek、Moonshot、通义千问、Ollama 本地模型等），支持 **SSE 流式输出** 与 **自定义翻译 Prompt**。
  - **传统翻译 API**：DeepL 等低延迟引擎。
- **本地安全存储**：所有配置与 API Key 仅存储在本地。

---

## 3. 已确认技术栈

| 层级 | 技术选型 |
| :--- | :--- |
| **桌面框架** | Tauri 2 |
| **系统底层** | Rust (`windows` crate 调用 Win32 / WinRT API) |
| **前端界面** | React 19 + TypeScript + Tailwind CSS v4 + Lucide Icons |
| **状态与存储** | Zustand + 本地 JSON 配置（`config.json`） |
| **网络与流式** | Rust `reqwest` + Tauri Event SSE 流式推送 |

---

## 4. 目录结构

```text
SnapTrans/
├── assets/                 # 品牌图标资产 (icon.png, icon.svg)
├── docs/                   # 产品与架构文档 (PRD.md)
├── public/                 # 前端静态资源
├── src/                    # React + TypeScript 前端
│   ├── components/         # 悬浮窗、设置面板、截图遮罩组件
│   ├── services/           # Tauri invoke 封装与浏览器降级模拟
│   ├── store/              # Zustand 全局状态管理
│   └── types/              # TypeScript 类型定义
└── src-tauri/              # Rust + Tauri 2 后端
    ├── icons/              # Windows .ico 及多尺寸 PNG 图标
    └── src/
        ├── capture/        # 截屏 & 模拟 Ctrl+C 划词（Windows 原生实现）
        ├── commands/       # Tauri Commands（翻译/OCR/配置/窗口）
        ├── ocr/            # Windows.Media.Ocr 原生离线 OCR
        ├── providers/      # OpenAI 兼容流式 Provider & DeepL Provider
        ├── config.rs       # 配置读写与默认模板
        └── tray.rs         # 系统托盘与右键菜单
```
