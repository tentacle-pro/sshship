# AGENTS.md

> 本文件面向在本仓库协作的 AI Agent 与人类开发者，定义项目核心约束、目录约定与开发规范。

## 项目定位

一个开源（Apache-2.0）、纯 Rust 编写的 `~/.ssh/config` TUI 维护与连接工具——**`sshship`**：
- **替代 `sshs`**：快速模糊搜索 `~/.ssh/config` 主机并直连 SSH（需通过 Phase 0 关键技术验证）。
- **本地 AI 对话维护**：对接本地 OpenAI 兼容接口（默认 LM Studio `http://127.0.0.1:1234/v1`），私有拓扑与主机信息不出本机。
- **蒸馏 `ssh_config(5)` 为 Agent Skills**：将 OpenSSH `ssh_config` 手册蒸馏为按需加载的模块化 Skills，降低本地小模型幻觉。
- **基于 NSH (`nsh.dev`) 纯 Rust TUI**：使用 `nsh --template rust` 与 `--target tui`，优先保障 **Ghostty** 等现代终端体验。

## 不可违背的工程原则（Invariants）

1. **隐私优先（Local-Only）**：默认只连接本机回环地址（`127.0.0.1` / `localhost`）的推理服务；绝不静默向外部发送 `~/.ssh/config` 内容或主机元数据。
2. **无损编辑（Lossless Round-Trip）**：对 `~/.ssh/config` 及其 `Include` 文件的修改必须保留原有注释、空行、缩进、指令顺序、`Match` 块及多值指令（如多个 `IdentityFile` / `LocalForward`）。**禁止**采用 `sshs` 式的有损 `HashMap` 覆盖写回。
3. **写前必校验、写前必确认**：AI 只能生成结构化变更提案（Proposal），不得直接修改磁盘文件。落盘前必须经过：`Unified Diff 预览` → `ssh -G -F <tmp>` 真实校验 → `用户显式确认` → `自动备份 + 原子写回 + 权限检查 (0600)`。
4. **UI 与核心严格解耦**：所有 SSH 配置解析/写回与 Agent 逻辑必须沉淀在纯 Rust Core Crate 中，不依赖 NSH UI API，确保技术栈可测试、可演进。

## 仓库目录结构

- `docs/`：产品、架构、技术验证与决策记录文档（见 [docs/AGENTS.md](docs/AGENTS.md)）。
- `crates/`：
  - `crates/ssh-config-core/`：无损 CST 解析器、块级编辑、Diff 生成、备份与原子写回、`ssh -G` 校验与只读连接诊断。
  - `crates/ssh-agent-core/`：OpenAI 兼容流式客户端、Tool Calling 编排、Agent Skills 加载与检索。
  - `crates/tui-app/`：基于 NSH (`--template rust`) 的 TUI 应用层。
- `skills/`：从 `man ssh_config` 蒸馏的 Agent Skills（Markdown 格式，编译期嵌入）。
- `scripts/`：本地运维与发版脚本（如 `scripts/release.sh`）。

## 发版规范（Local Release Only）

- 本仓库**不使用 GitHub Actions / 云端 CI 发版**；所有新版本发布均在本地通过 `./scripts/release.sh <version>` 执行：
  1. 确保工作区干净（`git status --porcelain` 为空），且本地已登录 `gh` CLI。
  2. 脚本自动更新 `Cargo.toml` 版本号、运行 `cargo test --workspace` 全量测试、本地多核 ThinLTO 编译 `cargo build --release -p sshship`、打包 `tar.gz` 并计算 `sha256`、更新 `Formula/sshship.rb`。
  3. 自动提交 `Cargo.toml` / `Cargo.lock` / `Formula/sshship.rb`、创建 `v<version>` tag、推送 `main` 与 tag，并通过 `gh release create` 上传发布产物。

## 外部参考

- 本地工作区已挂载 `sshs` 源码（`../sshs`），仅作为 UI 交互、模糊搜索、命令模板和测试用例（`testdata/`）参考；其解析器为只读有损实现，不可直接用于写回。

## 文档同步要求

- 完成 Phase 0 技术验证（`docs/TECH_SPIKE.md`）后，必须将结论回写至 `docs/TECH_SPIKE.md` 与 `docs/ARCHITECTURE.md`。
- 新增 Crate 或重要目录时，在该目录下补充或更新对应的 `AGENTS.md`。
