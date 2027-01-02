#!/usr/bin/env bash
# Krabo 上游同步防丢失守卫脚本（只读检查，不修改工作区）。
#
# 用法：
#   bash scripts/check-upstream-sync.sh
#   bash scripts/check-upstream-sync.sh --base <merge-base> --upstream <upstream-ref> [--local <pre-sync-ref>] [--strict] [--expected-version <ver>]
#
# 参数：
#   --base <ref>             同步前 main 与 upstream 的 merge-base（可选；与 --upstream 同时提供时启用反向 diff 审计）
#   --upstream <ref>         上游分支引用（如 upstream/main）
#   --local <ref>            同步前的本地基线分支或提交（默认 main）
#   --expected-version <ver> 期望保留的 VERSION 值（默认在提供 --upstream 时校验与上游不同）
#   --strict                 将反向 diff 审计的 WARN（疑似被静默覆盖文件）也视为失败（exit 1）

set -euo pipefail

BASE_REF=""
UPSTREAM_REF=""
LOCAL_REF="main"
STRICT=0
EXPECTED_VERSION=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --base)
      BASE_REF="${2:-}"
      shift 2
      ;;
    --upstream)
      UPSTREAM_REF="${2:-}"
      shift 2
      ;;
    --local)
      LOCAL_REF="${2:-}"
      shift 2
      ;;
    --expected-version)
      EXPECTED_VERSION="${2:-}"
      shift 2
      ;;
    --strict)
      STRICT=1
      shift
      ;;
    -h|--help)
      sed -n '2,14p' "$0"
      exit 0
      ;;
    *)
      echo "未知参数: $1" >&2
      exit 2
      ;;
  esac
done

REPO_ROOT="$(git rev-parse --show-toplevel)"
cd "$REPO_ROOT"

FAIL=0
WARN=0

pass() {
  printf '[PASS] %s\n' "$1"
}

warn() {
  printf '[WARN] %s\n' "$1"
  WARN=$((WARN + 1))
}

fail() {
  printf '[FAIL] %s\n' "$1"
  FAIL=$((FAIL + 1))
}

require_file() {
  local file="$1"
  if [[ -f "$file" ]]; then
    pass "文件存在: $file"
  else
    fail "缺少关键文件: $file"
  fi
}

require_dir() {
  local dir="$1"
  if [[ -d "$dir" ]]; then
    pass "目录存在: $dir"
  else
    fail "缺少关键目录: $dir"
  fi
}

require_pattern() {
  local file="$1"
  local pattern="$2"
  local desc="$3"
  if [[ ! -f "$file" ]]; then
    fail "${desc}（文件不存在: ${file}）"
    return
  fi
  if grep -Eq -- "$pattern" "$file"; then
    pass "$desc"
  else
    fail "${desc}（未在 $file 找到匹配: ${pattern}）"
  fi
}

require_count() {
  local file="$1"
  local pattern="$2"
  local min_count="$3"
  local desc="$4"
  if [[ ! -f "$file" ]]; then
    fail "${desc}（文件不存在: ${file}）"
    return
  fi
  local got
  got="$(grep -Ec -- "$pattern" "$file" || true)"
  if [[ "$got" -ge "$min_count" ]]; then
    pass "${desc}（匹配 $got >= ${min_count}）"
  else
    fail "${desc}（在 $file 仅匹配 $got < $min_count: ${pattern}）"
  fi
}

echo "=== 1. 未解决冲突标记检查 ==="
UNMERGED="$(git ls-files -u)"
if [[ -n "$UNMERGED" ]]; then
  fail "Git 暂存区存在未解决的冲突条目（前 20 条）："
  printf '%s\n' "$UNMERGED" | head -n 20
else
  pass "Git 暂存区无未解决冲突条目"
fi

CONFLICT_TMP="$(mktemp)"
if git grep -nE '^(<<<<<<< |=======$|>>>>>>> )' -- . \
  ':!docs/architecture/upstream-sync.md' \
  ':!scripts/check-upstream-sync.sh' \
  ':!crates/winc-editor/src/git/merge/tests.rs' >"$CONFLICT_TMP" 2>/dev/null; then
  fail "检测到未解决的 Git 冲突标记（前 20 条）："
  head -n 20 "$CONFLICT_TMP"
else
  pass "无未解决的 Git 冲突标记"
fi
rm -f "$CONFLICT_TMP"

