//! Git 页的 AI 请求头：每个请求头一行，右侧填写值，末尾的「添加请求头…」按「名称: 值」添加。

use super::*;
use winc_layout::kept;

impl App {
    /// 按配置重新列出 AI 提交信息、共享 AI 服务开关、请求头与自定义 ACP 客户端行。
    pub(in crate::app) fn refresh_ai_header_rows(&mut self) {
        self.settings.listed.ai_commit_enabled =
            self.config.git_generate_commit_message == Some(true);
        self.settings.listed.ai_enabled = self.config.ai_enabled();
        let names = self.config.ai_headers.keys().map(|name| kept(name));
        self.settings.listed.ai_headers = names.collect();
        let acp_ids = self
            .config
            .agent_custom_acp_clients
            .iter()
            .map(|client| kept(&client.id));
        self.settings.listed.custom_acp_clients = acp_ids.collect();
    }

    /// 同步「生成提交信息」开关对应的设置行显隐：关闭时收起提交信息提示词。
    pub(in crate::app) fn sync_ai_commit_visibility(&mut self) {
        let enabled = self.config.git_generate_commit_message == Some(true);
        self.settings.listed.ai_commit_enabled = enabled;
        self.settings.cache = None;
        self.settings.scroll_base = None;
        if !enabled {
            if self
                .settings
                .editing
                .as_ref()
                .is_some_and(|(s, _)| *s == Setting::AiCommitPrompt)
            {
                self.settings_cancel_field();
            }
            if self.settings.selected == Setting::AiCommitPrompt {
                self.settings.selected = Setting::GitGenerateCommitMessage;
            }
        }
    }

    /// 同步「启用 AI 模型服务」开关对应的设置行显隐与必填提示。
    pub(in crate::app) fn sync_ai_enabled_visibility(&mut self) {
        let enabled = self.config.ai_enabled();
        self.settings.listed.ai_enabled = enabled;
        self.settings.cache = None;
        self.settings.scroll_base = None;
        if !enabled {
            if self
                .settings
                .editing
                .as_ref()
                .is_some_and(|(s, _)| s.is_ai_detail())
            {
                self.settings_cancel_field();
            }
            if self.settings.selected.is_ai_detail() {
                self.settings.selected = Setting::AiEnabled;
            }
            if matches!(&self.settings.error, Some((Setting::AiModel, _))) {
                self.settings.error = None;
            }
        } else {
            if self.config.ai_model_missing() {
                self.settings.error =
                    Some((Setting::AiModel, t!("settings-ai-model-required").to_owned()));
            }
            if self.settings.open && self.settings.selected.page() == SettingsPage::Agent {
                self.look_up_app_secret(crate::credentials::AppSecret::AiApiKey);
            }
        }
    }

    /// 开始编辑时输入框中的内容：已有自定义 ACP 客户端显示 `名称: 命令 参数…`；「添加 ACP 客户端…」为空。
    pub(super) fn custom_acp_value(&self, setting: Setting) -> Option<String> {
        match setting {
            Setting::AgentCustomAcpClient(id) => self
                .config
                .agent_custom_acp_clients
                .iter()
                .find(|c| c.id == id)
                .map(|c| format!("{}: {}", c.name, c.display_command())),
            _ => None,
        }
    }

