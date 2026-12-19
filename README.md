<p align="center">
  <img src="assets/icon.png" width="112" height="112" alt="Yida Logo" />
</p>

<h1 align="center">Yida · 译达</h1>

<p align="center">
  原 SnapTrans · 秒译，现更名为 Yida · 译达。旧版配置、模型与同步仓库会自动迁移/兼容，无需重新设置。
</p>

<p align="center">
  轻量级 Windows 桌面端即时翻译工具 —— 高精度离线 OCR · 免费混元离线模型 · 鼠标划词迷你工具条 · 一键回填 · 自定义大模型
</p>

<p align="center">
  <a href="https://github.com/seerking/Yida/releases/latest">
    <img src="https://img.shields.io/github/v/release/seerking/Yida?style=flat-square&color=0ea5e9" alt="Latest Release" />
  </a>
  <img src="https://img.shields.io/badge/Platform-Windows%2010%2F11-0078D6?style=flat-square" alt="Windows" />
  <img src="https://img.shields.io/badge/Framework-Tauri%202-24C8DB?style=flat-square" alt="Tauri 2" />
  <img src="https://img.shields.io/badge/Backend-Rust-DEA584?style=flat-square" alt="Rust" />
  <img src="https://img.shields.io/badge/Frontend-React%2019%20%2B%20TypeScript-61DAFB?style=flat-square" alt="React" />
</p>

---

## 快速下载

