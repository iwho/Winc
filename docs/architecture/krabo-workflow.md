# Krabo 分支、CI 与协作规范

本文档说明 Krabo 仓库的分支模型、常规 CI 适配范围、上游发布保护边界，以及
Bot 派工和上游同步流程。

## 分支模型

| 分支 | 用途 |
| --- | --- |
| `main` | 日常主干。新功能、修复、Bot 派工与经审查的上游同步均合入 `main`。 |
| `feature/*` | 功能开发分支，从 `main` 切出，验收后合回 `main`。 |
| `fix/*` | 缺陷修复分支，从 `main` 切出，验收后合回 `main`。 |
| `release/*` | 发布准备与维护分支，按需从 `main` 切出。 |
| `upstream/*` | 上游同步分支，用于引入上游 `DEEIX-AI/Winc` 变更，经审查与验证后合回 `main`。 |
| `winc-ade` | 历史保留分支，保留既有提交历史，不再作为新的日常主干。 |
| `dev` | 兼容性分支，保留给上游镜像和既有 CI 规则兼容。 |

## macOS 本地打包与安装位置

- **构建产物（`.app`）**：`target/release/bundle-krabo-app/Krabo.app`（Bundle ID：`dev.krabo.app`，主程序：`Contents/MacOS/krabo`，辅助进程：`Contents/MacOS/winc-pty`，ad-hoc 临时签名）。
- **安装包（`.dmg`）**：`target/release/bundle-krabo-dmg/Krabo-<版本>-<架构>.dmg`。
- **本机安装位置**：`/Applications/Krabo.app`（不要覆盖经典 `/Applications/winc.app`）。
- **常用命令**：

  ```bash
  cargo xtask app
  rm -rf /Applications/Krabo.app && ditto target/release/bundle-krabo-app/Krabo.app /Applications/Krabo.app
  codesign --verify --deep --strict /Applications/Krabo.app
  ```

- Cargo 内部包名仍为 `winc-ade`（`crates/winc-ade`），对外主程序与应用包已统一为 `krabo` / `Krabo.app`。如需连接 SSH 远端主机，打包前先运行 `cargo xtask server`。

## Bot 派工与合入

- 通过 `krabo dispatch` 或 `winc-aded dispatch` 派工时，**必须显式传入 `--base main`**，避免未传时默认从主仓当前 `HEAD` 切分支或缺失交付目标分支。
- 示例：

  ```bash
  krabo dispatch \
    --repo <repo-path> \
    --branch feature/<topic> \
    --base main \
    --from-bot <bot-id> \
    --brief "<自包含任务说明与验收标准>"
  ```

- 审查回执生成的 merge 提案以派工记录中的 `base_ref`（即 `main`）为合入目标。
- 详情见 [`docs/architecture/bot-coordination.md`](bot-coordination.md) 与 [`docs/architecture/context-map.md`](context-map.md)。

## 上游同步流程

1. 拉取上游引用：`git fetch upstream`。
2. 从 `main` 切出 `upstream/<日期或版本>` 分支（例如 `upstream/2026-12-10`），在该分支合并上游变更并解决冲突。
3. 执行 [`scripts/check-upstream-sync.sh`](../../scripts/check-upstream-sync.sh) 与相应检查和审查，确认不破坏 Krabo 品牌隔离、打包配置、代理链路、ADE/Agent 钩子和上游保护守卫。
4. 经审查通过后再合回 `main`，禁止将未审查的上游提交直接推入 `main`。

完整防丢失方案、高危冲突区域、不变量清单和回归门禁见 [`docs/architecture/upstream-sync.md`](upstream-sync.md)。

## CI 与上游保护

- **常规 CI（`.github/workflows/ci.yml`）**：
  - `pull_request` 和 `push` 同时监听 `[main, dev]`。
  - `lint` 与 `test` 任务中的 `Swatinem/rust-cache@v2` 在 `refs/heads/main` 和 `refs/heads/dev` 上保存缓存（`save-if`），PR 仅恢复缓存。
  - 权限保持最小集 `permissions: contents: read`，不新增自动发布、写权限或密钥使用。
- **PR 校验（`.github/workflows/pull-request-checks.yml`）**：
  - 通用检查 `commits`（`Commit messages`）对所有仓库与目标分支保持生效，权限保持最小集（工作流级 `permissions: {}`，`version` 任务仅保留 `contents: read`）。
  - 两个发布专用检查 `source`（`Source branch`：`base.ref == 'main'` 时仅允许本仓 `dev` 合入 `main`）和 `version`（`Release version`：校验 `VERSION` 未被 `v<version>` 标签发布）限定为 `github.event.pull_request.base.ref == 'main' && github.repository != 'iwho/krabo'`：不适用于 `iwho/krabo` 日常 `main` PR（`feature/*`、`fix/*`、`upstream/*`、`release/*` 等分支均正常走日常校验），在 `DEEIX-AI/Winc` 和其他仓库仍保留原发布保护行为。
