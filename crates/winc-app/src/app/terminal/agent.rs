//! 终端标签上显示的编程助手。只用程序报告的身份、前台进程和正在执行的命令，不推测标题。

use winc_config::plugin::agent_name;

use super::{App, TabSymbol, TermTab, shells::command_program};

/// 有专属终端图标的编程助手。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Agent {
    /// Claude Code。
    Claude,
    /// Codex CLI。
    Codex,
    /// Gemini CLI。
    Gemini,
}

impl Agent {
    /// 匹配 OSC 7501 的程序标识或可执行文件名（含 Windows 上的启动脚本）。
    fn named(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("claude") || name.eq_ignore_ascii_case("claude-code") {
            Some(Self::Claude)
        } else if name.eq_ignore_ascii_case("codex") || name.eq_ignore_ascii_case("codex-cli") {
            Some(Self::Codex)
        } else if name.eq_ignore_ascii_case("gemini") || name.eq_ignore_ascii_case("gemini-cli") {
            Some(Self::Gemini)
        } else {
            None
        }
    }
}

impl TermTab {
    /// 用于图标匹配和重绘判断的原始程序名，按可信来源排列，标题不参与匹配。
    pub(super) fn agent_names(&self) -> [Option<&str>; 4] {
        if self.ended.is_some() {
            return [None; 4];
        }
        let reported = self
            .status
            .as_ref()
            .filter(|_| self.status_current)
            .and_then(|s| s.app.as_deref());
        // 插件直接启动 argv[0]，不经 shell，路径可能带空格。
        let program = self
            .run
            .as_ref()
            .filter(|run| run.code)
            .and_then(|run| run.config.command.rsplit(['/', '\\']).next());
        // 后台标签的命令块可能先于画面到达。已返回提示符时，前台进程名可能还没刷新。
        let block = self.latest_blocks().last();
        if block.is_some_and(|block| !block.running()) {
            return [reported, program, None, None];
        }
        let process = Self::foreground_program(&self.process);
        let command = block.and_then(|block| command_program(&block.text));
        [reported, program, process, command]
    }

    /// 显式图标随标签保留。自动映射按当前启用的插件查询，停用或重载后立即生效。
    pub(crate) fn session_symbol(&self, app: &App) -> TabSymbol {
        if let Some(icon) = self.run.as_ref().and_then(|run| run.icon.as_ref()) {
            return TabSymbol::Plugin(icon.clone());
        }
        for name in self.agent_names().into_iter().flatten() {
            let name = agent_name(name);
            if let Some(icon) = app.plugin_agent_icon(name) {
                return TabSymbol::Plugin(icon);
            }
            if let Some(agent) = Agent::named(name) {
                return TabSymbol::Agent(agent);
            }
        }
        TabSymbol::Shell
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winc_pty::protocol::{Block, ProgramStatus, StatusState};

    #[test]
    fn returning_to_prompt_clears_identity_but_keeps_completion_notice() {
        let mut app = App::for_test(Default::default(), Default::default());
        let mut tab = TermTab::new(1, Default::default());
        tab.set_process("codex.exe".into());
        assert_eq!(tab.session_symbol(&app), TabSymbol::Agent(Agent::Codex));
        app.terminal.tabs.push(tab);
        let status = ProgramStatus {
            state: StatusState::Done,
            kind: None,
            progress: None,
            app: Some("claude-code".into()),
            title: None,
            msg: Some("done".into()),
        };
        app.terminal_status(1, Some(status.clone()));
        assert_eq!(
            app.terminal.tabs[0].session_symbol(&app),
            TabSymbol::Agent(Agent::Claude)
        );

        app.terminal_blocks(1, vec![Block::default()], true);
        let tab = &app.terminal.tabs[0];
        assert_eq!(tab.session_symbol(&app), TabSymbol::Shell);
        assert_eq!(tab.status.as_ref(), Some(&status));
        // 读过完成提醒后，旧的前台进程名不能让标签重新显示为忙碌。
        app.terminal.tabs[0].mark_seen();
        assert_eq!(app.terminal.tabs[0].mark(), None);
    }

    #[test]
    fn returning_to_shell_dismisses_the_previous_permission_prompt() {
        let mut app = App::for_test(Default::default(), Default::default());
        let mut tab = TermTab::new(1, Default::default());
        tab.set_process("node".into());
        tab.set_title("codex".into());
        assert_eq!(tab.session_symbol(&app), TabSymbol::Shell);
        app.terminal.tabs.push(tab);
        app.terminal_status(
            1,
            Some(ProgramStatus {
                state: StatusState::Blocked,
                kind: None,
                progress: None,
                app: Some("claude-code".into()),
                title: None,
                msg: None,
            }),
        );
        app.terminal.tabs[0].set_process("-zsh".into());
        let tab = &app.terminal.tabs[0];
        assert_eq!(tab.mark(), None);
        assert_eq!(tab.status_text(), None);
        assert_eq!(tab.session_symbol(&app), TabSymbol::Shell);
    }
}
