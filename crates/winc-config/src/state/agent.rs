use std::collections::BTreeMap;

use super::Json;

/// Approval and sandbox settings for a new turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PermissionMode {
    /// Ask the user to approve access outside the workspace sandbox.
    #[default]
    Ask,
    /// Route approval requests to Codex automatic review.
    AutoReview,
    /// Run without filesystem or network sandboxing.
    FullAccess,
}

impl PermissionMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AutoReview => "autoReview",
            Self::FullAccess => "fullAccess",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "ask" => Some(Self::Ask),
            "autoReview" => Some(Self::AutoReview),
            "fullAccess" => Some(Self::FullAccess),
            _ => None,
        }
    }
}

/// Per-agent saved defaults restored for new sessions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentPreferences {
    /// Last selected execution/permission mode ID (for ACP agents).
    pub mode: Option<String>,
    /// Last selected model ID.
    pub model: Option<String>,
    /// Last selected reasoning effort / thinking level.
    pub effort: Option<String>,
}

impl AgentPreferences {
    /// Returns whether no preference has been stored.
    pub fn is_empty(&self) -> bool {
        self.mode.is_none() && self.model.is_none() && self.effort.is_none()
    }
}

/// Per-session saved preferences restored when reopening or switching sessions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentSessionPreferences {
    /// Last selected execution/permission mode ID (for ACP agents).
    pub mode: Option<String>,
    /// Last selected model ID.
    pub model: Option<String>,
    /// Last selected reasoning effort / thinking level.
    pub effort: Option<String>,
    /// Last selected Codex permission mode.
    pub permissions: Option<PermissionMode>,
    /// Whether Antigravity skips permission prompts.
    pub skip_permissions: Option<bool>,
    /// Last updated Unix timestamp in seconds; oldest entries are evicted past the cap.
    pub updated: u64,
}

impl AgentSessionPreferences {
    /// Returns whether no session preference field has been stored (ignoring `updated`).
    pub fn is_empty(&self) -> bool {
        self.mode.is_none()
            && self.model.is_none()
            && self.effort.is_none()
            && self.permissions.is_none()
            && self.skip_permissions.is_none()
    }
}

/// 上次看到的 Agent 会话 token 用量和费用。
///
/// 用于在重新打开会话时恢复状态栏：ACP 后端（如 OpenCode）在恢复历史会话时不会重发
/// `usage_update`，只能由 Winc 自己记住上一轮结束时的数值。
#[derive(Clone, Debug, PartialEq)]
pub struct AgentUsage {
    /// 截至上次报告的累计 token 数。
    pub total: u64,
    /// 最近一轮的上下文 token 数。
    pub last: u64,
    /// 上下文窗口大小。
    pub window: Option<u64>,
    /// 会话累计费用及币种。
    pub cost: Option<(f64, String)>,
    /// 最近一次更新的 Unix 秒数；超过条目上限时先丢掉最旧的。
    pub updated: u64,
}

impl AgentUsage {
    /// 没有可显示的内容：没有 token，也没有费用。
    pub fn is_empty(&self) -> bool {
        self.total == 0 && self.last == 0 && self.window.is_none() && self.cost.is_none()
    }

    /// 两份用量是否相同（忽略更新时间）。
    pub fn same_report(&self, other: &Self) -> bool {
        self.total == other.total
            && self.last == other.last
            && self.window == other.window
            && self.cost == other.cost
    }
}

/// Reads `"agentPermissions"` from the root `state.json` object.
pub(super) fn read_agent_permissions(root: &BTreeMap<String, Json>) -> PermissionMode {
    match root.get("agentPermissions").and_then(Json::as_str) {
        Some("autoReview") => PermissionMode::AutoReview,
        Some("fullAccess") => PermissionMode::FullAccess,
        _ => PermissionMode::Ask,
    }
}