    /// 提交自定义 ACP 客户端行：留空即移除；非空按 `名称: 命令 参数…` 解析并写回 `agent.customAcpClients`。
    pub(super) fn settings_commit_custom_acp_client(
        &mut self,
        setting: Setting,
        value: Option<String>,
    ) {
        let Some(raw) = value else {
            self.settings_cancel_field();
            if let Setting::AgentCustomAcpClient(id) = setting {
                let index = self
                    .settings
                    .listed
                    .custom_acp_clients
                    .iter()
                    .position(|&cur| cur == id);
                let before = self.config.agent_custom_acp_clients.len();
                self.config
                    .agent_custom_acp_clients
                    .retain(|c| c.id != id);
                if self.config.agent_custom_acp_clients.len() != before {
                    self.save_config();
                    self.refresh_ai_header_rows();
                }
                let listed = &self.settings.listed.custom_acp_clients;
                self.settings.selected = index
                    .and_then(|i| listed.get(i).or(listed.last()))
                    .map_or(Setting::AddCustomAcpClient, |&next| {
                        Setting::AgentCustomAcpClient(next)
                    });
                self.settings_scroll_into_view();
                self.request_redraw();
            }
            return;
        };

        let parsed = raw.split_once(':').and_then(|(name_part, cmd_part)| {
            let name = name_part.trim();
            if name.is_empty() {
                return None;
            }
            let (command, args) = winc_config::CustomAcpClient::parse_command_line(cmd_part)?;
            Some((name.to_owned(), command, args))
        });
        let Some((name, command, args)) = parsed else {
            self.settings.error = Some((
                setting,
                t!("settings-agent-custom-acp-invalid").to_owned(),
            ));
            self.request_redraw();
            return;
        };
        let id = match setting {
            Setting::AgentCustomAcpClient(existing) => existing.to_owned(),
            _ => {
                let slug = winc_config::CustomAcpClient::slugify_id(&name);
                if slug.is_empty() {
                    self.settings.error = Some((
                        setting,
                        t!("settings-agent-custom-acp-invalid").to_owned(),
                    ));
                    self.request_redraw();
                    return;
                }
                slug
            }
        };
        self.settings_cancel_field();
        if let Some(entry) = self
            .config
            .agent_custom_acp_clients
            .iter_mut()
            .find(|c| c.id == id)
        {
            entry.name = name;
            entry.command = command;
            entry.args = args;
        } else {
            self.config
                .agent_custom_acp_clients
                .push(winc_config::CustomAcpClient {
                    id: id.clone(),
                    name,
                    command,
                    args,
                    env: std::collections::BTreeMap::new(),
                });
        }
        self.save_config();
        self.refresh_ai_header_rows();
        self.settings.selected = Setting::AgentCustomAcpClient(kept(&id));
        self.settings_scroll_into_view();
        self.request_redraw();
    }

    /// 开始编辑时输入框中的内容：请求头的值；「添加请求头…」为空。
    pub(super) fn ai_header_value(&self, setting: Setting) -> Option<String> {
        match setting {
            Setting::AiHeader(name) => self.config.ai_headers.get(name).cloned(),
            _ => None,
        }
    }

    /// 提交请求头一行的值 `value`，清空即移除这一项；「添加请求头…」在第一个冒号处分开名称和
    /// 值，与已有的一项只差大小写时代替该项。
    ///
    /// 无法发送时留在输入框中并说明原因，配置不变。
    pub(super) fn settings_commit_ai_header(&mut self, setting: Setting, value: Option<String>) {
        let (name, value) = match (setting, value) {
            (Setting::AiHeader(name), value) => (name.to_owned(), value),
            (_, None) => return self.settings_cancel_field(),
            (_, Some(line)) => match line.split_once(':') {
                Some((name, value)) => (name.trim().to_owned(), Some(value.trim().to_owned())),
                None => (line, Some(String::new())),
            },
        };
        if let Some(value) = &value
            && !Config::ai_header_valid(&name, value)
        {
            let message = t!("settings-ai-header-invalid").to_owned();
            self.settings.error = Some((setting, message));
            self.request_redraw();
            return;
        }
        self.settings_cancel_field();

        let index = (self.settings.listed.ai_headers.iter()).position(|&n| n == name);
        let mut headers = self.config.ai_headers.clone();
        headers.retain(|n, _| !n.eq_ignore_ascii_case(&name));
        let removed = value.is_none();
        if let Some(value) = value {
            headers.insert(name.clone(), value);
        }
        if headers != self.config.ai_headers {
            self.config.ai_headers = headers;
            self.save_config();
            self.refresh_ai_header_rows();
        }
        // 移除后选中原位置上的下一行，没有了就选中「添加请求头…」。
        let listed = &self.settings.listed.ai_headers;
        self.settings.selected = if removed {
            (index.and_then(|index| listed.get(index).or(listed.last())))
                .map_or(Setting::AddAiHeader, |&next| Setting::AiHeader(next))
        } else {
            Setting::AiHeader(kept(&name))
        };
        self.settings_scroll_into_view();
        self.request_redraw();
    }
}
