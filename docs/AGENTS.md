# docs/AGENTS.md

本目录存放项目的产品需求、技术架构、关键技术验证与设计决策文档。

## 文档清单

| 文件 | 定位 | 更新时机 |
| --- | --- | --- |
| [PRD.md](PRD.md) | 产品需求、用户场景、安全护栏与里程碑范围 | 需求变更、MVP 范围调整、项目定名时 |
| [ARCHITECTURE.md](ARCHITECTURE.md) | 系统分层、无损解析、本地 LLM 接入与 Skills 蒸馏设计 | 架构选型确认、核心接口定稿、依赖调整时 |
| [TECH_SPIKE.md](TECH_SPIKE.md) | Phase 0 关键技术验证项、验证方法与通过标准 | 每完成一项 Spike 实验即回写实测结论 |
| [SSH_CONFIG_GUIDE.md](SSH_CONFIG_GUIDE.md) | 基于本机 `man ssh_config`（OpenSSH 10.5p1）整理的全量能力指南、最佳实践与进阶玩法 | OpenSSH 重大版本升级或蒸馏 Skills 补充知识时 |

## 编写规范

- **结论先行，面向实现**：避免空泛描述，优先写清楚边界条件、数据结构、验收标准和备选方案。
- **区分“已确认”与“待定”**：尚未拍板的决策明确标注 `[待确认]` 或列在文末的 Open Questions 中，确认后及时收敛。
- **事实驱动**：涉及 `nsh`、`Ghostty`、`LM Studio` 或 OpenSSH 行为的判断，以本机实测输出为准并记录版本号。
