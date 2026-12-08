# 贡献指南

本项目 v1.0.0 起为 Rust 实现（0.x Python 实现归档在 `old` 分支）。本文约定提交、版本、变更日志、发布与代码规范。

## 一、分支模型

| 分支 | 用途 | 规则 |
|---|---|---|
| `main` | 发布分支 | 只接受发布提交；HEAD 始终对应最新 tag |
| `fix/*`、`feat/*` | 阶段性工作分支 | 从 `main` 切出，完成后合回 `main`，随下一个版本发布 |
| `old` | 0.x Python 实现归档 | **只读**，不再修改 |

`main` 只在发版时前进：功能/修复在 `fix/*`、`feat/*` 上完成并跑通 CI，合并回 `main` 后立即发版（`scripts/release.sh`），保持 `HEAD == 最新 tag`。v1.0.0 时期的 `rewrite` 长期开发分支已完成使命并删除。

## 二、提交规范（Conventional Commits 1.0.0）

格式：

```
<type>(<scope>)!: <描述>
```

- `type` 必填，取值见下表；
- `scope` 可选，建议使用：`core`、`cli`、`tui`、`gui`、`ci`、`docs`、`deps`、`release`；
- `!` 或正文中的 `BREAKING CHANGE:` 表示破坏性变更；
- 描述使用中文，简洁说明"做了什么"；正文说明"为什么"。

| type | 含义 | CHANGELOG 分组 | 版本影响 |
|---|---|---|---|
| feat | 新功能 | 新增 | minor |
| fix | 修复缺陷 | 修复 | patch |
| perf | 性能优化 | 性能 | 无 |
| refactor | 重构（不改行为） | 重构 | 无 |
| docs | 文档 | 文档 | 无 |
| test | 测试 | 测试 | 无 |
| build | 构建系统/依赖 | 构建 | 无 |
| ci | CI 配置 | 构建与 CI | 无 |
| chore | 杂项（发布提交用 `chore(release)`） | 杂项 | 无 |
| revert | 回滚 | 回滚 | 视情况 |
| style | 格式（不影响逻辑） | 样式 | 无 |

示例：

```
feat(tui): 增加批量处理屏与文件级进度
fix(core): 音频合并失败时回退 AAC 重编码
docs: 更新 README 的安装说明
feat(cli)!: 移除已废弃的 --old-flag
```

CI 会校验提交信息（PR 中执行 `scripts/check-commits.sh`）；合并提交与 GitHub 生成的 `Revert "..."` 自动跳过。

## 三、版本与标签

- 语义化版本（SemVer 2.0.0），标签格式 `vX.Y.Z`（预发布 `vX.Y.Z-rc.N`）。
- 发布 tag 必须是**签名 annotated tag**（`git tag -s`），推送后不可移动、不可覆盖。
- 版本号唯一来源：根 `Cargo.toml` 的 `[workspace.package].version`（程序内用 `env!("CARGO_PKG_VERSION")`）。
- CI 校验 tag 与 `Cargo.toml` 版本一致。

## 四、变更日志

- `CHANGELOG.md` 遵循 [Keep a Changelog 1.1.0](https://keepachangelog.com/zh-CN/1.1.0/)；
- **不要手写新增条目**：由 `git-cliff` 从 Conventional Commits 自动生成；
- 分组：新增 / 修复 / 性能 / 重构 / 文档 / 测试 / 构建 / 构建与 CI / 杂项 / 回滚；
- 破坏性变更在条目中标注；
- 0.x 历史条目保留原文，不再改动。

## 五、发布流程

1. 在 `fix/*` / `feat/*` 分支完成功能与测试，CI 全绿；
2. 用 `workflow_dispatch` 手动触发构建工作流，验证双平台产物与自检；
3. 合并回 `main`（`git switch main && git merge --no-ff fix/<name>`）；
4. 运行 `scripts/release.sh <版本>`（自动完成：CHANGELOG、版本号、`cargo fmt`/`cargo test`、发布提交、签名 tag、推送、HEAD==tag 校验）；
5. CI 由 tag 触发：双平台构建 → 自检 → 打包 → 创建 GitHub Release（notes 由 git-cliff 生成）；
6. 检查 Release 产物完整；**发布后不再向 `main` 提交**。若需修复，发下一个 patch 版本。

产物清单、工作流细节、人工验收清单与故障处理见 [`docs/RELEASE.md`](docs/RELEASE.md)。

`scripts/release.sh` 的最后一步会断言 `git describe --tags --exact-match HEAD` 与 `origin/main` 一致；这是本项目的硬性不变量。

## 六、代码规范

- 构建前执行 `scripts/fetch-ffmpeg.sh` 准备内置 ffmpeg（固定版本 + sha256，见
  `docs/FFMPEG.md`）；`vendor/ffmpeg/` 已 gitignore，不得提交。
- 格式化：`cargo fmt --all`；CI 跑 `cargo fmt --all -- --check`。
- Lint：`cargo clippy --workspace --all-targets -- -D warnings`，不得新增警告。
- 文件头统一 `// SPDX-License-Identifier: GPL-3.0-or-later`。
- 标识符一律英文；注释与文档用中文。
- 错误处理：库层用 `thiserror` 定义具体错误；应用层用 `anyhow::Result` 串联上下文。
- 子进程统一经 `vw-core::subproc`（Windows 自动 `CREATE_NO_WINDOW`），禁止裸用 `std::process::Command` 拉 ffmpeg。
- 不引入遥测、联网更新、运行时下载依赖。

## 七、测试规范

- 单元测试与代码同文件（`#[cfg(test)]`）；端到端测试放 `crates/*/tests/`。
- 涉及 ffmpeg 的测试在缺少二进制时自动跳过（CI 会先执行 `scripts/fetch-ffmpeg.sh`）。
- GPU 测试用环境变量门控（`VW_TEST_GPU=1`），无 GPU 的机器跳过而非失败。
- 像素类断言使用"水印信号差异 / 轨迹质心"等属性，不依赖与 0.x 的逐字节一致。
- 提交前至少：`cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`。

## 八、文档规范

- `README.md` 面向**用户**：安装、启动、功能、CLI 参数、常见问题；不写开发者内部细节。
- 开发者文档放 `docs/`（架构、重写计划、发布说明）；协作约定放本文件与 `AGENTS.md`。
- 功能变更必须同步 README，否则视为未完成。
