# PixelPerch × spark233 融合迁移 TODO 清单

> 分支：`feat/spark-integration`（自用融合分支）
> 方案：**双进程同仓库协同**（`pixelperch.exe` 主控 + `spark/` 子 Workspace：`spark-ui.exe` 保留 GPUI Kit + `ScreenCapture.exe` 按需拉起）。

## 架构基线

- **主进程 (`pixelperch.exe`)**：纯 Rust + Direct2D/Composition，保留顶部灵动岛（12 个不冲突 Tab）、玻璃 Dock、Space 空格预览、统一托盘图标、统一开机自启、统一退出/重启、Tools 文件格式转换。
- **伴随进程 (`spark-ui.exe`)**：位于 `spark/` 独立子 Workspace（自带 `Cargo.toml` / `Cargo.lock` / 动态 CRT，避免与根 crate `+crt-static` 和 `windows 0.101` 冲突），由 `pixelperch.exe` 以 `--managed-by-pixelperch` 启动并用 Windows Job Object 托管。
- **截图子进程 (`NativeCapture/ScreenCapture.exe`)**：位于 `spark/crates/capture/`（迁自 `spark233/src/Pane.Capture.Rust`），按需拉起、截完即退。
- **云同步与数据兼容**：100% 兼容 `own.bhwa233.com` 端到端加密协议及 `%LOCALAPPDATA%\PaneRust` 本地数据。

---

## Step 0：分支、文档与公共工具抽离

- [x] 创建 `feat/spark-integration` 分支与本 TODO 文档（`docs/spark-migration-todo.md`）
- [x] 抽离 PixelPerch 跨模块复用的公共底层工具，消除对旧 `clipboard/` 与 `search/` 的隐式耦合：
  - [x] `src/secret.rs`：原 `clipboard::secret`（DPAPI `protect`），供 `kept.rs`、`calendar/feeds.rs` 使用
  - [x] `src/shell_util.rs`：原 `clipboard::dragout`、`clipboard::watch` 基础剪贴板原语（`Payload` / `write` / `read_text` / `files_in` / `dib_from_bgra`）、时间与确认工具（`relative_time` / `now_unix_ms` / `clear_confirmed` / `tick_ms`）、`search::split_path`、`search::shell::{show_in_folder, app_list}`
- [x] 跑通 PixelPerch 既有 `cargo test`（抽离后 991 passed, 0 failed）

## Step 1：导入并瘦身 `spark/` 子 Workspace

- [x] 建立 `spark/` 子 Workspace（`spark/Cargo.toml`、`spark/Cargo.lock`、`spark/rust-toolchain.toml`、`spark/.cargo/config.toml`）
- [x] 导入 `spark/vendor/accesskit_windows`、`spark/assets/launcher/pinyin.tsv`、`spark/crates/capture`（`ScreenCapture.exe`）
- [x] 导入 `spark/crates/spark-ui` 并按确认范围瘦身：
  - [x] **保留**：启动器（应用/拼音/频率/计算器/系统命令与定时关机）、剪贴板（SQLite/富文本/图库/合并/纯文本/Win+V/OCR）、便签全家桶（多便签/版本历史/提醒/桌面卡片/边缘贴边胶囊）、离线词典 ECDICT、截图历史 + 桌面贴图 + `ScreenCapture.exe` + OCR（Windows 原生 + 可选 RapidOCR + 框选预览）、`own.bhwa233.com` 云同步 + 导入导出
  - [x] **移除**：`ai` / `ai_panel` / `translation` / `translation_panel` / `words` / `words_panel` / `folder_jump` / `folder_jump_view` / `modifier_hotkeys` / `selection`（保留纯路径解析） / `ui/launcher_ai`
- [x] 验证 `spark/` 子 Workspace 下 `cargo test --workspace --locked` 通过（`pane-capture` 3/3、`spark-ui` 84/84，0 warnings）

## Step 2：`spark-ui` 托管模式与本地 IPC 服务端

- [x] 新增命令行参数 `--managed-by-pixelperch` 与 `--parent-pid <pid>`：
  - [x] 托管模式下关闭独立系统托盘图标、关闭独立更新检查、启动静默驻留，监听父进程退出
- [x] 新增 Named Pipe 本地 IPC 服务端（`spark/crates/spark-ui/src/app/ipc.rs`，`\\.\pipe\PixelPerch.SparkUI.<user>`），支持换行 JSON 指令：
  - [x] `open_launcher` / `open_clipboard` / `open_notes` / `new_desktop_note` / `open_dictionary` / `open_screenshots` / `start_capture` / `open_settings` / `open_sync_settings` / `open_desktop_cards` / `set_theme` / `quit`
- [x] 验证 `spark-ui` 托管模式编译与单测通过

## Step 3：PixelPerch 清理旧模块与新增伴随进程托管（`src/companion/`）

- [x] 移除 PixelPerch 旧 `src/search/`、`src/clipboard/`、`src/notes/` 模块及对应的 `PanelId::Search` / `PanelId::Clipboard` / `PanelId::Notes` Tab、事件与翻译键
- [x] 保留 `tools/` 文件格式转换功能，`Job::Search` 释放给 `spark-ui`，截屏触发自动路由到伴随进程 `start_capture`（缺失伴随进程时优雅回退）
- [x] 新增 `src/companion/mod.rs`：
  - [x] 使用 Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) 启动与绑定 `spark-ui.exe`，退出时先发 IPC `quit` 优雅收尾再释放
  - [x] 异常退出自动重启（带退避上限）
  - [x] 提供异步 IPC 命令发送与深浅色主题同步
- [x] 在 PixelPerch 托盘菜单接入快捷入口（启动器 / 剪贴板 / 便签 / 词典 / 截图与 OCR / 云同步与 Spark 设置）
- [x] 验证 PixelPerch `cargo test` 全绿（903 passed, 0 failed）

## Step 4：顺手修复 Review 发现的窗口重入安全隐患

- [x] 为 `src/settings/window.rs` 与 `src/setup/window.rs` 补上 `BUSY` + 延迟销毁重入保护，消除 `SetWindowPos` / `ReleaseCapture` / `DestroyWindow` 引起的 `&'static mut Win` 别名与悬垂释放 UB

## Step 5：统一构建、部署脚本与整体验证

- [x] 更新 `scripts/install.ps1`，支持一键构建并部署 `pixelperch.exe` + `spark-ui.exe` + `NativeCapture/ScreenCapture.exe` + `Pane.Native.dll`（及可选 `NativeOcr/`、`DictionaryData/`）
- [x] 更新 `.gitignore`（忽略 `/spark/target`）
- [x] 双端全量单元测试通过：
  - [x] PixelPerch：`cargo test --quiet`
  - [x] `spark/`：`cargo test --workspace --locked --quiet`
- [ ] 待你实机验证：运行 `powershell -ExecutionPolicy Bypass -File scripts\install.ps1` 构建 Release 并部署到 `app\`，验证托盘入口、快捷键（`Alt+Space` / `Alt+V` / `Ctrl+Alt+N` / `Alt+A`）、桌面便签卡片/胶囊、截图/贴图/OCR 与 `own.bhwa233.com` 云同步
