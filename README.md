<p align="center">
  <img src="assets/icon.png" width="112" height="112" alt="SnapTrans Logo" />
</p>

<h1 align="center">SnapTrans · 秒译</h1>

<p align="center">
  面向 Windows 桌面端的轻量级即时翻译工具 —— 截图 OCR · 划词快译 · 悬浮卡片 · 自定义大模型
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Platform-Windows-0078D6?style=flat-square" alt="Windows" />
  <img src="https://img.shields.io/badge/Framework-Tauri%202-24C8DB?style=flat-square" alt="Tauri 2" />
  <img src="https://img.shields.io/badge/Backend-Rust-DEA584?style=flat-square" alt="Rust" />
  <img src="https://img.shields.io/badge/Frontend-React%2019%20%2B%20TypeScript-61DAFB?style=flat-square" alt="React" />
</p>

---

## 核心特性

- **截图 OCR 翻译**：全局快捷键触发框选，基于 Windows 原生 `Windows.Media.Ocr` 离线极速识字并自动翻译。
- **划词 / 剪贴板快译**：一键模拟复制并自动保护/恢复用户原剪贴板，支持可选剪贴板监听模式。
- **轻量悬浮结果窗**：无边框圆角 Fluent 卡片，支持图钉置顶、失焦隐藏、流式打字机输出、一键复制。
- **多引擎与自定义大模型**：原生支持 OpenAI 兼容协议（OpenAI / DeepSeek / Moonshot / 通义千问 / Ollama 本地模型）与 DeepL，支持自定义 System Prompt 与流式输出。
- **极致轻量**：基于 Tauri 2 + Rust 构建，复用系统 WebView2，极低内存与磁盘占用。

## 文档

- 产品需求与技术架构设计：[docs/PRD.md](docs/PRD.md)

## 开发环境

### 前置依赖
- [Node.js](https://nodejs.org/) >= 20 & [pnpm](https://pnpm.io/) >= 9
- [Rust](https://www.rust-lang.org/) >= 1.80
- Windows 10/11（内置 WebView2 运行时）

### 本地运行

```bash
# 安装前端依赖
pnpm install

# 仅启动前端预览（浏览器模式，内置模拟翻译便于调试 UI）
pnpm dev

# 启动 Tauri 桌面端开发模式（Windows）
pnpm tauri dev

# 构建 Windows 安装包 (.msi / .exe)
pnpm tauri build
```

## 默认快捷键

| 快捷键 | 功能 |
| :--- | :--- |
| `Alt + Q` | 截图 OCR 翻译 |
| `Alt + D` | 划词快速翻译 |
| `Alt + Space` | 呼出 / 隐藏悬浮翻译窗 |
| `Esc` | 关闭当前悬浮窗 / 取消截图 |
