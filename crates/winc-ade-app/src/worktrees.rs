//! 工作树刷新对账、临时工作树生命周期、会话 tab 选择与未读收件箱辅助。

use super::*;

pub(crate) const TEMP_WT_HIDE_SECS: u64 = 5 * 60;
pub(crate) const TEMP_WT_DELETE_SECS: u64 = 24 * 60 * 60;
pub(crate) const TEMP_WT_CHECK_INTERVAL_SECS: u64 = 15;
pub(crate) const TEMP_WT_DELETE_RETRY_SECS: u64 = 10 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TempWorktreeAction {
    Hide { repo: PathBuf, worktree: PathBuf },
    Delete { repo: PathBuf, worktree: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TempWorktreeMeta {
    pub(crate) repo: PathBuf,
    pub(crate) from_bot: Option<String>,
}

pub(crate) type AgentScopeKey = (PathBuf, Option<String>);

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SessionTabScope {
    Bot(String),
    Worktree(PathBuf),
}

pub(crate) struct SessionTabId {
    pub(crate) worktree: PathBuf,
    pub(crate) backend_key: String,
    pub(crate) session_id: String,
}

impl SessionTabId {
    pub(crate) fn matches(&self, worktree: &Path, backend_key: &str, session_id: &str) -> bool {
        self.worktree == worktree
            && self.backend_key == backend_key
            && self.session_id == session_id
    }
}

pub(crate) struct DispatchSourceTab {
    pub(crate) bot_id: String,
    pub(crate) worktree: PathBuf,
    pub(crate) backend_key: String,
    pub(crate) session_id: String,
}

pub(crate) fn resolve_dispatch_source_tab<'a>(
    target: Option<&DispatchSourceTab>,
    bot_id: &str,
    sessions: &'a [ShellAgentSession],
) -> Option<&'a ShellAgentSession> {
    let target = target.filter(|t| t.bot_id == bot_id)?;
    sessions.iter().find(|s| {
        s.bot_id.as_deref() == Some(bot_id)
            && s.id == target.session_id
            && s.worktree == target.worktree
            && s.backend_key == target.backend_key
    })
}

pub(crate) fn compute_temp_worktrees(
    dispatches: &[winc_ade_runtime::DispatchRecord],
) -> BTreeMap<PathBuf, TempWorktreeMeta> {
    let mut map = BTreeMap::new();
    let mut bot_updated_at = BTreeMap::new();
    for d in dispatches {
        if d.worktree.as_os_str().is_empty() || draw::same_path(&d.worktree, &d.repo) {
            continue;
        }
        let meta = map
            .entry(d.worktree.clone())
            .or_insert_with(|| TempWorktreeMeta {
                repo: d.repo.clone(),
                from_bot: None,
            });
        if let Some(bot_id) = d
            .from_bot
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            && bot_updated_at
                .get(&d.worktree)
                .is_none_or(|&ts| d.updated_at > ts)
        {
            meta.from_bot = Some(bot_id.to_owned());
            bot_updated_at.insert(d.worktree.clone(), d.updated_at);
        }
    }
    map
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate_temp_worktree_actions(
    temp_worktrees: &BTreeMap<PathBuf, TempWorktreeMeta>,
    dispatches: &[winc_ade_runtime::DispatchRecord],
    runtime_sessions: &[winc_ade_runtime::SessionRecord],
    live_sessions: &[ShellAgentSession],
    visible_worktrees: &BTreeMap<PathBuf, Vec<PathBuf>>,
    last_interaction_at: &BTreeMap<PathBuf, u64>,
    delete_attempted_at: &BTreeMap<PathBuf, u64>,
    active_worktree: Option<&Path>,
    now: u64,
) -> Vec<TempWorktreeAction> {
    let mut actions = Vec::new();
    for (wt, meta) in temp_worktrees {
        let repo = &meta.repo;
        if active_worktree.is_some_and(|active| draw::same_path(active, wt)) {
            continue;
        }
        let mut has_active_dispatch = false;
        let mut last_activity = 0u64;
        for d in dispatches {
            if !draw::same_path(&d.worktree, wt) {
                continue;
            }
            if !matches!(
                d.status,
                winc_ade_runtime::DispatchStatus::Completed
                    | winc_ade_runtime::DispatchStatus::Failed
            ) {
                has_active_dispatch = true;
                break;
            }
            last_activity = last_activity.max(d.updated_at);
        }
        if has_active_dispatch {
            continue;
        }
        let has_live_activity = live_sessions
            .iter()
            .any(|s| draw::same_path(&s.worktree, wt) && (s.running || s.waiting));
        if has_live_activity {
            continue;
        }
        for s in runtime_sessions {
            if draw::same_path(&s.worktree_path, wt) {
                last_activity = last_activity.max(s.updated_at);
            }
        }
        for (path, &ts) in last_interaction_at {
            if draw::same_path(path, wt) {
                last_activity = last_activity.max(ts);
            }
        }
        if last_activity == 0 {
            continue;
        }
        let idle = now.saturating_sub(last_activity);
        if idle >= TEMP_WT_DELETE_SECS {
            let recently_attempted = delete_attempted_at.iter().any(|(p, &ts)| {
                draw::same_path(p, wt) && now.saturating_sub(ts) < TEMP_WT_DELETE_RETRY_SECS
            });
            if !recently_attempted {
                actions.push(TempWorktreeAction::Delete {
                    repo: repo.clone(),
                    worktree: wt.clone(),
                });
            }
        } else if idle >= TEMP_WT_HIDE_SECS {
            let is_visible = visible_worktrees
                .get(repo)
                .is_some_and(|list| list.iter().any(|p| draw::same_path(p, wt)));
            if is_visible {
                actions.push(TempWorktreeAction::Hide {
                    repo: repo.clone(),
                    worktree: wt.clone(),
                });
            }
        }
    }
    actions
}

pub(crate) fn pick_preferred_session<'a>(
    sessions: impl Iterator<Item = &'a ShellAgentSession>,
) -> Option<&'a ShellAgentSession> {
    sessions.max_by_key(|s| (s.active, s.selected_in_worktree, s.order))
}

