# Krabo 上游同步方案与防丢失守卫

本文档固化 Krabo 从上游 `DEEIX-AI/Winc` 同步代码时的标准流程、高危冲突区域、不可丢失的功能不变量清单，以及自动化校验与回归门禁。

> 分支模型与 CI 规则见 [`krabo-workflow.md`](krabo-workflow.md)；本方案补充“如何防止同步破坏或静默覆盖 Krabo 本地修改”。

## 一、核心原则：按“安全区 / 高危区”分层防护

真正容易破坏 Krabo 的往往不是 Git 报出的 `CONFLICT`，而是**自动合并成功但语义或定制被静默覆盖**。

| 区域 | 代表路径 | 风险等级 | 策略 |
| --- | --- | --- | --- |
| **安全区** | `crates/winc-agent`、`crates/winc-proxy`、`crates/winc-ade`、`crates/winc-ade-app`、`crates/winc-ade-runtime`、`crates/winc-app/src/app/{agent,shell_host.rs}`、`crates/winc-app/src/view/agent` | 低（上游不触碰） | 核对跨 crate trait / API 变更即可 |
| **共享高危区** | `crates/winc-app/src/app/{input,workspace,settings,lifecycle,terminal,git,editor}`、`crates/winc-app/src/view/{status,workspace,settings}.rs`、`crates/winc-editor`、`crates/winc-config`、`crates/winc-layout`、`crates/winc-i18n`、`crates/winc-keymap` | 高（语义覆盖与大量文本冲突） | 按“上游新结构 + 补回我方薄钩子”解冲突，并做反向 diff 审计 |
| **品牌与发布保护区** | `VERSION`、`README.md`、`README.zh-CN.md`、`xtask/src/{dmg,main,sparkle,icons}.rs`、`xtask/assets/krabo/icon.svg`、`.github/workflows/*` | 极高（直接影响品牌、打包与误触发发布） | 逐项显式保留，禁止 `--theirs` 整文件覆盖 |

长期降本约定：新增 Krabo 定制时尽量放入独立模块，在上游热路径文件中只留“极薄钩子”。

## 二、标准同步流程（6 步）

1. **拉取上游并确认范围（不碰工作区）**
   ```bash
   git fetch upstream
   MERGE_BASE=$(git merge-base main upstream/main)
   git log --first-parent --oneline "$MERGE_BASE"..upstream/main
   git merge-tree --write-tree --name-only main upstream/main | grep '^CONFLICT ' || true
   ```
   - 先确认 `main` 上无未提交修改（或使用独立 worktree），并评估是**整批同步**还是**仅 cherry-pick 高价值独立修复**。
   - 当上游合入了我们暂不依赖的大体系（如代码插件系统）导致冲突剧增时，优先 cherry-pick 独立修复/性能提交，待 Krabo 里程碑收口后再整批合并。

2. **创建隔离同步分支（禁止在 `main` 直接合入）**
   ```bash
   git worktree add ../krabo-upstream-sync -b upstream/YYYY-MM-DD main
   cd ../krabo-upstream-sync
   ```

3. **快照本地改动清单（用于后续反向审计）**
   ```bash
   git diff --name-only "$MERGE_BASE"..main > /tmp/krabo-local-files.txt
   ```

4. **执行合并与冲突解决**
   ```bash
   git merge --no-ff --no-commit upstream/main
   ```
   - **禁止全局 `-X theirs` 或 `-X ours`**。
   - 对明确保留我方状态的文件显式处理：`VERSION`（不得低于当前 Krabo 版本）、`README.md`、`README.zh-CN.md`、`.github/workflows/` 中的仓库守卫。
   - 对共享代码文件（`winc-app` / `winc-editor` / `winc-config` / `winc-layout` / `winc-i18n`），优先采用上游新结构，再把下表中的 Krabo 薄钩子补回，避免强留旧结构导致下次同步雪崩。

5. **运行自动化防丢失守卫与反向 diff 审计**
   ```bash
   # 静态不变量 + 冲突标记 + 反向 diff 审计（疑似被上游静默覆盖的文件）
   bash scripts/check-upstream-sync.sh --base "$MERGE_BASE" --upstream upstream/main
   ```
   - 若脚本报 `FAIL`：逐项修复后再进入编译测试。
   - 若脚本列出“本地改动相对 upstream 消失”的文件：逐个执行
     ```bash
     git diff "$MERGE_BASE"..main -- <file>
     git diff upstream/main..HEAD -- <file>
     ```
     确认是“上游已原生合入/重构等价替代”还是“被误覆盖丢失”。

6. **完成回归门禁并人工冒烟后，再合回 `main`**
   - 同步完成后在分支上提交 merge commit（建议格式：`merge: sync upstream/main (<version>, <short-sha>)`），审查通过后合回 `main`。

## 三、Krabo 必保不变量清单（与守卫脚本一一对应）

