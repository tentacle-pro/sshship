# Phase 0 关键技术验证计划（TECH_SPIKE）

> 目标：在正式开发完整功能前，用最小原型在 **Ghostty + macOS + NSH 0.7.2 + LM Studio** 环境下逐项验证高风险技术点，确保“用纯 Rust NSH 替代 `sshs` 并内嵌本地 AI 对话”这条路线没有硬阻塞。

## 验证环境基线

- OS：macOS（Apple Silicon）
- 终端：**Ghostty**（主力）
- 框架：`nsh 0.7.2`（`--template rust`，需先执行 `nsh component add tui`）
- 本地模型：LM Studio（`http://127.0.0.1:1234/v1`，实测 `qwen/qwen3.8-27b` 与 `thinkingmachines/inkling-2-mini`）

---

## 验证项清单

### Spike 1：NSH 纯 Rust TUI 工程跑通
- **验证内容**：执行 `nsh component add tui`，用 `nsh init --template rust` 创建最小原型并验证编译速度、运行稳定性及终端退出后状态恢复。
- **通过标准**：Ghostty 下正常启动、渲染、按 `Ctrl+Q` / `Ctrl+C` 干净退出，终端光标与输入恢复正常。
- **实测结果**：**✅ 已通过**（`nsh 0.7.2` + `nsh-platform-tui = { version = "0.7.2", default-features = false, features = ["run-app"] }`，零 QuickJS 依赖，可直接编成独立单二进制，增量编译 ~1.0s；Ghostty 实机启动、渲染与干净退出正常）。

### Spike 2：Ghostty 下的中文输入（IME）与宽字符渲染
- **验证内容**：在 NSH TUI 的 `input()` 组件中输入中英文混排句子（如“新增一台跳板机 prod-db，端口 2222”），测试候选词上屏、退格删除、光标移动和中文长文本自动折行。
- **通过标准**：无乱码、无吞字、退格不破坏 CJK 字符边界、多栏布局不错位。
- **实测结果**：**✅ 已通过**（底层采用 `unicode-segmentation` + `unicode-width`，Ghostty 实机中文输入、退格与宽字符对齐手感良好）。

### Spike 3：TTY 让渡与直连交互式 `ssh`（决定能否直接替代 `sshs`）
- **验证内容**：在 NSH TUI 中触发直连，验证退出 `run_app` → 恢复终端 → 拉起外部 `ssh`/shell 进程 → 退出后重入 TUI 的完整闭环。
- **通过标准**：Ghostty 下实现丝滑直连 `ssh`，无按键劫持或画面花屏。
- **实测结果**：**✅ 已通过**（`nsh-platform-tui` 将终端与事件循环所有权交由宿主程序，Ghostty 实机验证退出 TUI → 外部进程接管 TTY → 重入 TUI 全流程顺滑无花屏，正式确认可替代 `sshs`）。

### Spike 4：流式输出、分栏滚动与纯键盘焦点切换
- **验证内容**：模拟 AI 流式输出含 Diff 与中文长句的回复，测试异步 `spawn` + `signal` 更新是否流畅、`scroll()` 滚动是否正常。
- **通过标准**：流式刷新流畅不闪烁，滚动与交互顺手。
- **实测结果**：**✅ 已通过**（Ghostty 实机验证流式刷新与滚动流畅）。

### Spike 5：LM Studio 本地模型 Tool Calling 稳定性
- **验证内容**：直连本机 LM Studio `http://127.0.0.1:1234/v1`，测试 `qwen/qwen3.8-27b` 和 `thinkingmachines/inkling-2-mini` 的 Tool Calling 准确率与延迟。
- **通过标准**：
  - `qwen3.8-27b` 稳定输出合法 Tool Call；
  - 记录 `inkling-2-mini` 的成功率、延迟以及是否需要裁剪 Tool Schema。
- **实测结果**：**✅ 已通过（3/3 全部 PASS，两款模型均原生支持并行 Tool Calling）**
  - **`qwen/qwen3.8-27b`**：
    - `S1_add_jump_host`（16.86s）：主动并行调用 `read_skill` ×3 + `get_host_block`（先查 Skill 与现有配置，不盲写）；
    - `S2_inspect_existing`（5.90s）：准确并行调用 `inspect_effective_config` + `get_host_block`；
    - `S3_ask_missing_info`（7.53s）：先查 `get_host_block`，未编造 IP/User。
  - **`thinkingmachines/inkling-2-mini`**：
    - `S1_add_jump_host`（9.79s，快近一倍）：同样准确调用 `read_skill` ×3 + `get_host_block`；
    - `S2_inspect_existing`（4.65s）：准确调用 `inspect_effective_config` + `get_host_block`；
    - `S3_ask_missing_info`（10.97s）：未编造参数，但偏向过度调用 `read_skill` ×4（提示词需约束“按需调用，每次最多 1–2 个相关 Skill”）。
  - **额外工程发现**：
    1. 本机 LM Studio 开启了 API Token 鉴权（`Authorization: Bearer <token>`），`sshship` 必须支持可选 Bearer Token 配置与环境变量（`LM_API_TOKEN` / `SSHSHIP_API_KEY`）。
    2. `/v1/models` 会返回 embedding 模型（如 `text-embedding-nomic-embed-text-v1.5`，调用 chat 接口报 `400 Bad Request`），模型选择器必须自动过滤 `embed` 类模型。

---

## 决策门（Go / No-Go）

- **最终结论：✅ GO（2026-12-03）**
  - Spike 1–5 全部实机通过，确认采用 **纯 Rust + `nsh-platform-tui`（`default-features = false, features = ["run-app"]`）+ `ratatui` + `crossterm`** 单一独立二进制架构，正式进入 Phase 1。