- **保留的上游发布与仓库保护**（均未放宽或删除）：
  - `.github/workflows/release-tag.yml`：`push.branches: [main]`，但受 `github.repository == 'DEEIX-AI/Winc' && github.ref == 'refs/heads/main'` 保护，避免在 Fork/Krabo 仓库自动打标签并触发发布。
  - `.github/workflows/release.yml` 与 `.github/workflows/release-arch-repo.yml`：保留 `github.repository == 'DEEIX-AI/Winc'` 守卫。
  - `.github/workflows/pull-requests.yml`、`.github/workflows/labels.yml`、`.github/workflows/issue-triage.yml`：保留 `github.repository == 'DEEIX-AI/Winc'` 守卫（`pull-requests.yml` 与 `.github/scripts/drafts.js` 仍只处理 `dev` 分支草稿）。
  - `.github/workflows/agent-ci.yml`：仍仅监听 `[winc-agent, agent]`（含 `github.head_ref != 'dev'` 边界检查条件）。
  - `.github/workflows/ade-auto-release.yml`：仅在 `iwho/krabo` 的 `main` 分支修改 `VERSION` 时触发；若 `ade-v<VERSION>` 标签尚不存在，自动派发 `ade-release.yml` 构建三平台归档并创建草稿 Release（发布草稿时由 GitHub 原子创建标签）。常规提交不修改 `VERSION` 不会触发发版。
  - `.github/workflows/ade-release.yml`：支持由 `ade-auto-release.yml` 自动派发、`ade-v*` 标签推送或手动 `workflow_dispatch`（默认仅构建校验，不建 Release）；`agent-release.yml` 仍保持 `agent-v*` 标签或手动触发。
  - `.github/workflows/krabo-sync-site.yml`：在 `iwho/krabo` 正式发布/编辑 `ade-v*` Release（非草稿）时，通过 `secrets.KRABO_SITE_DISPATCH_TOKEN` 向 `iwho/krabo-site` 发送 `repository_dispatch`（`event_type: krabo-release`），自动更新官网 `index.html` / `app.js` / `README.md` 下载链接并推送至 `main`（触发 Cloudflare Pages 自动部署）。未配置 secret 时仅输出 notice 并安全跳过。

### 一键发版与官网自动同步

每次发版会**自动同步更新官网 `krabo.dev` 下载入口**，完整链路如下：

1. **本地升版**：执行 `bash scripts/bump-krabo-release.sh <x.y.z>`（同步更新 `VERSION`、`README.md`、`README.zh-CN.md`），提交并推送 `main`。
2. **自动构建草稿**：`ade-auto-release.yml` 检测到 `VERSION` 变更且 `ade-v<x.y.z>` 未打标，自动派发 `ade-release.yml` 构建三平台归档并创建草稿 Release。
3. **发布正式版**：人工审阅草稿后点击 **Publish**，GitHub 在目标提交上原子创建 `ade-v<x.y.z>` 标签。
4. **自动同步官网**：`krabo-sync-site.yml` 监听到正式发布的 `ade-v*` Release，向 `iwho/krabo-site` 发送 `repository_dispatch`（`event_type: krabo-release`）；官网仓库 `.github/workflows/sync-release.yml` 运行 `scripts/update-release.sh` 更新 `index.html`、`app.js`、`README.md` 下载链接并推送 `main`，触发 Cloudflare Pages 自动重新部署。

- **一次性前置配置**：在 `iwho/krabo` 仓库 Secrets 中添加 `KRABO_SITE_DISPATCH_TOKEN`（细粒度 PAT，授予 `iwho/krabo-site` 的 `Contents: Read and write` 与 `Metadata: Read-only`）。未配置时 `krabo-sync-site.yml` 仅输出 notice 并安全跳过，不阻断发版。
- **官网手动兜底**：在 `iwho/krabo-site` 执行 `bash scripts/update-release.sh ade-v<x.y.z>`，或在 GitHub Actions 手动触发 `.github/workflows/sync-release.yml`。

## Bot 与同步代码硬编码核查

当前运行时代码无分支名硬编码阻塞日常 `main` 主干工作流（未修改业务代码）：

- `crates/winc-ade-runtime/src/transport.rs` 与 `worktree.rs`：派工 `base_ref` 取自请求参数；未传时回退到主仓当前 `HEAD`，因此文档要求显式 `--base main`。
- `crates/winc-ade-runtime/src/delivery.rs`：合入目标取自 `dispatch.base_ref`（即 `Ticket.target`），无硬编码分支名。
- `crates/winc-ade-runtime/src/bot_sync.rs`：通过 `git symbolic-ref --short HEAD` 读取当前分支并同步到 `origin`，无硬编码分支名（测试夹具使用 `main`）。
- `crates/winc-ade-runtime/src/ipc.rs`、`codec.rs`、`store.rs`：逻辑层不硬编码分支名；`"winc-ade"` 仅出现在单元测试夹具中。
- **可选后续项（未改代码）**：`crates/winc-ade-runtime/src/bot_home.rs` 内嵌的 `render_dispatch_skill_md` / `render_item_skill_md` 提示文案当前只写 `--base <base-ref>` / `--base 本地目标分支`；若希望 Bot 自动读到 Krabo 约定，可在业务代码任务中补充推荐 `--base main` 的提示。