echo
echo "=== 2. CI 与上游发布保护守卫 ==="
require_count ".github/workflows/ci.yml" 'branches:[[:space:]]*\[main,[[:space:]]*dev\]' 2 "ci.yml 同时监听 [main, dev]"
require_count ".github/workflows/pull-request-checks.yml" "github\.repository != 'iwho/krabo'" 2 "pull-request-checks.yml 对 iwho/krabo 跳过 source 与 version 检查"
require_pattern ".github/workflows/release-tag.yml" "github\.repository == 'DEEIX-AI/Winc'" "release-tag.yml 保留 DEEIX-AI/Winc 守卫"
require_pattern ".github/workflows/release.yml" "github\.repository == 'DEEIX-AI/Winc'" "release.yml 保留 DEEIX-AI/Winc 守卫"
require_pattern ".github/workflows/release-arch-repo.yml" "github\.repository == 'DEEIX-AI/Winc'" "release-arch-repo.yml 保留 DEEIX-AI/Winc 守卫"
require_pattern ".github/workflows/pull-requests.yml" "github\.repository == 'DEEIX-AI/Winc'" "pull-requests.yml 保留 DEEIX-AI/Winc 守卫"
require_pattern ".github/workflows/labels.yml" "github\.repository == 'DEEIX-AI/Winc'" "labels.yml 保留 DEEIX-AI/Winc 守卫"
require_pattern ".github/workflows/issue-triage.yml" "github\.repository == 'DEEIX-AI/Winc'" "issue-triage.yml 保留 DEEIX-AI/Winc 守卫"
require_count ".github/workflows/agent-ci.yml" 'branches:[[:space:]]*\[winc-agent,[[:space:]]*agent\]' 2 "agent-ci.yml 保留 [winc-agent, agent] 触发分支"

echo
echo "=== 3. 版本、品牌与打包不变量 ==="
require_file "VERSION"
if [[ -f "VERSION" ]]; then
  CURRENT_VERSION="$(tr -d '[:space:]' < VERSION)"
  if [[ -n "$EXPECTED_VERSION" ]]; then
    if [[ "$CURRENT_VERSION" == "$EXPECTED_VERSION" ]]; then
      pass "VERSION 保持期望值 $EXPECTED_VERSION"
    else
      fail "VERSION 发生变化：当前 ${CURRENT_VERSION}，期望 $EXPECTED_VERSION"
    fi
  elif [[ -n "$UPSTREAM_REF" ]] && git rev-parse --verify "$UPSTREAM_REF:VERSION" >/dev/null 2>&1; then
    UPSTREAM_VERSION="$(git show "$UPSTREAM_REF:VERSION" | tr -d '[:space:]')"
    if [[ "$CURRENT_VERSION" == "$UPSTREAM_VERSION" ]]; then
      fail "VERSION 与上游 $UPSTREAM_REF 完全一致（${CURRENT_VERSION}），疑似覆盖了 Krabo 版本号"
    else
      pass "VERSION ($CURRENT_VERSION) 未被上游 ($UPSTREAM_VERSION) 覆盖"
    fi
  else
    pass "VERSION 当前为 ${CURRENT_VERSION}（可用 --expected-version 严格比对）"
  fi
fi

require_file "xtask/assets/krabo/icon.svg"
require_pattern "xtask/src/dmg.rs" 'APP_PACKAGE: &str = "winc-ade"' "xtask/src/dmg.rs 保持 APP_PACKAGE = winc-ade"
require_pattern "xtask/src/dmg.rs" 'KRABO_EXECUTABLE: &str = "krabo"' "xtask/src/dmg.rs 保持 KRABO_EXECUTABLE = krabo"
require_pattern "xtask/src/dmg.rs" 'app_bundle_name:[[:space:]]*"Krabo\.app"' "xtask/src/dmg.rs 保持 Krabo.app"
require_pattern "xtask/src/dmg.rs" 'bundle_id:[[:space:]]*"dev\.krabo\.app"' "xtask/src/dmg.rs 保持 dev.krabo.app"
require_pattern "xtask/src/dmg.rs" 'xtask/assets/krabo/icon\.svg' "xtask/src/dmg.rs 使用 Krabo 图标源"
require_pattern "xtask/src/main.rs" 'Some\("krabo-icon"\)' "xtask/src/main.rs 保留 krabo-icon 子命令"
require_pattern "xtask/src/main.rs" 'Some\("krabo-ico"\)' "xtask/src/main.rs 保留 krabo-ico 子命令"
require_pattern "crates/winc-layout/src/settings/about.rs" 'KRABO_PRODUCT_NAME' "winc-layout 保留 KRABO_PRODUCT_NAME"
require_pattern "crates/winc-layout/src/settings/about.rs" 'AboutBrand::Krabo' "winc-layout 保留 AboutBrand::Krabo"
require_pattern "crates/winc-app/src/app/settings/about.rs" 'KRABO_ICON' "winc-app About 保留 KRABO_ICON"
require_pattern "crates/winc-app/src/app/settings/about.rs" 'AboutBrand::Krabo' "winc-app About 保留 AboutBrand::Krabo"

echo
echo "=== 4. 核心 crate、代理链路与 ADE/Agent 钩子 ==="
require_dir "crates/winc-ade"
require_dir "crates/winc-ade-app"
require_dir "crates/winc-ade-runtime"
require_dir "crates/winc-agent"
require_dir "crates/winc-proxy"
require_pattern "Cargo.toml" 'winc-ade-app[[:space:]]*=' "Cargo.toml 保留 winc-ade-app"
require_pattern "Cargo.toml" 'winc-ade-runtime[[:space:]]*=' "Cargo.toml 保留 winc-ade-runtime"
require_pattern "Cargo.toml" 'winc-agent[[:space:]]*=' "Cargo.toml 保留 winc-agent"
require_pattern "Cargo.toml" 'winc-proxy[[:space:]]*=' "Cargo.toml 保留 winc-proxy"

