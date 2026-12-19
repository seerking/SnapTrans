# 更新日志

## v0.9.0（2026-12-19）

- **全面更名：SnapTrans · 秒译 → Yida · 译达**（仓库、软件名、安装包名、
  identifier `com.seerking.yida`）。旧版配置目录（含 DPAPI 加密的 API Key、
  已下载模型与日志）首次启动自动迁移；已有同步仓库 `snaptrans-config`
  与同步文件 `snaptrans-config.json.enc` 继续兼容使用；旧开机自启项自动清理。

## v0.8.3（2026-12-19）

- 修复配置同步 GitHub Device Flow 登录轮询在取消或关闭设置页后未终止的竞态/泄漏问题。
- 修复在高级选项中点击「清除 Token」后仍显示「已登录 GitHub」的状态不一致问题。
- 上传/下载前仅在仓库名或 Token 有变更时才写盘保存，避免冗余配置落盘。
- 同步加解密明文与密码改用 `Zeroizing` 自动擦除，避免异常提前返回时跳过清理。
- 上传成功后广播 `config:updated` 事件，切换不同同步仓库时重置 `sync_last_at`。
- 为 `githubLoginPoll` / `githubLogout` 补齐 `isTauriRuntime()` 守卫。

## v0.8.2（2026-12-19）

- 配置同步支持 GitHub 账号登录（Device Flow）：点「用 GitHub 登录」在浏览器
  输验证码授权，自动使用/创建私有仓库 `snaptrans-config`，无需手动生成 PAT
  或填写仓库名；手动 PAT 保留为高级选项。加密密码仍需设置一次。

## v0.8.1（2026-12-19）

- 配置同步：完整配置（含 API Key）经 Argon2id + AES-256-GCM 密码加密后存入
  用户自己的 GitHub 私有仓库（fine-grained PAT 仅授权该仓库 Contents 读写），
  解决换电脑云端 API Key 无法迁移（DPAPI 绑定本机）的问题：
  新电脑填同样的 Token 与密码即可恢复；可选记住密码 + 启动自动拉取。
  同步 Token/密码经 DPAPI 落盘且不进入上传明文，日志/诊断不记录。

## v0.8.0（2026-12-19）

自 v0.7.11 以来的安全、质量与体验大版本。

### 安全（P0）
- 下载资产固定版本 + SHA-256 校验：llama.cpp b13144、RapidOCR v0.2.0、混元模型固定 HF revision，镜像字节哈希不对直接拒绝
- 远程翻译/OCR 端点强制 https（本机/局域网 http 仍可用），远程 OCR 明示截图发往的域名
- 提交 Cargo.lock，CI frozen install，workflow 最小权限

### 质量（P1）
- 单元测试 4 → 22，CI 拆快速门禁（版本一致性、前端构建、cargo test）
- 版本一键同步脚本，Dependabot，MIT LICENSE，SECURITY.md

### 结构（P2）
- commands/providers 大文件拆分，删 trigger 死代码
- 统一 download.rs（续传+哈希校验），结构化错误码，本地脱敏日志 + 诊断导出

### 体验（P3 + UI）
- 翻译缓存、首次启动引导、无障碍、性能打点
- 迷你工具条划词模式（翻译+复制，新装默认），解释/润色/总结/朗读显隐开关，圆盘扇区动态
- 结果卡片 Enter/Ctrl+C 复制译文

### 依赖
- zip 2.6→9.10（解压 CVE 修复）、TypeScript 7、windows 0.62、lucide-react 1.92、plugin-react 5、png/sha2、Actions 全升级