/// 从 `state.json` 的 `agentPreferences` 一节读出各 Agent 保存的授权方式、模型与推理强度。
pub(super) fn read_agent_preferences(
    root: &BTreeMap<String, Json>,
) -> BTreeMap<String, AgentPreferences> {
    let Some(entries) = root.get("agentPreferences").and_then(Json::as_object) else {
        return BTreeMap::new();
    };
    let text = |obj: &BTreeMap<String, Json>, key: &str| {
        obj.get(key)
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    entries
        .iter()
        .filter(|(agent, _)| !agent.is_empty())
        .filter_map(|(agent, value)| {
            let obj = value.as_object()?;
            let prefs = AgentPreferences {
                mode: text(obj, "mode"),
                model: text(obj, "model"),
                effort: text(obj, "effort"),
            };
            (!prefs.is_empty()).then(|| (agent.clone(), prefs))
        })
        .collect()
}

/// Appends `"agentPermissions"` and `"agentPreferences"` fields to `fields` for serialization.
pub(super) fn write_agent_fields(
    permissions: PermissionMode,
    preferences: &BTreeMap<String, AgentPreferences>,
    fields: &mut Vec<(&'static str, Json)>,
) {
    let permissions = match permissions {
        PermissionMode::Ask => None,
        PermissionMode::AutoReview => Some("autoReview"),
        PermissionMode::FullAccess => Some("fullAccess"),
    };
    if let Some(permissions) = permissions {
        fields.push(("agentPermissions", Json::String(permissions.into())));
    }
    if let Some(preferences) = agent_preferences_json(preferences) {
        fields.push(("agentPreferences", preferences));
    }
}

/// 从 `state.json` 的 `agentUsage` 一节读出各会话上次的 token 用量和费用。
pub(super) fn read_agent_usage(root: &BTreeMap<String, Json>) -> BTreeMap<String, AgentUsage> {
    let Some(entries) = root.get("agentUsage").and_then(Json::as_object) else {
        return BTreeMap::new();
    };
    let number = |obj: &BTreeMap<String, Json>, key: &str| {
        obj.get(key)
            .and_then(Json::as_number)
            .filter(|n| n.is_finite() && *n > 0.0)
            .map(|n| n as u64)
    };
    entries
        .iter()
        .filter(|(session, _)| !session.is_empty())
        .filter_map(|(session, value)| {
            let obj = value.as_object()?;
            let total = number(obj, "total").unwrap_or_default();
            let last = number(obj, "last").unwrap_or(total);
            let window = number(obj, "window");
            let cost = obj.get("cost").and_then(Json::as_object).and_then(|cost| {
                let amount = cost.get("amount").and_then(Json::as_number)?;
                let currency = cost.get("currency").and_then(Json::as_str)?.trim();
                (amount.is_finite() && amount >= 0.0 && !currency.is_empty())
                    .then(|| (amount, currency.to_owned()))
            });
            let updated = number(obj, "updated").unwrap_or_default();
            let usage = AgentUsage {
                total,
                last,
                window,
                cost,
                updated,
            };
            (!usage.is_empty()).then(|| (session.clone(), usage))
        })
        .collect()
}

/// 把各会话的 token 用量写进 `state.json`；没有内容时不写。
pub(super) fn write_agent_usage(
    usage: &BTreeMap<String, AgentUsage>,
    fields: &mut Vec<(&'static str, Json)>,
) {
    let entries: Vec<(String, Json)> = usage
        .iter()
        .filter(|(session, usage)| !session.is_empty() && !usage.is_empty())
        .map(|(session, usage)| {
            let mut items = vec![
                ("total", Json::Number(usage.total as f64)),
                ("last", Json::Number(usage.last as f64)),
            ];
            if let Some(window) = usage.window {
                items.push(("window", Json::Number(window as f64)));
            }
            if let Some((amount, currency)) = &usage.cost {
                items.push((
                    "cost",
                    Json::object([
                        ("amount", Json::Number(*amount)),
                        ("currency", Json::String(currency.clone())),
                    ]),
                ));
            }
            if usage.updated > 0 {
                items.push(("updated", Json::Number(usage.updated as f64)));
            }
            (session.clone(), Json::object(items))
        })
        .collect();
    if !entries.is_empty() {
        fields.push(("agentUsage", Json::Object(entries.into_iter().collect())));
    }
}

/// 从 `state.json` 的 `agentSessionPreferences` 一节读出各会话保存的偏好。
pub(super) fn read_agent_session_preferences(
    root: &BTreeMap<String, Json>,
) -> BTreeMap<String, AgentSessionPreferences> {
    let Some(entries) = root.get("agentSessionPreferences").and_then(Json::as_object) else {
        return BTreeMap::new();
    };
    let text = |obj: &BTreeMap<String, Json>, key: &str| {
        obj.get(key)
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let number = |obj: &BTreeMap<String, Json>, key: &str| {
        obj.get(key)
            .and_then(Json::as_number)
            .filter(|n| n.is_finite() && *n > 0.0)
            .map(|n| n as u64)
    };
    entries
        .iter()
        .filter(|(session, _)| !session.is_empty())
        .filter_map(|(session, value)| {
            let obj = value.as_object()?;
            let prefs = AgentSessionPreferences {
                mode: text(obj, "mode"),
                model: text(obj, "model"),
                effort: text(obj, "effort"),
                permissions: obj
                    .get("permissions")
                    .and_then(Json::as_str)
                    .and_then(PermissionMode::parse),
                skip_permissions: obj.get("skipPermissions").and_then(Json::as_bool),
                updated: number(obj, "updated").unwrap_or_default(),
            };
            (!prefs.is_empty()).then(|| (session.clone(), prefs))
        })
        .collect()
}

/// 把各会话的偏好写进 `state.json`；没有内容时不写。
pub(super) fn write_agent_session_preferences(
    preferences: &BTreeMap<String, AgentSessionPreferences>,
    fields: &mut Vec<(&'static str, Json)>,
) {
    let entries: Vec<(String, Json)> = preferences
        .iter()
        .filter(|(session, prefs)| !session.is_empty() && !prefs.is_empty())
        .filter_map(|(session, prefs)| {
            let mut items = Vec::new();
            if let Some(mode) = prefs.mode.as_deref().filter(|s| !s.is_empty()) {
                items.push(("mode", Json::String(mode.to_owned())));
            }
            if let Some(model) = prefs.model.as_deref().filter(|s| !s.is_empty()) {
                items.push(("model", Json::String(model.to_owned())));
            }
            if let Some(effort) = prefs.effort.as_deref().filter(|s| !s.is_empty()) {
                items.push(("effort", Json::String(effort.to_owned())));
            }
            if let Some(permissions) = prefs.permissions {
                items.push(("permissions", Json::String(permissions.as_str().to_owned())));
            }
            if let Some(skip_permissions) = prefs.skip_permissions {
                items.push(("skipPermissions", Json::Bool(skip_permissions)));
            }
            if items.is_empty() {
                return None;
            }
            if prefs.updated > 0 {
                items.push(("updated", Json::Number(prefs.updated as f64)));
            }
            Some((session.clone(), Json::object(items)))
        })
        .collect();
    if !entries.is_empty() {
        fields.push((
            "agentSessionPreferences",
            Json::Object(entries.into_iter().collect()),
        ));
    }
}

/// 返回写进 `state.json` 的各 Agent 偏好；全部为空时返回 `None`。
fn agent_preferences_json(preferences: &BTreeMap<String, AgentPreferences>) -> Option<Json> {
    let entries: Vec<(String, Json)> = preferences
        .iter()
        .filter(|(agent, prefs)| !agent.is_empty() && !prefs.is_empty())
        .filter_map(|(agent, prefs)| {
            let mut items = Vec::new();
            if let Some(mode) = prefs.mode.as_deref().filter(|s| !s.is_empty()) {
                items.push(("mode", Json::String(mode.to_owned())));
            }
            if let Some(model) = prefs.model.as_deref().filter(|s| !s.is_empty()) {
                items.push(("model", Json::String(model.to_owned())));
            }
            if let Some(effort) = prefs.effort.as_deref().filter(|s| !s.is_empty()) {
                items.push(("effort", Json::String(effort.to_owned())));
            }
            (!items.is_empty()).then(|| (agent.clone(), Json::object(items)))
        })
        .collect();
    (!entries.is_empty()).then(|| Json::Object(entries.into_iter().collect()))
}

#[cfg(test)]
mod tests {
    use super::super::State;
    use super::*;

    #[test]
    fn codex_permission_modes_round_trip() {
        for mode in [
            PermissionMode::Ask,
            PermissionMode::AutoReview,
            PermissionMode::FullAccess,
        ] {
            let state = State {
                agent_permissions: mode,
                ..State::default()
            };
            assert_eq!(State::parse(&state.to_json()).agent_permissions, mode);
        }
        assert_eq!(
            State::parse(r#"{"agentPermissions":"unknown"}"#).agent_permissions,
            PermissionMode::Ask
        );
    }

    #[test]
    fn agent_preferences_round_trip_per_agent_and_ignore_empty_entries() {
        let state = State {
            agent_preferences: [
                (
                    "antigravity".into(),
                    AgentPreferences {
                        mode: Some("auto".into()),
                        model: Some("gemini-4-neon".into()),
                        effort: Some("high".into()),
                    },
                ),
                (
                    "stale".into(),
                    AgentPreferences {
                        mode: Some("yolo".into()),
                        model: None,
                        effort: None,
                    },
                ),
                ("empty".into(), AgentPreferences::default()),
            ]
            .into(),
            ..State::default()
        };
        let parsed = State::parse(&state.to_json());
        assert_eq!(parsed.agent_preferences.len(), 2);
        assert_eq!(
            parsed.agent_preferences.get("antigravity"),
            Some(&AgentPreferences {
                mode: Some("auto".into()),
                model: Some("gemini-4-neon".into()),
                effort: Some("high".into()),
            })
        );
        assert_eq!(
            parsed.agent_preferences.get("stale"),
            Some(&AgentPreferences {
                mode: Some("yolo".into()),
                model: None,
                effort: None,
            })
        );
        assert!(!parsed.agent_preferences.contains_key("empty"));

        let malformed = State::parse(
            r#"{"agentPreferences":{"": {"mode":"x"}, "bad": 123, "blank": {"mode":""}, "claude":{"mode":"plan","effort":""}}}"#,
        );
        assert_eq!(malformed.agent_preferences.len(), 1);
        assert_eq!(
            malformed.agent_preferences.get("claude"),
            Some(&AgentPreferences {
                mode: Some("plan".into()),
                model: None,
                effort: None,
            })
        );
    }

    #[test]
    fn agent_usage_round_trips_and_ignores_empty_entries() {
        let state = State {
            agent_usage: [
                (
                    "opencode:ses_1".into(),
                    AgentUsage {
                        total: 31_709,
                        last: 31_709,
                        window: Some(1_048_576),
                        cost: Some((0.42, "USD".into())),
                        updated: 1_700_000_000,
                    },
                ),
                (
                    "codex:thread-2".into(),
                    AgentUsage {
                        total: 120_000,
                        last: 30_000,
                        window: None,
                        cost: None,
                        updated: 1_700_000_001,
                    },
                ),
                (
                    "empty".into(),
                    AgentUsage {
                        total: 0,
                        last: 0,
                        window: None,
                        cost: None,
                        updated: 1,
                    },
                ),
            ]
            .into(),
            ..State::default()
        };
        let parsed = State::parse(&state.to_json());
        assert_eq!(parsed.agent_usage.len(), 2);
        assert_eq!(
            parsed.agent_usage.get("opencode:ses_1"),
            Some(&AgentUsage {
                total: 31_709,
                last: 31_709,
                window: Some(1_048_576),
                cost: Some((0.42, "USD".into())),
                updated: 1_700_000_000,
            })
        );

        let malformed = State::parse(
            r#"{"agentUsage":{"": {"total":1}, "bad": 123, "zero": {}, "blankCost": {"total":5,"cost":{"amount":1,"currency":""}}, "partial": {"total":42}}}"#,
        );
        assert_eq!(malformed.agent_usage.len(), 2);
        assert_eq!(
            malformed.agent_usage.get("blankCost"),
            Some(&AgentUsage {
                total: 5,
                last: 5,
                window: None,
                cost: None,
                updated: 0,
            })
        );
        assert_eq!(
            malformed.agent_usage.get("partial").map(|usage| usage.last),
            Some(42)
        );
    }

    #[test]
    fn agent_usage_keeps_the_most_recent_entries() {
        let mut state = State::default();
        for index in 0..=super::super::MAX_AGENT_USAGE {
            state.remember_agent_usage(
                format!("session-{index}"),
                AgentUsage {
                    total: 1,
                    last: 1,
                    window: None,
                    cost: None,
                    updated: index as u64 + 1,
                },
            );
        }
        assert_eq!(state.agent_usage.len(), super::super::MAX_AGENT_USAGE);
        assert!(!state.agent_usage.contains_key("session-0"));
        assert!(
            state
                .agent_usage
                .contains_key(&format!("session-{}", super::super::MAX_AGENT_USAGE))
        );
    }

    #[test]
    fn agent_session_preferences_round_trip_and_tolerate_malformed_entries() {
        let state = State {
            agent_session_preferences: [
                (
                    "codex:thread-1".into(),
                    AgentSessionPreferences {
                        mode: None,
                        model: Some("gpt-5".into()),
                        effort: Some("high".into()),
                        permissions: Some(PermissionMode::Ask),
                        skip_permissions: None,
                        updated: 1_700_000_010,
                    },
                ),
                (
                    "antigravity:ses-2".into(),
                    AgentSessionPreferences {
                        mode: Some("auto".into()),
                        model: Some("gemini-4-neon".into()),
                        effort: None,
                        permissions: None,
                        skip_permissions: Some(false),
                        updated: 1_700_000_020,
                    },
                ),
                (
                    "empty".into(),
                    AgentSessionPreferences {
                        updated: 1_700_000_030,
                        ..AgentSessionPreferences::default()
                    },
                ),
            ]
            .into(),
            ..State::default()
        };
        let parsed = State::parse(&state.to_json());
        assert_eq!(parsed.agent_session_preferences.len(), 2);
        assert_eq!(
            parsed.agent_session_preferences.get("codex:thread-1"),
            Some(&AgentSessionPreferences {
                mode: None,
                model: Some("gpt-5".into()),
                effort: Some("high".into()),
                permissions: Some(PermissionMode::Ask),
                skip_permissions: None,
                updated: 1_700_000_010,
            })
        );
        assert_eq!(
            parsed.agent_session_preferences.get("antigravity:ses-2"),
            Some(&AgentSessionPreferences {
                mode: Some("auto".into()),
                model: Some("gemini-4-neon".into()),
                effort: None,
                permissions: None,
                skip_permissions: Some(false),
                updated: 1_700_000_020,
            })
        );
        assert!(!parsed.agent_session_preferences.contains_key("empty"));

        let malformed = State::parse(
            r#"{"agentSessionPreferences":{"": {"model":"x"}, "bad": 123, "blank": {"mode":"", "permissions":"invalid", "skipPermissions":"yes"}, "partial": {"permissions":"fullAccess", "skipPermissions": true, "updated": -5}}}"#,
        );
        assert_eq!(malformed.agent_session_preferences.len(), 1);
        assert_eq!(
            malformed.agent_session_preferences.get("partial"),
            Some(&AgentSessionPreferences {
                mode: None,
                model: None,
                effort: None,
                permissions: Some(PermissionMode::FullAccess),
                skip_permissions: Some(true),
                updated: 0,
            })
        );
    }

    #[test]
    fn agent_session_preferences_evict_oldest_and_remove_empty() {
        let mut state = State::default();
        for index in 0..=super::super::MAX_AGENT_SESSION_PREFERENCES {
            state.remember_agent_session_preferences(
                format!("codex:thread-{index}"),
                AgentSessionPreferences {
                    permissions: Some(PermissionMode::AutoReview),
                    updated: index as u64 + 1,
                    ..AgentSessionPreferences::default()
                },
            );
        }
        assert_eq!(
            state.agent_session_preferences.len(),
            super::super::MAX_AGENT_SESSION_PREFERENCES
        );
        assert!(!state.agent_session_preferences.contains_key("codex:thread-0"));
        assert!(state.agent_session_preferences.contains_key(&format!(
            "codex:thread-{}",
            super::super::MAX_AGENT_SESSION_PREFERENCES
        )));

        let latest = format!(
            "codex:thread-{}",
            super::super::MAX_AGENT_SESSION_PREFERENCES
        );
        state.remember_agent_session_preferences(
            latest.clone(),
            AgentSessionPreferences::default(),
        );
        assert!(!state.agent_session_preferences.contains_key(&latest));
    }
}