require_file "crates/winc-proxy/src/system.rs"
require_pattern "crates/winc-proxy/src/lib.rs" 'pub enum ProxyPolicy' "proxy 保留 ProxyPolicy"
require_pattern "crates/winc-proxy/src/lib.rs" 'pub struct StatusSnapshot' "proxy 保留 StatusSnapshot"
require_pattern "crates/winc-proxy/src/bridge.rs" 'struct Bridge' "proxy 保留 HTTP Bridge"
require_pattern "crates/winc-proxy/src/bridge.rs" 'fn socks5_probe' "proxy 保留 socks5_probe"
require_pattern "crates/winc-editor/src/lib.rs" 'pub use winc_proxy as proxy;' "winc-editor 保留 proxy 重导出"
require_pattern "crates/winc-app/src/view/status.rs" 'winc_editor::proxy::status\(\)' "状态栏保留代理状态图标入口"

require_pattern "crates/winc-app/src/app/agent/panel.rs" 'ends_with_ade_confirm_question' "Agent 面板保留 ADE 确认弹窗检测"
require_pattern "crates/winc-app/src/app/agent/composer.rs" 'dismiss_current_ade_confirm' "Agent 输入框保留 ADE 确认弹窗关闭钩子"
require_pattern "crates/winc-app/src/app/agent/events/session.rs" 'skip_permissions' "Agent 会话保留 skip_permissions 隔离逻辑"

for field in \
  agent_enabled \
  agent_read_only_while_open \
  agent_expand_process \
  agent_show_pet \
  agent_stall_timeout \
  agent_content_max_width \
  agent_client_order \
  agent_executable; do
  require_pattern "crates/winc-config/src/config/fields.rs" "$field" "winc-config 保留字段 $field"
done

echo
echo "=== 5. 反向 diff 审计（防静默覆盖） ==="
if [[ -n "$BASE_REF" && -n "$UPSTREAM_REF" ]]; then
  if ! git rev-parse --verify "$BASE_REF" >/dev/null 2>&1; then
    fail "无效的 --base 引用: $BASE_REF"
  elif ! git rev-parse --verify "$UPSTREAM_REF" >/dev/null 2>&1; then
    fail "无效的 --upstream 引用: $UPSTREAM_REF"
  elif ! git rev-parse --verify "$LOCAL_REF" >/dev/null 2>&1; then
    fail "无效的 --local 引用: $LOCAL_REF"
  else
    LOCAL_CHANGED="$(git diff --name-only "$BASE_REF".."$LOCAL_REF")"
    MISSING_COUNT=0
    TOTAL_LOCAL=0
    MISSING_LIST=""
    while IFS= read -r file; do
      [[ -z "$file" ]] && continue
      TOTAL_LOCAL=$((TOTAL_LOCAL + 1))
      # 比较当前工作区（HEAD + 未提交暂存/修改）与 upstream：
      # 若该文件在 base..local 被 Krabo 改过，但在 upstream..worktree 没有任何差异，
      # 说明可能被上游同名文件/冲突选择给静默覆盖掉了。
      if git diff --quiet "$UPSTREAM_REF" -- "$file" 2>/dev/null; then
        MISSING_COUNT=$((MISSING_COUNT + 1))
        MISSING_LIST+="${file}"$'\n'
      fi
    done <<< "$LOCAL_CHANGED"

    if [[ "$MISSING_COUNT" -eq 0 ]]; then
      pass "反向 diff 审计：$BASE_REF..$LOCAL_REF 的 $TOTAL_LOCAL 个本地改动文件在相对 $UPSTREAM_REF 时均保留差异"
    else
      warn "反向 diff 审计：发现 $MISSING_COUNT / $TOTAL_LOCAL 个本地改动文件与 $UPSTREAM_REF 完全一致（疑似被覆盖，请人工确认是否上游已等价合入）"
      printf '%s' "$MISSING_LIST" | head -n 40 | sed 's/^/  - /'
      if [[ "$MISSING_COUNT" -gt 40 ]]; then
        printf '  ... 其余 %d 个文件未展开\n' "$((MISSING_COUNT - 40))"
      fi
    fi
  fi
else
  echo "[SKIP] 未同时指定 --base 与 --upstream，跳过反向 diff 审计"
fi

echo
echo "=== 汇总 ==="
echo "FAIL=$FAIL WARN=$WARN"
if [[ "$FAIL" -gt 0 ]]; then
  exit 1
fi
if [[ "$STRICT" -eq 1 && "$WARN" -gt 0 ]]; then
  exit 1
fi
exit 0
