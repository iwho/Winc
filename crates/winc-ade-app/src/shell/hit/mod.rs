//! `HitTarget` 穷尽路由与各领域点击处理分发。

use crate::*;

mod bot_panel;
mod modals;
mod nav;
mod session;

impl WincAdeShell {
    pub(crate) fn handle_hit(&mut self, target: HitTarget, ctx: &mut HostContext<'_>) {
        if !matches!(target, HitTarget::OpenBotFile(_)) {
            self.home_tree.pending = None;
        }
        if !matches!(target, HitTarget::HomeApply | HitTarget::HomeInput) {
            self.home_tree.edit = None;
            if self.focus == FocusTarget::HomeName {
                self.focus = FocusTarget::None;
            }
        }
        // Snapshot the outgoing selection before the host applies the click action.
        self.remember_foreground_session(ctx.agent_sessions);
        let ordinary_path = match &target {
            HitTarget::SelectWorktree(_, path)
            | HitTarget::NewSessionInProject(path)
            | HitTarget::NewSessionInWorktreeWithBackend { worktree: path, .. } => Some(path),
            _ => None,
        };
        if ordinary_path.is_some_and(|path| self.is_bot_home(path)) {
            ctx.actions
                .notices
                .push(t!("ade-nav-open-bot-home-only-from-bot").to_owned());
            return;
        }
        match target {
            target @ (
            HitTarget::AddProject
            | HitTarget::NewSession
            | HitTarget::FocusSearch
            | HitTarget::ToggleSearch
            | HitTarget::ClearSearch
            | HitTarget::ToggleBotsSection
            | HitTarget::AddBotSession(_)
            | HitTarget::ToggleBot(_)
            | HitTarget::OpenDispatchBot { .. }
            | HitTarget::OpenBot(_)
            | HitTarget::ToggleProjectsSection
            | HitTarget::NewSessionInProject(_)
            | HitTarget::ToggleWorktreeClientPicker(_, _)
            | HitTarget::NewSessionInWorktreeWithBackend { .. }
            | HitTarget::NewSessionWithBackend(_)
            | HitTarget::ToggleWorktreeMenu(_)
            | HitTarget::ToggleWorktreeVisibility(_, _)
            | HitTarget::SetProjectBackend { .. }
            | HitTarget::ToggleWorktreeSessions(_)
            | HitTarget::ToggleWorktreeInput(_)
            | HitTarget::SelectExternalWorkspace
            | HitTarget::ToggleExternalWorkspace
            | HitTarget::OpenExternalFile(_)
            | HitTarget::CloseExternalFile(_)
            | HitTarget::CloseExternalWorkspace
            | HitTarget::SelectView(_)
            | HitTarget::ToggleProject(_)
            | HitTarget::RefreshWorktrees(_)
            | HitTarget::FocusWorktreeInput
            | HitTarget::CreateWorktree(_)
            | HitTarget::SelectWorktree(_, _)
            | HitTarget::RequestRemoveWorktree(_, _)
            | HitTarget::ConfirmRemoveWorktree { .. }
            | HitTarget::CancelRemoveWorktree
            ) => self.handle_nav_hit(target, ctx),
            target @ (
            HitTarget::ToggleBotPanel
            | HitTarget::SelectToolsView(_)
            | HitTarget::OpenBotPanel(_)
            | HitTarget::ToggleScheduleEnabled { .. }
            | HitTarget::RunScheduleNow { .. }
            | HitTarget::DeleteSchedule { .. }
            | HitTarget::RefreshSchedules
            | HitTarget::DeliverySetting(_)
            | HitTarget::ApprovePlan(_, _)
            | HitTarget::AcceptDelivery(_, _)
            | HitTarget::Deliver(_, _, _)
            | HitTarget::DismissDelivery(_, _)
            | HitTarget::RestoreDelivery(_)
            | HitTarget::ShowBotItem(_)
            | HitTarget::ShowBotSchedule(_)
            | HitTarget::SelectBotPanelTab(_)
            | HitTarget::CloseBotPanel
            | HitTarget::SelectBotPanelBot(_)
            | HitTarget::ToggleBotItemSectionDone
            | HitTarget::ToggleBotItemActionComplete(_)
            | HitTarget::ToggleBotItemActionReassign(_)
            | HitTarget::CompleteBotItem { .. }
            | HitTarget::ReassignBotItem { .. }
            | HitTarget::DeliveryDiff(_)
            | HitTarget::JumpBotItemWorktree(_)
            | HitTarget::HomeRefresh
            | HitTarget::HomeCancel
            | HitTarget::HomeInput
            | HitTarget::HomeEdit(_, _)
            | HitTarget::HomeApply
            | HitTarget::HomeEditor(_)
            | HitTarget::OpenBotFile(_)
            | HitTarget::CloseBotFilePreview
            | HitTarget::CancelDispatch(_)
            | HitTarget::RetryDispatch(_)
            | HitTarget::OpenBotFolder(_)
            ) => self.handle_bot_panel_hit(target, ctx),
            target @ (
            HitTarget::PickBotsRoot
            | HitTarget::BotSyncUrlInput
            | HitTarget::BotSyncPickFolder
            | HitTarget::BotSyncUseDefaultFolder
            | HitTarget::Maintenance(_)
            | HitTarget::BotSyncToggleAuto
            | HitTarget::BotSyncSave
            | HitTarget::BotSyncCancel
            | HitTarget::RefreshBotsFromRoot
            | HitTarget::AddBot
            | HitTarget::EditBot(_)
            | HitTarget::PickBotAvatar(_)
            | HitTarget::PickBotColor(_)
            | HitTarget::ToggleBotMemory
            | HitTarget::CloseBotMenu
            | HitTarget::CloseBotModal
            | HitTarget::FocusBotName
            | HitTarget::FocusBotPrompt
            | HitTarget::PickBotBackend(_)
            | HitTarget::ClearBotFolder
            | HitTarget::PickBotFolder
            | HitTarget::ConfirmCreateBot
            | HitTarget::DeleteBot(_)
            | HitTarget::ToggleClientPicker
            | HitTarget::ClosePopovers
            | HitTarget::ToggleIpc
            | HitTarget::ToggleTerminal
            | HitTarget::ToggleDiff
            | HitTarget::ToggleEditorMode
            | HitTarget::OpenSettings
            | HitTarget::ToggleProxyMenu
            | HitTarget::ToggleEditorLock
            | HitTarget::ToggleGitBranchPicker
            | HitTarget::ToggleGitPanel
            | HitTarget::ToggleQuotaPopover
            | HitTarget::CloseQuotaPopover
            | HitTarget::RefreshAgentQuotas
            | HitTarget::ConsumeOverlay
            ) => self.handle_modal_hit(target, ctx),
            target @ (
            HitTarget::SelectSession(_)
            | HitTarget::CloseSession(_)
            | HitTarget::SelectAgentSession { .. }
            | HitTarget::CloseAgentSession { .. }
            | HitTarget::Composer
            | HitTarget::SendPrompt
            | HitTarget::StopTurn
            | HitTarget::RespondApproval { .. }
            | HitTarget::AcceptElicitation(_)
            | HitTarget::DeclineElicitation(_)
            | HitTarget::ToggleInboxFilter
            | HitTarget::InboxJumpSession { .. }
            | HitTarget::InboxMarkRead(_)
            | HitTarget::InboxMarkAllRead
            | HitTarget::InboxArchive(_)
            | HitTarget::RefreshDiff
            | HitTarget::SelectDiffFile(_)
            ) => self.handle_session_hit(target, ctx),
        }
        ctx.actions.request_redraw = true;
    }
}