前往 [GitHub Releases](https://github.com/seerking/Yida/releases/latest) 下载最新 Windows 安装包（`.exe` / `.msi`，约 3~5 MB 轻量主程序，离线模型与高精度 OCR 按需一键拉取）：

- **首次安装**：直接运行 `Yida_x.x.x_x64-setup.exe` 即可。
- **在线更新**：应用内「设置 → 离线与更新 → 检查更新」支持一键下载并自动安装（含国内代理加速回退）。

---

## 核心特性

### 1. 双引擎离线截图 OCR（高精度主力 + 零依赖兜底）
- **RapidOCR（PP-OCR ONNX）离线主力**：应用内一键下载（支持国内镜像加速与断点续传），中英混排、代码截图、暗色背景识别准确率大幅超越系统自带 OCR；内存直传图像（免写盘、免疫中文用户名路径问题）。
- **Windows 原生 OCR 零依赖兜底**：未安装 RapidOCR 或异常时自动无缝回退至 `Windows.Media.Ocr`（含小图自动 2× 放大与 CJK 断行修复）。
- **双模式截图遮罩**：支持多显示器虚拟桌面定格截图，按 `Tab` 随时切换 **「识别并翻译」** / **「仅提字复制」**（纯 OCR 提取文字直接写入剪贴板不弹窗）；右键一次撤回选区、二次退出。

### 2. 免费本地离线翻译（腾讯混元 HY-MT1.5-1.8B）
- 内置托管式 **Tencent HY-MT1.5-1.8B (Q4_K_M, ~1.1 GB)** + `llama.cpp` 推理引擎，应用内一键下载（支持 `hf-mirror` 国内镜像与 HTTP Range 断点续传）。
- 33 语种高质量离线流式翻译，完全免费且数据不出本机。
- 自动限制 CPU 线程数并降级为 `BELOW_NORMAL` 后台优先级，推理不卡顿桌面；闲置 10 分钟自动停止释放内存，主程序退出时由 Windows Job Object 自动清理无残留进程。

### 3. 全局划词翻译（五种触发方式）
- **迷你工具条（默认推荐）**：拖拽选中或双击文字后，贴选区弹出非抢焦工具条，「翻译 / 复制」常驻，解释 / 润色 / 总结 / 朗读可在设置里逐个开关；点外部或超时自动关闭。
- **小图标浮标模式**：在鼠标旁弹出非抢焦小图标，左键点击即译，右键展开圆形快捷盘。
- **圆形快捷盘模式**：划词弹出圆盘，扇区随可选动作开关动态增减（2–6 个）。
- **松手直接弹窗模式**：选中文字松手直接弹窗翻译。
- **仅快捷键模式**：完全卸载全局鼠标钩子并销毁浮窗，零常驻开销。
- 可选动作开关同时控制译文区的朗读按钮与译后精调预设（更口语 / 更正式 / 精简要点 / 解释术语）；结果窗内按 `Enter` 或无选区时 `Ctrl+C` 直接复制译文。
- 自动排除终端与资源管理器（Windows Terminal / PowerShell / CMD / Explorer），避免误发 `Ctrl+C`；自动保护并恢复用户原剪贴板。

### 4. 高效桌面交互体验
- **智能锚定 & 自动中英互译**：结果窗自动贴近选区/鼠标弹出且不超出屏幕工作区；源语言为自动检测时，中文自动翻英文、外文自动翻中文。
- **一键「回填」原应用**：译文区点击「回填」，自动隐藏窗口并将译文 `Ctrl+V` 粘贴回原输入框。
- **零体积离线语音朗读（TTS）**：原文与译文均支持一键朗读，自动识别中/英/日/韩等语种；不需要时可在设置里关闭朗读，相关按钮一并隐藏。
- **持久化历史记录 + 搜索**：本地自动保存最近 100 条翻译记录，支持顶部关键词检索、前后翻阅与一键清空。
- **系统托盘增强 & 静默自启**：托盘右键支持「暂停/恢复鼠标划词」「打开设置」「截图 OCR」；开启开机自启后以 `--silent` 静默常驻托盘。

### 5. 多云端 / 本地大模型支持与安全存储
- 原生支持 **OpenAI 兼容协议**（OpenAI / DeepSeek / Moonshot / 通义千问 / **Ollama 本地模型自动绕过系统代理**）与 **DeepL REST API**。
- 支持自定义 Base URL、Model、System Prompt 与一键连通性测试。
- 所有 API Key 均经 **Windows DPAPI** 加密后落盘，不以明文存储。

### 6. 配置同步（GitHub 私有仓库，换电脑不丢 API Key）
DPAPI 与本机绑定，配置文件拷到另一台电脑也解不开云端 API Key。为此可把配置
**先用你自己的密码加密**（Argon2id 派生密钥 + AES-256-GCM），再存到你自己的
GitHub **私有**仓库；另一台电脑填同样的 Token 和密码即可一键恢复全部配置。

**首次设置（在已有配置的电脑上）：**

1. 打开 Yida「设置 → 云端 API → 配置同步」，点「用 GitHub 登录」，
   在自动打开的浏览器页面输入软件显示的验证码并授权。软件会自动使用
   （不存在则创建）你的私有仓库 `你的用户名/yida-config`（改名前已建的
   `snaptrans-config` 私有仓库会继续沿用，不会新建第二个）。
2. 设置一个至少 8 位的**加密密码**（请牢记，忘记将无法恢复远端配置），
   点「上传到 GitHub」。

**在另一台电脑上恢复：** 安装 Yida 后打开同一设置区，同样点
「用 GitHub 登录」授权，输入同一加密密码，点「下载到本机」，API Key 等
配置即恢复可用。可选开启「记住加密密码 + 启动时自动下载」，之后每次
启动自动拉取最新配置（密码经 DPAPI 存在本机，能登录你 Windows 账户的
人即可解密，请自行权衡）。

> 登录授权范围为 GitHub OAuth 的 `repo`（无法像 PAT 那样只限单个仓库），
> Token 只经 DPAPI 加密存在本机。若更在意最小权限，可展开「高级选项」
> 改用 fine-grained PAT：只授权同步仓库的 Contents 读写，手动填仓库与 Token。

---

## 默认快捷键

所有全局快捷键均可在「设置 → 快捷键与划词」中点击键盘直接录制修改：

| 快捷键 | 功能 |
| :--- | :--- |
| `Alt + Q` | 截图 OCR（遮罩内按 `Tab` 切换「翻译 / 仅提字复制」） |
| `Alt + D` | 划词快速翻译 |
| `Alt + Space` | 呼出 / 隐藏悬浮翻译窗 |
| `Ctrl + Enter` | 原文框内立即翻译 |
| `Esc` | 返回主界面 / 隐藏悬浮窗 / 取消截图 |

---

## 文档

- 产品需求与技术架构设计：[docs/PRD.md](docs/PRD.md)

---

## 本地开发与构建

### 前置依赖
- [Node.js](https://nodejs.org/) >= 20 & [pnpm](https://pnpm.io/) >= 9
- [Rust](https://www.rust-lang.org/) >= 1.80
- Windows 10/11（内置 WebView2 运行时）

### 常用命令

```bash
# 安装前端依赖
pnpm install

# 仅启动前端预览（浏览器模式，内置模拟翻译便于调试 UI）
pnpm dev

# 启动 Tauri 桌面端开发模式（Windows）
pnpm tauri dev

# 构建 Windows 安装包 (.exe / .msi)
pnpm tauri build
```