pub(crate) fn compute_next_saved_tabs(
    live: &[ShellAgentSession],
    prev_saved: &[SavedAgentTab],
    seen_live_scopes: &mut BTreeSet<AgentScopeKey>,
    restored_scopes: &mut BTreeSet<AgentScopeKey>,
) -> Vec<SavedAgentTab> {
    let mut live_by_scope: BTreeMap<AgentScopeKey, Vec<SavedAgentTab>> = BTreeMap::new();
    for s in live {
        if s.id.is_empty() || s.id.starts_with("__pending__:") {
            continue;
        }
        let scope = (s.worktree.clone(), s.bot_id.clone());
        live_by_scope
            .entry(scope)
            .or_default()
            .push(SavedAgentTab {
                bot_id: s.bot_id.clone(),
                worktree: s.worktree.clone(),
                backend: backend_from_key(s.backend_key),
                session_id: s.id.clone(),
                title: s.title.clone(),
                active: s.selected_in_worktree,
                order: s.order,
            });
    }
    for scope in live_by_scope.keys() {
        seen_live_scopes.insert(scope.clone());
        restored_scopes.insert(scope.clone());
    }
    // 只更新本进程已出现过真实会话的 `(worktree, bot_id)` 作用域，避免同路径另一归属的持久化记录被清空。
    let mut next: Vec<SavedAgentTab> = prev_saved
        .iter()
        .filter(|t| !seen_live_scopes.contains(&(t.worktree.clone(), t.bot_id.clone())))
        .cloned()
        .collect();
    for (_scope, mut items) in live_by_scope {
        items.sort_by(|a, b| {
            a.order
                .cmp(&b.order)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        next.extend(items);
    }
    next.sort_by(|a, b| {
        a.order
            .cmp(&b.order)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    next
}

pub(crate) fn merge_display_sessions(
    live: &[ShellAgentSession],
    saved_agent_tabs: &[SavedAgentTab],
    seen_live_scopes: &BTreeSet<AgentScopeKey>,
) -> Vec<ShellAgentSession> {
    let mut out = live.to_vec();
    for saved in saved_agent_tabs {
        if seen_live_scopes.contains(&(saved.worktree.clone(), saved.bot_id.clone())) {
            continue;
        }
        out.push(ShellAgentSession {
            bot_id: saved.bot_id.clone(),
            dispatch_id: None,
            worktree: saved.worktree.clone(),
            backend_key: saved.backend.key(),
            id: saved.session_id.clone(),
            title: saved.title.clone(),
            active: false,
            selected_in_worktree: saved.active,
            completed_at: None,
            running: false,
            waiting: false,
            failed: false,
            error_code: None,
            retry_at: None,
            order: saved.order,
        });
    }
    out
}

pub(crate) fn sync_visible_worktrees_from_snapshot(
    local: &mut BTreeMap<PathBuf, Vec<PathBuf>>,
    previous: &BTreeMap<PathBuf, Vec<PathBuf>>,
    current: &BTreeMap<PathBuf, Vec<PathBuf>>,
) {
    for (repo, saved_list) in current {
        match local.get_mut(repo) {
            None => {
                local.insert(repo.clone(), saved_list.clone());
            }
            Some(entry) => {
                if let Some(prev_list) = previous.get(repo) {
                    for path in saved_list {
                        if !prev_list.iter().any(|p| draw::same_path(p, path))
                            && !entry.iter().any(|p| draw::same_path(p, path))
                        {
                            entry.push(path.clone());
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn reconcile_refreshed_worktrees(
    visible_worktrees: &mut BTreeMap<PathBuf, Vec<PathBuf>>,
    repo: &PathBuf,
    prev_wts: Option<&[WorktreeRecord]>,
    current_wts: &[WorktreeRecord],
    sessions: &[SessionRecord],
) -> (bool, BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
    let registered = |path: &PathBuf| {
        draw::same_path(path, repo) || current_wts.iter().any(|wt| draw::same_path(&wt.path, path))
    };
    let mut removed = BTreeSet::new();
    let mut added = BTreeSet::new();
    if let Some(old) = prev_wts {
        removed.extend(
            old.iter()
                .filter(|wt| !registered(&wt.path))
                .map(|wt| wt.path.clone()),
        );
    }
    let mut changed = false;
    if !visible_worktrees.contains_key(repo) {
        let mut list = vec![repo.clone()];
        for s in sessions {
            if draw::same_path(&s.project_root, repo)
                && !list.iter().any(|p| draw::same_path(p, &s.worktree_path))
            {
                list.push(s.worktree_path.clone());
            }
        }
        list.retain(registered);
        visible_worktrees.insert(repo.clone(), list);
        changed = true;
    } else if let Some(entry) = visible_worktrees.get_mut(repo) {
        let before = entry.len();
        entry.retain(|path| {
            if registered(path) {
                return true;
            }
            removed.insert(path.clone());
            false
        });
        if entry.len() != before {
            changed = true;
        }
        if let Some(old) = prev_wts {
            // 仅剩主工作树时 git.worktrees() 可能返回空列表，主仓库本身始终视为已存在。
            let was_registered = |path: &PathBuf| {
                draw::same_path(path, repo)
                    || old.iter().any(|prev| draw::same_path(&prev.path, path))
            };
            for wt in current_wts {
                if !was_registered(&wt.path) {
                    added.insert(wt.path.clone());
                    if !entry.iter().any(|p| draw::same_path(p, &wt.path)) {
                        entry.push(wt.path.clone());
                        changed = true;
                    }
                }
            }
        }
    }
    (changed, removed, added)
}

pub(crate) fn apply_refreshed_worktree_expansion(
    expanded_worktrees: &mut BTreeSet<PathBuf>,
    auto_expanded_running: &mut BTreeSet<PathBuf>,
    nav_tree_prefs: &nav_tree_prefs::NavTreePrefs,
    removed: &BTreeSet<PathBuf>,
    added: &BTreeSet<PathBuf>,
) {
    for path in removed {
        expanded_worktrees.retain(|p| !draw::same_path(p, path));
        auto_expanded_running.retain(|p| !draw::same_path(p, path));
    }
    for path in added {
        if nav_tree_prefs.worktree_expanded(path) == Some(true)
            && !expanded_worktrees.iter().any(|p| draw::same_path(p, path))
        {
            expanded_worktrees.insert(path.clone());
        }
    }
}

pub(crate) fn poll_host_dispatches_on(
    runtime: &mut RuntimeClient,
    active_host_dispatches: &mut BTreeMap<String, DispatchTrack>,
    live: &[ShellAgentSession],
) {
    let mut updates = Vec::new();
    for (dispatch_id, track) in active_host_dispatches.iter_mut() {
        if track.reported_terminal {
            continue;
        }
        let Some(session) = live
            .iter()
            .find(|s| s.dispatch_id.as_deref() == Some(dispatch_id.as_str()))
        else {
            continue;
        };
        if session.running {
            track.last_running = true;
        }
        let provider_id = (!session.id.starts_with("__pending__:")).then(|| session.id.clone());
        let from = track.from_bot.as_deref().unwrap_or("Bot");
        if session.failed && !track.last_failed {
            track.last_failed = true;
            track.reported_terminal = true;
            let error_code = session
                .error_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let retry_at = if error_code.as_deref() == Some("quota_exceeded") {
                session
                    .retry_at
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            } else {
                None
            };
            let summary = match (error_code.as_deref(), retry_at.as_deref()) {
                (Some("quota_exceeded"), Some(hint)) => t!(
                    "ade-dispatch-summary-failed-quota",
                    id = dispatch_id.as_str(),
                    from = from,
                    hint = hint,
                    branch = track.branch.as_str(),
                ),
                (Some(code), _) => t!(
                    "ade-dispatch-summary-failed-code",
                    id = dispatch_id.as_str(),
                    from = from,
                    code = code,
                    branch = track.branch.as_str(),
                ),
                (None, _) => t!(
                    "ade-dispatch-summary-failed",
                    id = dispatch_id.as_str(),
                    from = from,
                    branch = track.branch.as_str(),
                ),
            };
            updates.push((
                dispatch_id.clone(),
                winc_ade_runtime::DispatchStatus::Failed,
                summary,
                provider_id,
                error_code,
                retry_at,
            ));
        } else if track.last_running && !session.running && !session.waiting {
            track.reported_terminal = true;
            updates.push((
                dispatch_id.clone(),
                winc_ade_runtime::DispatchStatus::Completed,
                t!(
                    "ade-dispatch-summary-completed",
                    id = dispatch_id.as_str(),
                    from = from,
                    branch = track.branch.as_str(),
                ),
                provider_id,
                None,
                None,
            ));
        }
    }
    for (dispatch_id, status, summary, provider_session_id, error_code, retry_at) in updates {
        let _ = runtime.send(RuntimeCommand::UpdateDispatchStatus {
            dispatch_id,
            status,
            summary: Some(summary),
            provider_session_id,
            error_code,
            retry_at,
        });
    }
}

/// 当工作树出现运行中或等待中的会话时自动展开一次，且用户手动折叠后不会在同一轮运行期间被强行弹回。
pub(crate) fn sync_auto_expanded_worktrees(
    expanded_worktrees: &mut BTreeSet<PathBuf>,
    auto_expanded_running: &mut BTreeSet<PathBuf>,
    sessions: &[ShellAgentSession],
) {
    let active_worktrees: Vec<&Path> = sessions
        .iter()
        .filter(|s| s.bot_id.is_none() && (s.running || s.waiting))
        .map(|s| s.worktree.as_path())
        .collect();
    auto_expanded_running.retain(|wt| {
        active_worktrees
            .iter()
            .any(|active| draw::same_path(wt, active))
    });
    for wt in active_worktrees {
        if !auto_expanded_running
            .iter()
            .any(|seen| draw::same_path(seen, wt))
        {
            auto_expanded_running.insert(wt.to_path_buf());
            if !expanded_worktrees
                .iter()
                .any(|open| draw::same_path(open, wt))
            {
                expanded_worktrees.insert(wt.to_path_buf());
            }
        }
    }
}

pub(crate) fn collect_unread_inbox_ids(inbox: &[winc_ade_runtime::InboxItem]) -> Vec<String> {
    inbox
        .iter()
        .filter(|item| item.state == winc_ade_runtime::InboxState::Unread)
        .map(|item| item.id.clone())
        .collect()
}
