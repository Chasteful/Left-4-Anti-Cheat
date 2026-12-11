# AGENTS.md

本文件是项目对所有 AI 协助者（Codex / DeepSeek Harness / 其他）的约定。

## 文档职责：
- AGENTS.md：工作目录、权限边界、构建验证要求、交付规范。
- SKILL.md：项目架构、开发流程、技术实现细节。

同一事项出现冲突时：
1. 涉及安全、用户授权和禁止事项，以 AGENTS.md 为准。
2. 涉及技术实现和开发流程，以 SKILL.md 为准。
3. 无法判断时，停止相关操作并向用户确认。

## 文档地图

| 文档 | 位置 | 内容 |
|---|---|---|
| 开发手册（`l4ac-dev` 技能全文） | `.agent/skills/l4ac-dev/SKILL.md` | 架构、xtask/dev 命令、检测规则开发、回放测试、真机调试 |
| IPC 协议附录 | `.agent/skills/l4ac-dev/references/protocol.md` | 共享内存 + 命令环布局与握手，改 IPC 前必读 |
| 本约定 | `AGENTS.md` | 工作目录、构建验证、红线、交付报告 |

`SKILL.md` 是唯一真源。DSH 的 `~/.dsh/skills/l4ac-dev` 只是指向仓库
`.agent/skills/l4ac-dev` 的目录联接（junction）

重装 DSH 后若技能消失，重建联接即可：

```powershell
$repo = (git rev-parse --show-toplevel).Trim()
$source = Join-Path $repo ".agent\skills\l4ac-dev"
$target = Join-Path $HOME ".dsh\skills\l4ac-dev"

if (-not (Test-Path $source)) {
    throw "Skill source not found: $source"
}

if (Test-Path $target) {
    Write-Host "Target already exists: $target"
} else {
    New-Item -ItemType Junction -Path $target -Target $source
}
```


## 工作目录

`.agent/` 是本项目所有 AI 协助者公用的工作目录文件夹。

| 目录 | 归属 |
|---|---|
| `.agent/dsh-workspace` | DeepSeek Harness 的工作目录 |
| `.agent/codex-workspace` | Codex 的工作目录 |
| `.agent/task` | 用户下达的任务清单（`completed/` 是历史） |
| `.agent/reports` | 交付报告（格式见文末） |

AI 协助者可以在自己的工作目录里留下 `.py` 补丁脚本、截图、临时产物，不要往别人的目录里写。

- 不同 Agent 可以并行分析和开发，但不能默认彼此拥有独立的 Git 工作区。
- 修改正式源码前，检查相关文件是否已经存在其他 Agent 的未提交修改。
- 不得覆盖、回滚或清理其他 Agent 的未提交改动。
- 发现目标文件存在无法归属的未提交修改时，先分析差异，
  必要时向用户确认。
- 不得擅自执行 git reset --hard、git clean -fd、
  git checkout -- <file> 等可能丢失其他人工作的命令。

## 构建与验证

工具链不在 PATH 上，每个新 shell 先补：

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;C:\Program Files\nodejs;" + $env:Path
```

| 命令 | 用途 |
|---|---|
| `cargo run -p xtask -- build` | 网页 → Rust → C++ → `dist/` |
| `cargo test --release -p l4ac` | 检测器单元测试 |
| `cargo test --release -p l4ac-sim` | 合成采集器测试 |
| `cargo run -p xtask -- verify` | **检测门槛**：跑全部回放用例，失败 exit 1（CI 跑这个） |

`xtask test` 只刷新 `manifest.txt`，发现告警也只 `warn` 不报错，**不能当门槛**。
排查失败先看 `ok` / `test result: ok` / `verify` 的 PASS 表；exit 1 通常来自 `verify`
失败、缺工具，或被沙箱挡了写 `target/`，不是“stderr 有输出就算失败”。

## 红线
- 提交、推送、开 PR 是用户的事，只在明确要求时进行。
- 不得为了使构建或测试通过而擅自降低检测门槛、 删除测试、跳过失败用例或修改 CI 验证策略。
- 不得擅自修改项目的构建配置、CI 配置、发布配置和依赖版本，除非任务明确涉及这些内容。
- 不得通过修改测试断言来掩盖生产代码中的问题。如果确实需要调整测试，应说明原因和预期行为变化。

- 不要手写或改动 `tests/replay/capture/*.jsonl`。新样本用 `l4ac.exe` 录制，
  切片用 `cargo run -p xtask -- fixture cut`，索引由 `fixture index` 刷新。
- `srcds.exe` 运行时 DLL 被锁，`l4ac.exe` 运行时 exe 被锁：先停进程再覆盖，
  否则复制会“成功”却留下旧二进制（`dev deploy` 会替你处理）。
- 规则只用记录里的 `clock::Stamp` 计时，不许 `Instant::now()`，否则回放不确定。
- 改 IPC 布局要同时改 C++ 头、`ipc.rs`、`rust/l4ac/tests/ipc_layout.rs` 并升
  `version`，在同一次提交内完成。
- 不要用 `Get-Content`/`Set-Content` 往返非 ASCII 源文件（控制台重编码会把
  `—`/`→` 弄坏）；用编辑器/文件工具。

## 端到端测试

开服务器、开浏览器、截图、真机录制：先问用户，不要自作主张。
不需要游戏的替代路径：`l4ac-sim` + 真实检测器（见技能 §4），优先用它。

## 交付报告

**仅在用户提供 `.agent/task` 的任务清单文件时需要写交付报告**，写在
`.agent/reports/<YYYY-MM-DD>-<slug>.md`（slug 用任务是哪个模块，禁止使用中文标题）。

```markdown
# <任务名> —— 交付报告（<YYYY-MM-DD>）

Scope: 一句话说清这轮做了什么、明确不做什么。
Deliverable map: 各部分 → 章节号。

## 1. 结论
## 2. 改动清单（文件 → 为什么改）
## 3. 验证（命令 → 实际结果，贴关键输出）
## 4. 风险与未完成
## 5. 复现命令
```