| 类别 | 关键文件 | 必须保留的锚点 / 行为 | 丢失后果 |
| --- | --- | --- | --- |
| **CI 与发布保护** | `.github/workflows/ci.yml` | `branches: [main, dev]` | `main` 日常 CI 失效 |
| **CI 与发布保护** | `.github/workflows/pull-request-checks.yml` | `github.repository != 'iwho/krabo'`（`source` 与 `version` 均保留） | 日常 `main` PR 被发布规则拦截 |
| **CI 与发布保护** | `.github/workflows/release-tag.yml`、`release.yml`、`release-arch-repo.yml`、`pull-requests.yml`、`labels.yml`、`issue-triage.yml` | `github.repository == 'DEEIX-AI/Winc'` | 在 `iwho/krabo` 误打标签、误触发发布或机器人脚本 |
| **CI 与发布保护** | `.github/workflows/agent-ci.yml` | `branches: [winc-agent, agent]` | Agent 专用 CI 触发条件被破坏 |
| **版本与品牌隔离** | `VERSION` | 与同步前 `main` 一致（当前 `0.5.0`，禁止回退到上游 `0.4.x`） | 版本号倒退、更新检查/打包名错乱 |
| **版本与品牌隔离** | `crates/winc-layout/src/settings/about.rs` | `KRABO_PRODUCT_NAME`、`AboutBrand::Krabo` | 菜单/About/版本报告退回 Winc 品牌 |
| **版本与品牌隔离** | `crates/winc-app/src/app/settings/about.rs` | `KRABO_ICON`、`AboutBrand::Krabo` | About 页图标与品牌展示丢失 |
| **打包与图标** | `xtask/src/dmg.rs` | `APP_PACKAGE = "winc-ade"`、`KRABO_EXECUTABLE = "krabo"`、`Krabo.app`、`dev.krabo.app`、`xtask/assets/krabo/icon.svg` | 本地 `cargo xtask app/dmg` 打包目标错乱 |
| **打包与图标** | `xtask/src/main.rs` | `krabo-icon`、`krabo-ico` 子命令 | Krabo 图标生成命令丢失 |
| **工作区与核心 crate** | `Cargo.toml` | `winc-ade-app`、`winc-ade-runtime`、`winc-agent`、`winc-proxy` 均在 workspace | ADE、Agent 运行时或代理脱离构建 |
| **代理注入链路** | `crates/winc-proxy/src/{lib,bridge,system}.rs` + `crates/winc-editor/src/lib.rs` | `ProxyPolicy`、`StatusSnapshot`、`Bridge`、`socks5_probe`、`pub use winc_proxy as proxy;` | SSH SOCKS5 隧道/HTTP 桥接与代理检测失效 |
| **代理状态栏钩子** | `crates/winc-app/src/view/status.rs` | `winc_editor::proxy::status()` | 状态栏代理状态图标丢失 |
| **Agent/ADE 钩子** | `crates/winc-app/src/app/agent/{panel,composer,events/session}.rs` | `ends_with_ade_confirm_question`、`dismiss_current_ade_confirm`、`skip_permissions` | 实施确认弹窗或派工权限隔离失效 |
| **配置与语言键** | `crates/winc-config/src/config/fields.rs` | `agent_enabled`、`agent_read_only_while_open`、`agent_expand_process`、`agent_show_pet`、`agent_stall_timeout`、`agent_content_max_width`、`agent_client_order`、`agent_executable` | 已有用户配置被忽略或重置 |

> 注：如果未来合法地重命名或迁移了上述锚点，须同步更新 [`scripts/check-upstream-sync.sh`](../../scripts/check-upstream-sync.sh) 与本表。

## 四、回归门禁

### 自动验证（提交前必跑）

```bash
# 1. Krabo 防丢失守卫（加 --strict 可在疑似静默覆盖时返回非零）
bash scripts/check-upstream-sync.sh --base "$MERGE_BASE" --upstream upstream/main

# 2. 编译与核心单测
cargo check --workspace --all-targets
cargo test -p winc-ade-runtime -p winc-ade-app -p winc-agent -p winc-config -p winc-i18n -p winc-layout
cargo test -p winc-proxy
cargo test -p winc-editor git::worktree
cargo test -p winc-app about

# 3. 架构文档与边界检查
cargo xtask docs --check
cargo xtask boundary --scope agent --strict
```

> 若本次同步确实需要改动共享层适配器，按需在审查后使用 `cargo xtask boundary --scope agent --allow-adapter` 或 `--allow-cross-crate`。
> 若上游改动了 `Cargo.toml` / `Cargo.lock`，同步核查本机 `rustc --version` 是否满足 `workspace.package.rust-version`。

### 人工冒烟清单（5 分钟必点）

- [ ] 菜单栏、About 页、复制版本信息、欢迎页均显示 **Krabo** 与 Krabo 01 图标
- [ ] 状态栏设置旁显示代理状态图标，代理就绪后 Agent 可自动重试连接
- [ ] 终端与 Agent 均能继承当前代理策略/环境变量
- [ ] 设置页中 AI 线程标题分组与 Agent 配置项正常读写，重启后不丢
- [ ] ADE 面板、Bot 仓库徽章、worktree 树、实施确认弹窗、派工权限隔离正常
- [ ] `cargo xtask app --no-build` 或打包流程仍指向 `Krabo.app` / `dev.krabo.app` / `krabo`
- [ ] `VERSION` 未被回退，`.github/workflows/*` 未丢失 `iwho/krabo` 豁免与 `DEEIX-AI/Winc` 守卫

## 五、禁止项

- 禁止将未审查的上游提交直接合入或推入 `main`。
- 禁止在合并冲突中使用全局 `-X theirs` 或 `-X ours`。
- 禁止忽略 `scripts/check-upstream-sync.sh` 报出的 `FAIL` 或未核实的反向 diff 疑似覆盖项。
- 禁止在未运行 `cargo xtask boundary` 和人工冒烟的情况下将同步分支合入 `main`。
