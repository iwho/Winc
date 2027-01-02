use super::*;

pub(crate) enum TurnTiming {
    Running(Instant),
    Finished(Duration),
}

#[derive(Clone)]
pub(crate) struct QueuedMessage {
    pub(crate) text: String,
    pub(crate) attachments: Vec<std::rc::Rc<editor::Attachment>>,
    pub(crate) images: Vec<std::rc::Rc<DraftImage>>,
}

#[derive(Default)]
pub(crate) struct PendingRestore {
    pub(crate) mode: Option<String>,
    pub(crate) awaiting_mode: Option<String>,
    pub(crate) mode_request: Option<u64>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) awaiting_model: Option<String>,
    pub(crate) model_request: Option<u64>,
    pub(crate) awaiting_effort: Option<String>,
    pub(crate) effort_request: Option<u64>,
    pub(crate) send_after_restore: bool,
}

impl PendingRestore {
    pub(crate) fn has_pending_work(&self) -> bool {
        self.mode.is_some()
            || self.model.is_some()
            || self.awaiting_model.is_some()
            || self.effort.is_some()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Opening {
    pub(crate) request: u64,
    pub(crate) send: bool,
    pub(crate) is_new: bool,
}

pub(crate) struct WorkspacePrompt {
    pub(crate) scroll: usize,
}

pub(super) struct AutoCompaction {
    pub(super) turn: Option<TurnKey>,
    usage_before: (u64, u64, Option<u64>),
    command: Command,
    submission: Submission,
    queue_index: Option<usize>,
}

/// ADE Bot 实施确认轻量浮窗的精确匹配问句与按钮发送文案。
pub(crate) const ADE_CONFIRM_QUESTION: &str = "确认按以上方案实施吗？";
pub(crate) const ADE_CONFIRM_ACCEPT_TEXT: &str = "确认实施";
pub(crate) const ADE_CONFIRM_CANCEL_TEXT: &str = "取消实施";

/// 唯一标识一条触发 ADE 实施确认浮窗的助手消息。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct AdeConfirmKey {
    pub(crate) session: String,
    pub(crate) turn: String,
    pub(crate) item: String,
}

fn fence_marker(line: &str) -> Option<(u8, usize, &str)> {
    let bytes = line.as_bytes();
    let indent = bytes.iter().take_while(|&&b| b == b' ').count();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let ch = *rest.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = rest.bytes().take_while(|&b| b == ch).count();
    if len < 3 {
        return None;
    }
    Some((ch, len, &rest[len..]))
}

fn is_list_item_prefix(trimmed: &str) -> bool {
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
    {
        return !rest.is_empty();
    }
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    digits > 0
        && trimmed[digits..]
            .strip_prefix(". ")
            .or_else(|| trimmed[digits..].strip_prefix(") "))
            .is_some()
}

/// 判定消息正文末尾是否为独立问句 [`ADE_CONFIRM_QUESTION`]（排除代码块、引用块、
/// 缩进代码、列表续行、行内代码与句子内嵌引用）。
pub(crate) fn ends_with_ade_confirm_question(text: &str) -> bool {
    let mut fence: Option<(u8, usize)> = None;
    let mut in_blockquote = false;
    let mut prev_list_item = false;
    let mut last_matches = false;

    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            if fence.is_none() {
                in_blockquote = false;
                prev_list_item = false;
            }
            continue;
        }
        if let Some((ch, open_len)) = fence {
            if let Some((close_ch, close_len, rest)) = fence_marker(raw)
                && close_ch == ch
                && close_len >= open_len
                && rest.trim().is_empty()
            {
                fence = None;
            }
            last_matches = false;
            continue;
        }
        if let Some((ch, open_len, info)) = fence_marker(raw)
            && (ch == b'~' || !info.contains('`'))
        {
            fence = Some((ch, open_len));
            in_blockquote = false;
            prev_list_item = false;
            last_matches = false;
            continue;
        }

        let leading_spaces = raw.bytes().take_while(|&b| b == b' ').count();
        let tab_indented = raw.starts_with('\t');
        if !tab_indented && leading_spaces <= 3 && trimmed.starts_with('>') {
            in_blockquote = true;
            prev_list_item = false;
            last_matches = false;
            continue;
        }
        if in_blockquote {
            last_matches = false;
            continue;
        }
        if tab_indented || leading_spaces >= 4 {
            last_matches = false;
            continue;
        }
        if prev_list_item && leading_spaces > 0 {
            last_matches = false;
            continue;
        }

        let is_list = is_list_item_prefix(trimmed);
        last_matches = !is_list && trimmed == ADE_CONFIRM_QUESTION;
        prev_list_item = is_list;
    }

    last_matches
}

impl Panel {
    fn ade_confirm_candidate(&self) -> Option<AdeConfirmKey> {
        let bot_id = self.owner_bot_id.as_deref()?;
        if self.tab != Tab::Chat
            || self.connection != Connection::Ready
            || !self.catalog_ready()
            || self.opening.is_some()
            || self.workspace_prompt_open()
            || self.approval().is_some()
            || self.elicitation().is_some()
            || self.editing_queue()
            || self.in_follow_up()
            || (self.plan_only && !self.plan_mode())
        {
            return None;
        }
        let session = self.current()?;
        if session.bot_id.as_deref() != Some(bot_id)
            || !session.loaded
            || session.running.is_some()
            || session.send_request.is_some()
            || session.stop_request.is_some()
            || session.compact_request.is_some()
            || session.auto_compaction.is_some()
            || session.pending_restore.send_after_restore
            || session.status != Some(TurnStatus::Completed)
            || session.transcript.has_stream_pending()
        {
            return None;
        }
        let card = session.transcript.cards.back()?;
        if card.item.kind != ItemKind::Message
            || !card.done
            || !card.turn_finished
            || session.finished.as_ref() != Some(&card.turn)
            || !ends_with_ade_confirm_question(&card.item.text)
        {
            return None;
        }
        let key = AdeConfirmKey {
            session: session.session.id.clone(),
            turn: card.turn.turn.clone(),
            item: card.item.id.clone(),
        };
        (!session.dismissed_ade_confirms.contains(&key)).then_some(key)
    }

    /// 返回当前应展示的 ADE Bot 实施确认浮窗键（输入草稿非空时绝不展示）。
    pub(crate) fn active_ade_confirm(&self) -> Option<AdeConfirmKey> {
        if !self.field.text().is_empty()
            || !self.attachments.is_empty()
            || !self.images.is_empty()
        {
            return None;
        }
        self.ade_confirm_candidate()
    }

    pub(crate) fn dismiss_ade_confirm(&mut self, key: &AdeConfirmKey) {
        if let Some(session) = self.conversations.get_mut(&key.session) {
            session.dismissed_ade_confirms.insert(key.clone());
        }
    }

    pub(crate) fn dismiss_current_ade_confirm(&mut self) {
        if let Some(key) = self.ade_confirm_candidate() {
            self.dismiss_ade_confirm(&key);
        }
    }
}

/// 强制断开后等待重连与会话恢复完成后再处理的重试上下文。
pub(crate) struct PendingRetry {
    /// 需要重试或回填到输入框的用户消息。
    pub(crate) message: QueuedMessage,
    /// 为 `true` 表示卡死前尚未产出任何输出或工具调用，重连后自动重发一次；
    /// 为 `false` 表示已产生部分输出，仅将原消息回填到输入框供用户确认。
    pub(crate) auto_send: bool,
}

/// 判定会话进入无响应状态的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StallReason {
    /// 启动或连接后端超时。
    Connecting,
    /// 发送停止请求后超时或失败，回合仍未结束。
    Stopping,
    /// 活跃回合超过配置的静默时长未收到任何协议事件。
    Idle,
}

/// 连接阶段无响应判定时长。
pub(crate) const CONNECT_STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// 发送停止请求后允许升级为强制断开的等待时长。
pub(crate) const STOP_STALL_TIMEOUT: Duration = Duration::from_secs(10);
/// 存在活跃工具调用时，`Idle` 静默判定阈值的最小放宽时长。
pub(crate) const ACTIVE_TOOL_IDLE_MIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// 存在活跃工具调用时，`Idle` 静默判定阈值的放宽上限。
pub(crate) const ACTIVE_TOOL_IDLE_MAX_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// 根据是否存在活跃工具调用计算生效的 `Idle` 静默判定阈值。
///
/// 无活跃工具时保持原配置阈值；有活跃工具时放宽为至少
/// `max(2×base, 10min)` 并以 `30min` 为上限，同时尊重更高的用户显式配置。
pub(crate) fn effective_idle_timeout(base: Duration, has_active_tool: bool) -> Duration {
    if !has_active_tool {
        return base;
    }
    let relaxed = base
        .saturating_mul(2)
        .max(ACTIVE_TOOL_IDLE_MIN_TIMEOUT)
        .min(ACTIVE_TOOL_IDLE_MAX_TIMEOUT);
    relaxed.max(base)
}

pub(crate) struct Conversation {
    pub(crate) queue: VecDeque<QueuedMessage>,
    pub(crate) editing: Option<(usize, QueuedMessage)>,
    pub(crate) session: Session,
    pub(crate) transcript: Transcript,
    pub(crate) running: Option<TurnKey>,
    pub(crate) timing: Option<TurnTiming>,
    pub(crate) send_request: Option<Submission>,
    pub(crate) stop_request: Option<u64>,
    pub(crate) stop_requested_at: Option<Instant>,
    pub(crate) stop_failed: bool,
    pub(crate) last_activity: Option<Instant>,
    pub(crate) turn_has_output: bool,
    pub(crate) last_submission: Option<QueuedMessage>,
    pub(crate) status: Option<TurnStatus>,
    pub(crate) tokens: (u64, u64, Option<u64>),
    pub(crate) draft: TextField,
    pub(crate) attachments: Vec<std::rc::Rc<editor::Attachment>>,
    pub(crate) images: Vec<std::rc::Rc<DraftImage>>,
    pub(crate) plan_mode: bool,
    pub(crate) permissions: PermissionMode,
    pub(crate) skip_permissions: bool,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) loaded: bool,
    pub(crate) older_cursor: Option<String>,
    pub(crate) older_request: Option<u64>,
    pub(crate) finished: Option<TurnKey>,
    /// 仅记录本进程收到的成功结束事件，恢复历史不产生提醒。
    pub(crate) completed_at: Option<Instant>,
    pub(crate) changes: BTreeMap<PathBuf, editor::Change>,
    pub(crate) change_turn: Option<TurnKey>,
    pub(crate) turn_changes: HashMap<TurnKey, BTreeMap<PathBuf, editor::Change>>,
    pub(crate) turn_change_order: VecDeque<TurnKey>,
    pub(crate) turn_checkpoints: HashMap<TurnKey, TurnCheckpoint>,
    pub(crate) turn_checkpoint_order: VecDeque<TurnKey>,
    pub(crate) compact_request: Option<u64>,
    pub(super) auto_compaction: Option<AutoCompaction>,
    pub(crate) modes: Vec<ModeOption>,
    pub(crate) mode: Option<String>,
    pub(crate) commands: Vec<SlashCommand>,
    pub(crate) cost: Option<(f64, String)>,
    pub(crate) pending_restore: PendingRestore,
    pub(crate) last_used: u64,
    pub(crate) history_trimmed: Option<(usize, usize)>,
    /// 创建顺序号，用于外壳会话标签稳定排序。
    pub(crate) order: u64,
    /// 会话所属 Bot，独立于工作目录。
    pub(crate) bot_id: Option<String>,
    /// 可选 Bot 系统提示词（仅在该会话首轮发送时作为独立前置上下文块注入）。
    pub(crate) system_prompt: Option<String>,
    /// 该会话是否已注入或跳过 Bot 系统提示词（恢复的历史会话或已发出首轮后置为 `true`）。
    pub(crate) system_prompt_sent: bool,
    /// 关联的派工记录 ID（由外壳 `DispatchSession` 后台创建时写入，标题被改写后仍可追踪）。
    pub(crate) dispatch_id: Option<String>,
    /// 输入框上方常驻任务进度卡片是否展开。
    pub(crate) task_dock_open: bool,
    /// 当前会话中已处理或因手动输入而收起的 ADE 实施确认浮窗。
    pub(crate) dismissed_ade_confirms: std::collections::HashSet<AdeConfirmKey>,
}

impl Conversation {
    fn restore_queued_submission(&mut self, index: usize, submission: Submission) {
        self.queue.insert(
            index.min(self.queue.len()),
            QueuedMessage {
                text: submission.text,
                attachments: submission.attachments,
                images: submission.images,
            },
        );
    }

    pub(super) fn fail_auto_compaction(&mut self) {
        if let Some(pending) = self.auto_compaction.take() {
            if let Some(index) = pending.queue_index {
                self.restore_queued_submission(index, pending.submission);
            }
            self.status = Some(TurnStatus::Failed);
        }
    }

    /// 当前活跃回合是否存在尚未完成的工具或命令调用。
    pub(crate) fn has_active_tool(&self) -> bool {
        let Some(turn) = self.running.as_ref() else {
            return false;
        };
        self.transcript.cards.iter().rev().any(|card| {
            card.turn == *turn
                && !card.done
                && execution::ToolCategory::is_groupable(card.item.kind)
        })
    }

    pub(crate) fn new(session: Session) -> Self {
        Self {
            session,
            transcript: Transcript::default(),
            queue: VecDeque::new(),
            editing: None,
            running: None,
            timing: None,
            send_request: None,
            stop_request: None,
            stop_requested_at: None,
            stop_failed: false,
            last_activity: None,
            turn_has_output: false,
            last_submission: None,
            status: None,
            tokens: (0, 0, None),
            draft: TextField::multiline(),
            attachments: Vec::new(),
            images: Vec::new(),
            plan_mode: false,
            permissions: PermissionMode::Ask,
            skip_permissions: false,
            model: None,
            effort: None,
            loaded: true,
            older_cursor: None,
            older_request: None,
            finished: None,
            completed_at: None,
            changes: BTreeMap::new(),
            change_turn: None,
            turn_changes: HashMap::new(),
            turn_change_order: VecDeque::new(),
            turn_checkpoints: HashMap::new(),
            turn_checkpoint_order: VecDeque::new(),
            compact_request: None,
            auto_compaction: None,
            modes: Vec::new(),
            mode: None,
            commands: Vec::new(),
            cost: None,
            pending_restore: PendingRestore::default(),
            last_used: 0,
            history_trimmed: None,
            order: 0,
            bot_id: None,
            dispatch_id: None,
            system_prompt: None,
            system_prompt_sent: false,
            task_dock_open: true,
            dismissed_ade_confirms: std::collections::HashSet::new(),
        }
    }

    /// 返回当前运行轮次（或最近一轮）中最新的 `ItemKind::Plan` 任务列表正文。
    pub(crate) fn active_plan_text(&self) -> Option<&str> {
        let target_turn = self
            .running
            .as_ref()
            .or_else(|| self.transcript.cards.back().map(|card| &card.turn))?;
        self.transcript
            .cards
            .iter()
            .rev()
            .find(|card| card.turn == *target_turn && card.item.kind == ItemKind::Plan)
            .map(|card| card.item.text.as_str())
    }

    pub(crate) fn finish_timing(&mut self) {
        if let Some(TurnTiming::Running(start)) = self.timing {
            self.timing = Some(TurnTiming::Finished(start.elapsed()));
        }
    }

    pub(crate) fn flush_stream(&mut self) -> bool {
        self.transcript.flush_stream(self.finished.as_ref())
    }

    pub(crate) fn advance_stream(&mut self, now: Instant) -> bool {
        self.transcript.advance_stream(now, self.finished.as_ref())
    }
}

/// 将 Bot `systemPrompt` 包装为独立的前置上下文块（不修改用户可见消息气泡）。
pub(super) fn format_bot_system_prompt(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(format!(
            "<bot_system_instructions>\n{trimmed}\n</bot_system_instructions>"
        ))
    }
}

/// 扫描用户消息中显式 `@<bot_name>` 的引用（避开 `name@example.com` 邮箱），
/// 将命中的 Bot 上下文打包为 `<mentioned_bots>` 前置上下文块，不修改可见气泡。
pub(super) fn format_mentioned_bots_context(
    text: &str,
    bots: &[crate::shell::ShellBotMention],
) -> Option<String> {
    if bots.is_empty() || !text.contains('@') {
        return None;
    }
    let mut blocks = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for bot in bots {
        let name = bot.name.trim();
        let ctx = bot.context.trim();
        if name.is_empty() || ctx.is_empty() {
            continue;
        }
        if contains_at_mention(text, name) && seen.insert(bot.id.as_str()) {
            blocks.push(format!("<bot name=\"{name}\">\n{ctx}\n</bot>"));
        }
    }
    if blocks.is_empty() {
        None
    } else {
        Some(format!(
            "<mentioned_bots>\n{}\n</mentioned_bots>",
            blocks.join("\n\n")
        ))
    }
}

fn contains_at_mention(text: &str, name: &str) -> bool {
    let needle = format!("@{name}");
    let mut search = 0usize;
    while let Some(rel) = text[search..].find(&needle) {
        let start = search + rel;
        let end = start + needle.len();
        let prev_ok = text[..start].chars().next_back().is_none_or(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '(' | '[' | '{' | ',' | '，' | '、' | ':' | '：' | ';' | '；'
                )
        });
        let next_ok = text[end..].chars().next().is_none_or(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    ')' | ']'
                        | '}'
                        | ','
                        | '.'
                        | '!'
                        | '?'
                        | '，'
                        | '。'
                        | '！'
                        | '？'
                        | ':'
                        | '：'
                        | ';'
                        | '；'
                        | '、'
                )
        });
        if prev_ok && next_ok {
            return true;
        }
        search = start + 1;
    }
    false
}

pub(crate) struct ElicitationDraft {
    pub(crate) request: Elicitation,
    pub(crate) single: Vec<Option<String>>,
    pub(crate) multi: Vec<Vec<String>>,
    pub(crate) bools: Vec<bool>,
    pub(crate) texts: Vec<TextField>,
    pub(crate) focused_field: Option<usize>,
}

impl ElicitationDraft {
    pub(crate) fn new(request: Elicitation) -> Self {
        let mut single = Vec::with_capacity(request.fields.len());
        let mut multi = Vec::with_capacity(request.fields.len());
        let mut bools = Vec::with_capacity(request.fields.len());
        let mut texts = Vec::with_capacity(request.fields.len());
        for field in &request.fields {
            single.push(match &field.kind {
                ElicitationFieldKind::SingleSelect(_) => field.default_text.clone(),
                _ => None,
            });
            multi.push(field.default_values.clone());
            bools.push(field.default_bool.unwrap_or(false));
            let mut input = TextField::default();
            if matches!(
                field.kind,
                ElicitationFieldKind::Text | ElicitationFieldKind::Number { .. }
            ) && let Some(default) = &field.default_text
            {
                input.set_text(default);
            }
            texts.push(input);
        }
        Self {
            request,
            single,
            multi,
            bools,
            texts,
            focused_field: None,
        }
    }

    pub(crate) fn paired_other_index(&self, field_index: usize) -> Option<usize> {
        let name = &self.request.fields.get(field_index)?.name;
        let other = format!("{name}_other");
        self.request.fields.iter().position(|field| {
            field.name == other && matches!(field.kind, ElicitationFieldKind::Text)
        })
    }

    pub(crate) fn paired_select_index(&self, other_index: usize) -> Option<usize> {
        let base = self
            .request
            .fields
            .get(other_index)?
            .name
            .strip_suffix("_other")?;
        self.request.fields.iter().position(|field| {
            field.name == base
                && matches!(
                    field.kind,
                    ElicitationFieldKind::SingleSelect(_) | ElicitationFieldKind::MultiSelect(_)
                )
        })
    }

    pub(crate) fn select_single(&mut self, field_index: usize, value: String) {
        if let Some(slot) = self.single.get_mut(field_index) {
            *slot = Some(value);
            if let Some(other) = self.paired_other_index(field_index) {
                self.texts[other].set_text("");
                if self.focused_field == Some(other) {
                    self.focused_field = None;
                }
            }
        }
    }

    pub(crate) fn toggle_multi(&mut self, field_index: usize, value: String) {
        if let Some(list) = self.multi.get_mut(field_index) {
            if let Some(pos) = list.iter().position(|item| item == &value) {
                list.remove(pos);
            } else {
                list.push(value);
            }
        }
    }

    pub(crate) fn toggle_bool(&mut self, field_index: usize) {
        if let Some(flag) = self.bools.get_mut(field_index) {
            *flag = !*flag;
        }
    }

    pub(crate) fn sync_other_text(&mut self) {
        let Some(index) = self.focused_field else {
            return;
        };
        if !self.texts[index].text().trim().is_empty()
            && let Some(select_idx) = self.paired_select_index(index)
            && matches!(
                self.request.fields[select_idx].kind,
                ElicitationFieldKind::SingleSelect(_)
            )
        {
            self.single[select_idx] = None;
        }
    }

    pub(crate) fn can_submit(&self) -> bool {
        self.build_accept().is_some()
    }

    pub(crate) fn build_accept(&self) -> Option<Vec<(String, ElicitationValue)>> {
        let mut out = Vec::new();
        for (index, field) in self.request.fields.iter().enumerate() {
            let has_other = self
                .paired_other_index(index)
                .is_some_and(|other| !self.texts[other].text().trim().is_empty());
            match &field.kind {
                ElicitationFieldKind::SingleSelect(_) => {
                    if let Some(value) = &self.single[index] {
                        out.push((field.name.clone(), ElicitationValue::String(value.clone())));
                    } else if field.required && !has_other {
                        return None;
                    }
                }
                ElicitationFieldKind::MultiSelect(_) => {
                    if !self.multi[index].is_empty() {
                        out.push((
                            field.name.clone(),
                            ElicitationValue::Strings(self.multi[index].clone()),
                        ));
                    } else if field.required && !has_other {
                        return None;
                    }
                }
                ElicitationFieldKind::Boolean => {
                    out.push((
                        field.name.clone(),
                        ElicitationValue::Bool(self.bools[index]),
                    ));
                }
                ElicitationFieldKind::Text => {
                    let text = self.texts[index].text().trim();
                    if !text.is_empty() {
                        out.push((
                            field.name.clone(),
                            ElicitationValue::String(text.to_owned()),
                        ));
                    } else if field.required {
                        return None;
                    }
                }
                ElicitationFieldKind::Number { integer } => {
                    let text = self.texts[index].text().trim();
                    if text.is_empty() {
                        if field.required {
                            return None;
                        }
                    } else if *integer {
                        let parsed = text.parse::<i64>().ok()?;
                        out.push((field.name.clone(), ElicitationValue::Integer(parsed)));
                    } else {
                        let parsed = text.parse::<f64>().ok().filter(|n| n.is_finite())?;
                        out.push((field.name.clone(), ElicitationValue::Number(parsed)));
                    }
                }
            }
        }
        Some(out)
    }
}

/// 复制成功后短暂显示 ✓ 的对象；按钮据此把图标换成对勾。
#[derive(Clone)]
pub(crate) enum CopiedTarget {
    /// 消息底部的时间/复制行里的复制按钮，参数是卡片的序号。
    Message(usize),
    /// 代码块头栏的复制按钮，参数是被复制的代码。
    Code(std::sync::Arc<str>),
    /// 引用块右上角的复制按钮，参数是被复制的引用正文。
    Quote(std::sync::Arc<str>),
    /// 命令卡片内的「复制命令」按钮，参数是卡片的序号。
    Command(usize),
    /// 命令卡片内的「复制输出」按钮，参数是卡片的序号。
    CommandOutput(usize),
    /// 审批卡片上的复制按钮。
    Approval,
}

/// 复制成功后在按钮上显示 ✓ 的状态。
pub(crate) struct CopiedFeedback {
    pub(crate) target: CopiedTarget,
    pub(crate) until: Instant,
}

/// 复制成功后 ✓ 在按钮上停留的时间。
const COPY_FEEDBACK: Duration = Duration::from_millis(1500);

#[derive(Clone)]
pub(crate) enum Hit {
    ChooseBackend(Backend),
    Maximize,
    Split,
    New,
    Close,
    Send,
    FollowUp,
    ReturnToFollowUpDiff,
    QueueEdit(usize),
    QueueDelete(usize),
    QueueSend(usize),
    Stop,
    ForceReconnect,
    Retry,
    CopyMessage(usize),
    DraftFromFollowUp(usize),
    CopyCode(std::sync::Arc<str>),
    /// 紧凑标签复制按钮（表格 `"MD"` / `"CSV"`、公式 `"LaTeX"`）。
    CopyLabeled(&'static str, std::sync::Arc<str>),
    /// Agent 对话区查找条交互。
    AgentFindFocus,
    AgentFindPrev,
    AgentFindNext,
    AgentFindClose,
    /// Agent 图片灯箱打开/关闭。
    OpenAgentImage(String),
    CloseAgentImage,
    CopyQuote(std::sync::Arc<str>),
    CopyCommand(usize),
    CopyCommandOutput(usize),
    OpenCommandOutput(usize),
    RunCommand(usize),
    ToggleCommandFull(usize),
    Follow,
    Complete(usize),
    CopyApproval,
    Expand(usize),
    ToggleProcess(usize),
    /// 展开或收起输入框上方的任务进度卡片。
    ToggleTaskDock,
    /// 点击 ADE Bot 实施确认浮窗中的「取消」。
    AdeConfirmCancel,
    /// 点击 ADE Bot 实施确认浮窗中的「确认实施」。
    AdeConfirmAccept,
    DragTableScrollbar([usize; 3], f32),
    /// 切换 Agent Markdown 卡片内的折叠项（如高 Mermaid 图的展开/收起、`<details>`）。
    ToggleMarkdownDetails(usize, u64),
    /// 跳转到 Agent Markdown 卡片内的标题或脚注锚点（`#slug`、`#fn-1`、`#fnref-1`）。
    JumpMarkdownAnchor(usize, String),
    /// 切换 Agent Markdown 代码块自动换行/横向滚动模式。
    ToggleAgentCodeWrap,
    /// 在集成终端中运行 Agent Markdown Shell 代码块。
    RunAgentCode(std::sync::Arc<str>),
    /// 全屏矢量查看 Agent Markdown Mermaid 图表。
    ExpandAgentDiagram(std::sync::Arc<str>),
    Decide(u64, ApprovalDecision),
    Detach(usize),
    RemoveImage(usize),
    StartReview(winc_agent::ReviewTarget),
    Compact,
    RevertAll,
    RevertFile(PathBuf),
    WorkspacePromptConfirm,
    WorkspacePromptCancel,
    HistorySearchFocus,
    HistorySearchClear,
    HistoryBackendFilter(Option<Backend>),
    HistoryRenameFocus,
    StartRenameSession(Backend, String),
    ArchiveSession(Backend, String),
    ForkSession(Backend, String),
    TogglePermissions,
    SetPermissions(PermissionMode),
    ToggleAntigravitySkipPermissions,
    SetMode(String),
    ToggleWorktrees,
    SelectWorktree(Option<PathBuf>),
    /// Agent 顶部的一个工作区标签：切换到它，或在右键菜单中关闭它。
    WorkspaceTab(PathBuf),
    /// 工作区标签右端的关闭按钮。
    CloseWorkspace(PathBuf),
    /// ADE 模式下主工作区顶部的单个会话标签。
    SessionTab(Backend, String),
    /// ADE 模式下关闭单个会话标签。
    CloseSession(Backend, String),
    /// ADE 模式下切换新建会话客户端选择器。
    ToggleClientPicker,
    /// ADE 模式下选择客户端并新建会话。
    NewSessionWithBackend(Backend),
    /// ADE 模式下锁定/关闭上下文用量圆环详情浮层。
    ToggleUsagePopover,
    CreateWorktree,
    ElicitSelect(usize, String),
    ElicitToggle(usize, String),
    ElicitBool(usize),
    ElicitFocusField(usize),
    ElicitSubmit,
    ElicitDecline,
    ElicitCancel,
    Show(Tab),
    ChooseSession(Backend, String),
    ChooseModel(String),
    ChooseEffort(String),
    More,
    Older,
    SwitchProject,
    Open(Link, bool),
    OpenUrl(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Connection {
    Connecting,
    Ready,
    Login,
    Unavailable,
}

/// The compact Agent state shown beside a worktree in the Agent header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum WorktreeAgentState {
    #[default]
    Idle,
    Running,
    Waiting,
    Completed,
    Failed,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct PanelRects {
    pub(crate) body: Rect,
    pub(crate) divider: Rect,
    pub(crate) composer: Rect,
}

pub(crate) enum WorktreeOutcome {
    Listed {
        repo: PathBuf,
        worktrees: Result<Vec<winc_editor::git::Worktree>, ()>,
    },
    Created {
        repo: PathBuf,
        result: Result<(PathBuf, Vec<winc_editor::git::Worktree>), String>,
    },
}

pub(crate) struct WorktreeChannel {
    pub(crate) sender: mpsc::Sender<WorktreeOutcome>,
    pub(crate) receiver: mpsc::Receiver<WorktreeOutcome>,
}

impl Default for WorktreeChannel {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self { sender, receiver }
    }
}

pub(crate) struct Panel {
    pub(crate) rate_limits: Vec<winc_agent::RateLimitWindow>,
    pub(crate) account_tier: Option<String>,
    pub(crate) rate_limits_request: Option<u64>,
    pub(crate) rate_limits_refresh: Option<Instant>,
    pub(crate) auto_resume_request: Option<u64>,
    pub(crate) shown: bool,
    /// 进入审阅模式前窗口的全局只读状态；仅在临时审阅锁生效时有值。
    pub(crate) review_guard_previous_all_locked: Option<bool>,
    pub(super) review_guard_unlocked: bool,
    pub(crate) maximized: bool,
    pub(crate) rects: PanelRects,
    pub(crate) width: f32,
    pub(crate) field: TextField,
    pub(crate) completion: composer::Completion,
    pub(crate) connection: Connection,
    pub(crate) connecting_since: Option<Instant>,
    pub(crate) last_stall: Option<StallReason>,
    pub(crate) pending_retry: Option<PendingRetry>,
    pub(crate) error: Option<String>,
    pub(crate) root: Option<PathBuf>,
    pub(crate) workspace_root: Option<PathBuf>,
    pub(crate) git_repo: Option<PathBuf>,
    pub(crate) selected_worktree: Option<PathBuf>,
    pub(crate) worktrees: Vec<winc_editor::git::Worktree>,
    pub(crate) worktree_open: bool,
    pub(crate) worktree_creating: bool,
    pub(crate) workspace_prompt_required: bool,
    pub(crate) workspace_prompt: Option<WorkspacePrompt>,
    pub(crate) standalone: bool,
    pub(crate) hits: Vec<(Rect, Hit)>,
    pub(crate) viewport: Rect,
    pub(crate) queue_viewport: Rect,
    pub(crate) queue_scroll: f32,
    pub(crate) text_hits: Vec<TextHit>,
    pub(crate) table_hits: Vec<(Rect, [usize; 3])>,
    pub(crate) command_scroll_hits: Vec<(Rect, usize)>,
    pub(crate) tool_scroll_hits: Vec<(Rect, TurnKey)>,
    pub(crate) selection: Option<TextSelection>,
    pub(crate) scroll: f32,
    pub(crate) max_scroll: f32,
    pub(crate) workspace_parallel: bool,
    pub(crate) attachments: Vec<std::rc::Rc<editor::Attachment>>,
    pub(crate) images: Vec<std::rc::Rc<DraftImage>>,
    pub(crate) history_ui: management::HistoryState,
    pub(crate) capabilities: winc_agent::Capabilities,
    pub(crate) plan_only: bool,
    pub(crate) default_plan_mode: bool,
    pub(crate) previous_non_plan_mode: Option<String>,
    pub(crate) tab: Tab,
    pub(crate) permissions: PermissionMode,
    pub(crate) antigravity_skip_permissions: bool,
    /// 当前 `provider` 实际建立连接时使用的 `skip_permissions` 标志（仅 Antigravity 有效；
    /// `None` 表示未连接或实际连接模式未知）。
    pub(crate) provider_skip_permissions: Option<bool>,
    pub(crate) permissions_open: bool,
    /// ADE 模式下顶部 `+` 弹出的客户端选择器是否打开。
    pub(crate) client_picker_open: bool,
    /// ADE 模式下输入框下方圆环上下文详情浮层是否锁定打开（悬停也会临时展开）。
    pub(crate) usage_popover_open: bool,
    /// 上一帧上下文详情浮层矩形（用于悬停移入点击「压缩」时保持展开）。
    pub(crate) usage_popover_rect: Rect,
    /// ADE 模式下正在创建/连接中的乐观占位标签顺序号（连接完成后沿用，确保不跳位）。
    pub(crate) pending_session_order: Option<u64>,
    /// ADE 模式下该面板所属的 Bot ID；`None` 表示普通工作区 thread 面板（或经典编辑器模式）。
    pub(crate) owner_bot_id: Option<String>,
    /// 会话所属 Bot，独立于工作目录。
    pub(crate) pending_bot_id: Option<String>,
    /// ADE 模式下待写入下一个新建 Bot 会话的系统提示词（消费于 `SessionOpened`）。
    pub(crate) pending_system_prompt: Option<String>,
    /// 连接就绪后是否立即新建会话（而非恢复上次选中会话）。
    pub(crate) pending_new_session: bool,
    /// 连接就绪且无选中会话（或自动恢复空占位失败）时是否自动创建新会话。
    /// 经典 Winc 侧栏默认为 `true`；ADE 外壳挂载下为 `false`，仅在显式点击 `+` 或发送消息时创建。
    pub(crate) auto_create_session: bool,
    /// 连接就绪时为避免阻塞建会话/恢复会话而延后的目录发现（`History` / `Skills` / `RateLimits`）。
    pub(crate) deferred_discover: bool,
    /// 后台静默预热中的 `Command::Resume` 请求（`request_id -> session_id`），完成后不抢占焦点。
    pub(crate) preload_requests: HashMap<u64, String>,
    /// 草稿标签在连接或建会话完成前按下发送时，暂存标志并在 `SessionOpened` 后立即发出。
    pub(crate) send_when_opened: bool,
    /// 待在后台创建的派工会话队列（队首对应当前在途的派工新建请求）。
    pub(crate) dispatch_queue: std::collections::VecDeque<PendingDispatch>,
    /// 当前在途（或连接就绪后将发起）的新建请求是否属于队首派工。
    pub(crate) dispatch_opening: bool,
    /// 在连接前或权限校验阶段被安全拒绝/启动失败的派工占位（向外壳上报终态失败）。
    pub(crate) failed_dispatches: Vec<FailedDispatch>,
    pub(crate) catalog: Catalog,
    pub(crate) default_model: Option<String>,
    pub(crate) default_effort: Option<String>,
    pub(crate) saved_preferences: winc_config::AgentPreferences,
    pub(crate) preferences_dirty: bool,
    pub(crate) saved_session_preferences: BTreeMap<String, winc_config::AgentSessionPreferences>,
    pub(crate) dirty_session_preferences: BTreeMap<String, winc_config::AgentSessionPreferences>,
    pub(crate) backend: Backend,
    pub(crate) parked_backends: HashMap<Backend, Box<Panel>>,
    /// Antigravity 按实际连接模式（`skip_permissions`）隔离的后台派工/会话面板。
    pub(crate) dispatch_antigravity_panels: Vec<Box<Panel>>,
    /// 后台历史会话探测连接是否已失败（用于避免每次点开历史反复重试未安装的 CLI）。
    pub(crate) history_probe_failed: bool,
    /// 因代理/SSH 隧道尚未就绪而暂缓连接，待 `ProxyStatusChanged` 就绪后自动重连。
    pub(crate) waiting_for_proxy: bool,
    pub(crate) provider: Option<Box<dyn AgentProvider>>,
    pub(crate) accepts_images: bool,
    pub(crate) conversations: HashMap<String, Conversation>,
    pub(crate) title_states: HashMap<String, title::ThreadTitle>,
    pub(crate) title_settings: title::ThreadTitleSettings,
    pub(crate) title_tasks: title::TitleTaskTracker,
    pub(crate) title_results_tx: std::sync::mpsc::Sender<title::TitleJobResult>,
    pub(crate) title_results_rx: std::sync::mpsc::Receiver<title::TitleJobResult>,
    pub(crate) pending_title_jobs: Vec<(String, u64, u64, String)>,
    // Backend has no Ord implementation; its stable key keeps this map Agent-local.
    pub(crate) viewed_tab_completions: BTreeMap<(&'static str, String), Instant>,
    pub(crate) access_seq: u64,
    pub(crate) next_session_order: u64,
    pub(crate) selected: Option<String>,
    pub(crate) follow_up: Option<String>,
    pub(crate) follow_up_origin: Option<DocumentId>,
    pub(super) follow_up_return: Option<String>,
    pub(super) follow_up_opening: Option<u64>,
    pub(super) follow_up_pending: std::collections::VecDeque<QueuedMessage>,
    pub(super) follow_up_failed: bool,
    pub(crate) opening: Option<Opening>,
    pub(crate) approvals: Vec<Approval>,
    pub(crate) elicitations: Vec<ElicitationDraft>,
    pub(crate) scrollbar: scrollbar::ScrollbarReveal,
    pub(crate) timer_wake: Option<Instant>,
    /// 复制成功后哪个按钮正在短暂显示 ✓。
    pub(crate) copied: Option<CopiedFeedback>,
    /// 外壳同步的 Bot 列表（用于工作区 `@bot` 补全与角色上下文临时注入）。
    pub(crate) bot_mentions: Vec<crate::shell::ShellBotMention>,
    /// Agent Markdown 异步图片缓存（仅本地工作区文件与 `data:` URL，不自动拉取远程 HTTP）。
    pub(crate) markdown_images: HashMap<String, winc_typeset::ImageSlot>,
    pub(crate) markdown_image_tx:
        std::sync::mpsc::Sender<(String, Result<std::sync::Arc<winc_preview::image::Picture>, String>)>,
    pub(crate) markdown_image_rx: std::sync::mpsc::Receiver<(
        String,
        Result<std::sync::Arc<winc_preview::image::Picture>, String>,
    )>,
    /// Agent 对话区内查找查询（为空时不显示高亮）。
    pub(crate) find_query: String,
    pub(crate) find_field: TextField,
    pub(crate) find_open: bool,
    pub(crate) find_focused: bool,
    pub(crate) find_current: usize,
    /// Agent 图片灯箱当前放大的图片 URL（本地路径或 `data:` URL）。
    pub(crate) lightbox_image: Option<String>,
    /// 待后台解码的 Agent Markdown 图片 URL 列表（仅本地路径与 `data:` URL）。
    pub(crate) pending_markdown_images: Vec<String>,
}

impl Panel {
    pub(crate) fn new() -> Self {
        let (title_results_tx, title_results_rx) = std::sync::mpsc::channel();
        let (markdown_image_tx, markdown_image_rx) = std::sync::mpsc::channel();
        Self {
            shown: true,
            review_guard_previous_all_locked: None,
            review_guard_unlocked: false,
            rate_limits: Vec::new(),
            account_tier: None,
            rate_limits_request: None,
            rate_limits_refresh: None,
            auto_resume_request: None,
            maximized: false,
            rects: PanelRects::default(),
            width: f32::INFINITY,
            field: TextField::multiline(),
            completion: composer::Completion::default(),
            connection: Connection::Unavailable,
            connecting_since: None,
            last_stall: None,
            pending_retry: None,
            error: None,
            root: None,
            workspace_root: None,
            git_repo: None,
            selected_worktree: None,
            worktrees: Vec::new(),
            worktree_open: false,
            worktree_creating: false,
            workspace_prompt_required: false,
            workspace_prompt: None,
            standalone: false,
            hits: Vec::new(),
            viewport: Rect::default(),
            queue_viewport: Rect::default(),
            queue_scroll: 0.0,
            text_hits: Vec::new(),
            table_hits: Vec::new(),
            command_scroll_hits: Vec::new(),
            tool_scroll_hits: Vec::new(),
            selection: None,
            scroll: 0.0,
            max_scroll: 0.0,
            workspace_parallel: false,
            attachments: Vec::new(),
            images: Vec::new(),
            history_ui: management::HistoryState::default(),
            capabilities: winc_agent::Capabilities::default(),
            plan_only: false,
            default_plan_mode: false,
            previous_non_plan_mode: None,
            tab: Tab::Chat,
            permissions: PermissionMode::Ask,
            antigravity_skip_permissions: false,
            provider_skip_permissions: None,
            permissions_open: false,
            client_picker_open: false,
            usage_popover_open: false,
            usage_popover_rect: Rect::default(),
            pending_session_order: None,
            owner_bot_id: None,
            pending_bot_id: None,
            pending_system_prompt: None,
            pending_new_session: false,
            auto_create_session: true,
            deferred_discover: false,
            preload_requests: HashMap::new(),
            send_when_opened: false,
            dispatch_queue: std::collections::VecDeque::new(),
            dispatch_opening: false,
            failed_dispatches: Vec::new(),
            catalog: Catalog::default(),
            default_model: None,
            default_effort: None,
            saved_preferences: winc_config::AgentPreferences::default(),
            preferences_dirty: false,
            saved_session_preferences: BTreeMap::new(),
            dirty_session_preferences: BTreeMap::new(),
            backend: Backend::default(),
            parked_backends: HashMap::new(),
            dispatch_antigravity_panels: Vec::new(),
            viewed_tab_completions: BTreeMap::new(),
            history_probe_failed: false,
            waiting_for_proxy: false,
            provider: None,
            accepts_images: true,
            conversations: HashMap::new(),
            title_states: HashMap::new(),
            title_settings: title::ThreadTitleSettings::default(),
            title_tasks: title::TitleTaskTracker::default(),
            title_results_tx,
            title_results_rx,
            pending_title_jobs: Vec::new(),
            selected: None,
            follow_up: None,
            follow_up_origin: None,
            follow_up_return: None,
            follow_up_opening: None,
            follow_up_pending: Default::default(),
            follow_up_failed: false,
            opening: None,
            approvals: Vec::new(),
            elicitations: Vec::new(),
            scrollbar: scrollbar::ScrollbarReveal::default(),
            timer_wake: None,
            copied: None,
            access_seq: 0,
            next_session_order: 0,
            bot_mentions: Vec::new(),
            markdown_images: HashMap::new(),
            markdown_image_tx,
            markdown_image_rx,
            find_query: String::new(),
            find_field: TextField::default(),
            find_open: false,
            find_focused: false,
            find_current: 0,
            lightbox_image: None,
            pending_markdown_images: Vec::new(),
        }
    }
}

static GLOBAL_SESSION_ORDER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) fn next_global_session_order() -> u64 {
    GLOBAL_SESSION_ORDER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// 推进全局会话顺序计数器至大于 `order`，确保恢复旧标签后新建标签仍排在最右侧。
pub(crate) fn bump_global_session_order(order: u64) {
    let next = order.saturating_add(1);
    GLOBAL_SESSION_ORDER.fetch_max(next, std::sync::atomic::Ordering::Relaxed);
}

/// 待在后台创建的派工会话（收到 `Ready` 后发 `NewSession`，收到 `SessionOpened` 后自动发 `brief`）。
#[derive(Debug, Clone)]
pub(crate) struct PendingDispatch {
    pub(crate) dispatch_id: String,
    pub(crate) title: String,
    pub(crate) brief: String,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) permissions: Option<PermissionMode>,
    pub(crate) skip_permissions: Option<bool>,
}

/// 在连接前或权限校验阶段被安全拒绝/启动失败的派工占位。
#[derive(Debug, Clone)]
pub(crate) struct FailedDispatch {
    pub(crate) backend: Backend,
    pub(crate) dispatch_id: String,
    pub(crate) title: String,
    pub(crate) error_code: &'static str,
    pub(crate) order: u64,
}

pub(crate) struct SessionTabItem {
    pub(crate) bot_id: Option<String>,
    pub(crate) dispatch_id: Option<String>,
    pub(crate) backend: Backend,
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) active: bool,
    pub(crate) running: bool,
    pub(crate) waiting: bool,
    pub(crate) failed: bool,
    pub(crate) error_code: Option<String>,
    pub(crate) retry_at: Option<String>,
    pub(crate) completed_at: Option<Instant>,
    pub(crate) order: u64,
}

fn known_error_code(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "quota_exceeded" => Some("quota_exceeded"),
        "auth_required" => Some("auth_required"),
        "executable_not_found" => Some("executable_not_found"),
        "rejected" => Some("rejected"),
        "failed" => Some("failed"),
        _ => None,
    }
}

fn latest_turn_error_meta(conv: &Conversation) -> (Option<String>, Option<String>) {
    let Some(card) = conv
        .transcript
        .cards
        .iter()
        .rev()
        .find(|c| c.item.kind == ItemKind::Error && c.item.id == "\0turn-error")
    else {
        return (None, None);
    };
    let Some(code) = known_error_code(&card.item.status) else {
        return (None, None);
    };
    let retry_at = if code == "quota_exceeded" {
        let trimmed = card.item.output.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    } else {
        None
    };
    (Some(code.to_owned()), retry_at)
}

impl Panel {
    /// Records only Tab-local read state; completion timestamps remain available to the shell.
    pub(crate) fn unread_session_tab(
        &mut self,
        backend: Backend,
        id: &str,
        completed_at: Option<Instant>,
        active: bool,
    ) -> bool {
        let Some(done) = completed_at else {
            return false;
        };
        // Keep read state with its backend panel when backends are parked/swapped.
        enum OwnerSlot {
            Active,
            Extra(usize),
            Parked,
        }
        let slot = if backend == self.backend && self.conversations.contains_key(id) {
            OwnerSlot::Active
        } else if backend == Backend::Antigravity
            && let Some(idx) = self
                .dispatch_antigravity_panels
                .iter()
                .position(|p| p.conversations.contains_key(id))
        {
            OwnerSlot::Extra(idx)
        } else if backend != self.backend && self.parked_backends.contains_key(&backend) {
            OwnerSlot::Parked
        } else {
            OwnerSlot::Active
        };
        let owner = match slot {
            OwnerSlot::Active => self,
            OwnerSlot::Extra(idx) => self.dispatch_antigravity_panels[idx].as_mut(),
            OwnerSlot::Parked => self.parked_backends.get_mut(&backend).unwrap(),
        };
        let key = (backend.key(), id.to_owned());
        if active {
            owner
                .viewed_tab_completions
                .entry(key)
                .and_modify(|seen| *seen = (*seen).max(done))
                .or_insert(done);
            false
        } else {
            owner
                .viewed_tab_completions
                .get(&key)
                .is_none_or(|seen| done > *seen)
        }
    }

    /// 收集当前工作树下所有后端（当前活跃 + 已停放）的会话标签，按创建顺序稳定排列。
    pub(crate) fn session_tabs(&self) -> Vec<SessionTabItem> {
        let mut items = Vec::new();
        let collect = |panel: &Panel, is_active_backend: bool, out: &mut Vec<SessionTabItem>| {
            for (id, conv) in &panel.conversations {
                let waiting = panel.approvals.iter().any(|a| &a.turn.session == id)
                    || panel.elicitations.iter().any(|e| &e.request.session == id);
                let running = conv.running.is_some()
                    || conv.send_request.is_some()
                    || conv.compact_request.is_some()
                    || conv.status == Some(TurnStatus::Running);
                let failed = matches!(
                    conv.status,
                    Some(TurnStatus::Failed | TurnStatus::Interrupted)
                );
                let title = if conv.session.title.trim().is_empty() {
                    panel.backend.name().to_owned()
                } else {
                    conv.session.title.clone()
                };
                let (error_code, retry_at) = if failed {
                    latest_turn_error_meta(conv)
                } else {
                    (None, None)
                };
                out.push(SessionTabItem {
                    bot_id: conv.bot_id.clone(),
                    dispatch_id: conv.dispatch_id.clone(),
                    backend: panel.backend,
                    id: id.clone(),
                    title,
                    active: is_active_backend && panel.selected.as_deref() == Some(id.as_str()),
                    running,
                    waiting,
                    failed,
                    error_code,
                    retry_at,
                    completed_at: conv.completed_at,
                    order: conv.order,
                });
            }
        };
        collect(self, true, &mut items);
        for parked in self.parked_backends.values() {
            collect(parked, false, &mut items);
        }
        for extra in &self.dispatch_antigravity_panels {
            collect(extra, false, &mut items);
        }
        // 乐观占位标签：使用全局单调顺序号参与统一排序，始终排在最右侧且连接完成后不跳位。
        let max_order = items.iter().map(|i| i.order).max().unwrap_or(0);
        let push_pending =
            |panel: &Panel, is_active_backend: bool, out: &mut Vec<SessionTabItem>| {
                let creating = panel.pending_new_session
                    || panel.opening.is_some_and(|opening| opening.is_new);
                let base_order = panel
                    .pending_session_order
                    .unwrap_or_else(|| max_order.saturating_add(1));
                if !panel.dispatch_queue.is_empty() {
                    for (idx, dispatch) in panel.dispatch_queue.iter().enumerate() {
                        let title = if dispatch.title.trim().is_empty() {
                            panel.backend.name().to_owned()
                        } else {
                            dispatch.title.clone()
                        };
                        out.push(SessionTabItem {
                            backend: panel.backend,
                            bot_id: None,
                            dispatch_id: Some(dispatch.dispatch_id.clone()),
                            id: format!(
                                "__pending__:{}:dispatch:{}",
                                panel.backend.key(),
                                dispatch.dispatch_id
                            ),
                            title,
                            active: is_active_backend
                                && panel.selected.is_none()
                                && idx == 0
                                && creating,
                            running: true,
                            waiting: false,
                            failed: false,
                            error_code: None,
                            retry_at: None,
                            completed_at: None,
                            order: base_order.saturating_add(idx as u64),
                        });
                    }
                    return;
                }
                if !creating {
                    return;
                }
                let title = panel.backend.name().to_owned();
                out.push(SessionTabItem {
                    backend: panel.backend,
                    bot_id: panel.pending_bot_id.clone(),
                    dispatch_id: None,
                    id: format!("__pending__:{}", panel.backend.key()),
                    title,
                    active: is_active_backend && panel.selected.is_none(),
                    running: panel.connection != Connection::Ready || panel.opening.is_some(),
                    waiting: false,
                    failed: false,
                    error_code: None,
                    retry_at: None,
                    completed_at: None,
                    order: base_order,
                });
            };
        let push_failed = |panel: &Panel, out: &mut Vec<SessionTabItem>| {
            for failed in &panel.failed_dispatches {
                let title = if failed.title.trim().is_empty() {
                    failed.backend.name().to_owned()
                } else {
                    failed.title.clone()
                };
                out.push(SessionTabItem {
                    backend: failed.backend,
                    bot_id: None,
                    dispatch_id: Some(failed.dispatch_id.clone()),
                    id: format!(
                        "__pending__:{}:dispatch:{}",
                        failed.backend.key(),
                        failed.dispatch_id
                    ),
                    title,
                    active: false,
                    running: false,
                    waiting: false,
                    failed: true,
                    error_code: Some(failed.error_code.to_owned()),
                    retry_at: None,
                    completed_at: None,
                    order: failed.order,
                });
            }
        };
        push_pending(self, true, &mut items);
        push_failed(self, &mut items);
        for parked in self.parked_backends.values() {
            push_pending(parked, false, &mut items);
            push_failed(parked, &mut items);
        }
        for extra in &self.dispatch_antigravity_panels {
            push_pending(extra, false, &mut items);
            push_failed(extra, &mut items);
        }
        items.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        items
    }

    /// 从当前面板或对应停放后端中移除指定会话；如果移除的是当前选中会话，返回待切换的邻居会话。
    pub(crate) fn remove_session_tab(
        &mut self,
        backend: Backend,
        id: &str,
    ) -> Option<(Backend, String)> {
        let is_active_backend = self.backend == backend;
        if id.starts_with("__pending__:") {
            let dispatch_prefix = format!("__pending__:{}:dispatch:", backend.key());
            if let Some(dispatch_id) = id.strip_prefix(&dispatch_prefix) {
                let remove_dispatch = |target: &mut Panel| -> bool {
                    let prev_failed = target.failed_dispatches.len();
                    target
                        .failed_dispatches
                        .retain(|d| !(d.backend == backend && d.dispatch_id == dispatch_id));
                    if target.failed_dispatches.len() != prev_failed {
                        return true;
                    }
                    if target.backend != backend {
                        return false;
                    }
                    let prev_len = target.dispatch_queue.len();
                    let was_head = target
                        .dispatch_queue
                        .front()
                        .is_some_and(|d| d.dispatch_id == dispatch_id);
                    target
                        .dispatch_queue
                        .retain(|d| d.dispatch_id != dispatch_id);
                    if was_head && target.dispatch_opening {
                        target.dispatch_opening = false;
                        if target.opening.is_some_and(|opening| opening.is_new) {
                            target.opening = None;
                        }
                        target.pending_new_session = false;
                        target.pending_session_order = None;
                    }
                    target.dispatch_queue.len() != prev_len
                };
                if remove_dispatch(self) {
                    return None;
                }
                if let Some(parked) = self.parked_backends.get_mut(&backend)
                    && remove_dispatch(parked)
                {
                    return None;
                }
                if backend == Backend::Antigravity {
                    for extra in &mut self.dispatch_antigravity_panels {
                        if remove_dispatch(extra) {
                            return None;
                        }
                    }
                }
                return None;
            }
            let target = if is_active_backend {
                &mut *self
            } else {
                self.parked_backends.get_mut(&backend)?
            };
            target.pending_new_session = false;
            target.pending_session_order = None;
            target.pending_bot_id = None;
            target.pending_system_prompt = None;
            target.send_when_opened = false;
            if target.opening.is_some_and(|opening| opening.is_new) {
                target.opening = None;
            }
            return None;
        }
        let was_selected = {
            enum RemoveSlot {
                Active,
                Extra(usize),
                Parked,
            }
            let slot = if is_active_backend && self.conversations.contains_key(id) {
                RemoveSlot::Active
            } else if backend == Backend::Antigravity
                && let Some(idx) = self
                    .dispatch_antigravity_panels
                    .iter()
                    .position(|p| p.conversations.contains_key(id))
            {
                RemoveSlot::Extra(idx)
            } else if is_active_backend {
                RemoveSlot::Active
            } else {
                RemoveSlot::Parked
            };
            let target = match slot {
                RemoveSlot::Active => &mut *self,
                RemoveSlot::Extra(idx) => self.dispatch_antigravity_panels[idx].as_mut(),
                RemoveSlot::Parked => self.parked_backends.get_mut(&backend)?,
            };
            let selected = is_active_backend
                && matches!(slot, RemoveSlot::Active)
                && target.selected.as_deref() == Some(id);
            target.conversations.remove(id);
            target
                .approvals
                .retain(|approval| approval.turn.session != id);
            target
                .elicitations
                .retain(|draft| draft.request.session != id);
            if target.selected.as_deref() == Some(id) {
                target.selected = None;
                target.field.set_text("");
                target.attachments.clear();
                target.images.clear();
            }
            selected
        };
        if !was_selected {
            return None;
        }
        let neighbor = self
            .session_tabs()
            .into_iter()
            .next_back()
            .map(|item| (item.backend, item.id));
        if neighbor.is_none() {
            self.tab = Tab::Chat;
        }
        neighbor
    }

    /// 复制成功后，让对应的按钮短暂显示 ✓。
    pub(crate) fn note_copied(&mut self, target: CopiedTarget) {
        self.copied = Some(CopiedFeedback {
            target,
            until: Instant::now() + COPY_FEEDBACK,
        });
    }

    /// 返回仍在显示 ✓ 的复制目标；已经过期时返回 `None`。
    pub(crate) fn copied_target(&self, now: Instant) -> Option<&CopiedTarget> {
        self.copied
            .as_ref()
            .filter(|feedback| feedback.until > now)
            .map(|feedback| &feedback.target)
    }

    /// 清除已经过期的复制反馈。
    pub(crate) fn settle_copied(&mut self, now: Instant) {
        if self
            .copied
            .as_ref()
            .is_some_and(|feedback| feedback.until <= now)
        {
            self.copied = None;
        }
    }

    pub(super) fn reveal_scrollbar(&mut self, now: Instant, animate: bool) {
        self.scrollbar.on_scroll(now, animate);
    }

    pub(crate) fn hide_scrollbar(&mut self) {
        self.scrollbar.hide();
    }

    pub(super) fn hide_all_scrollbars(&mut self) {
        self.scrollbar.hide();
        for session in self.conversations.values_mut() {
            for scroll in session.transcript.tool_box_scrolls.values_mut() {
                scroll.hide_scrollbar();
            }
        }
    }

    pub(super) fn tick_scrollbars(
        &mut self,
        now: Instant,
        animate: bool,
    ) -> (Option<Instant>, bool) {
        let (mut next_wake, mut needs_redraw) = self.scrollbar.tick(now, animate);
        if let Some(chat) = self.transcript() {
            for scroll in chat.tool_box_scrolls.values_mut() {
                let (wake, redraw) = scroll.tick_scrollbar(now, animate);
                if let Some(wake) = wake {
                    next_wake = Some(next_wake.map_or(wake, |prev| prev.min(wake)));
                }
                needs_redraw |= redraw;
            }
        }
        // Session Tab spinners also need frames when only a background session runs.
        if animate
            && self
                .session_tabs()
                .iter()
                .any(|tab| tab.running && !tab.waiting && !tab.failed)
        {
            let wake = now + Duration::from_millis(33);
            next_wake = Some(next_wake.map_or(wake, |prev| prev.min(wake)));
            needs_redraw = true;
        }
        (next_wake, needs_redraw)
    }

    pub(crate) fn scrollbar_opacity(&mut self, animate: bool) -> f32 {
        self.scrollbar.opacity_at(Instant::now(), animate)
    }

    pub(crate) fn scrollbar_animating(&self, now: Instant) -> bool {
        self.scrollbar.animating_at(now)
            || self.current().is_some_and(|session| {
                session
                    .transcript
                    .tool_box_scrolls
                    .values()
                    .any(|scroll| scroll.scrollbar_animating(now))
            })
    }

    pub(crate) fn workspace_prompt_open(&self) -> bool {
        self.workspace_prompt.is_some()
    }

    pub(crate) fn workspace_prompt_can_confirm(&self) -> bool {
        self.workspace_prompt.is_some() && self.can_send()
    }

    pub(crate) fn workspace_prompt_scroll(&self) -> usize {
        self.workspace_prompt
            .as_ref()
            .map_or(0, |prompt| prompt.scroll)
    }

    pub(crate) fn scroll_workspace_prompt(&mut self, pixels: f32) -> bool {
        const VISIBLE_ROWS: usize = 6;
        let max = (self.worktree_entries().len() + usize::from(self.has_git_worktree_control()))
            .saturating_sub(VISIBLE_ROWS);
        let Some(prompt) = &mut self.workspace_prompt else {
            return false;
        };
        if pixels < 0.0 {
            prompt.scroll = (prompt.scroll + 1).min(max);
        } else if pixels > 0.0 {
            prompt.scroll = prompt.scroll.saturating_sub(1);
        }
        true
    }

    pub(crate) fn cancel_workspace_prompt(&mut self) -> bool {
        self.workspace_prompt.take().is_some()
    }

    pub(crate) fn confirm_workspace_prompt(&mut self) -> bool {
        if !self.workspace_prompt_can_confirm() {
            return false;
        }
        let Some(_) = self.workspace_prompt.take() else {
            return false;
        };
        self.workspace_prompt_required = false;
        self.send();
        true
    }

    pub(crate) fn needs_workspace_prompt(&self) -> bool {
        if !self.workspace_prompt_required {
            return false;
        }
        if self
            .current()
            .is_some_and(|session| !session.transcript.cards.is_empty())
        {
            return false;
        }
        let Some(main_root) = self.workspace_root.as_deref() else {
            return true;
        };
        if self
            .selected_worktree
            .as_deref()
            .is_some_and(|root| root != main_root)
        {
            return false;
        }
        self.current()
            .map(|session| session.session.cwd.as_path())
            .filter(|root| !root.as_os_str().is_empty())
            .is_none_or(|root| root == main_root)
    }

    pub(super) fn apply_saved_preferences(&mut self, state: &winc_config::State) {
        let prefs = state
            .agent_preferences
            .get(self.backend.key())
            .cloned()
            .unwrap_or_default();
        self.saved_preferences = prefs.clone();
        self.default_model = prefs.model;
        self.default_effort = prefs.effort;
        self.preferences_dirty = false;
        let prefix = format!("{}:", self.backend.key());
        for (key, prefs) in &state.agent_session_preferences {
            if key.starts_with(&prefix) && !self.dirty_session_preferences.contains_key(key) {
                self.saved_session_preferences
                    .insert(key.clone(), prefs.clone());
            }
        }
    }

    pub(crate) fn current_permissions(&self) -> PermissionMode {
        self.current()
            .map_or(self.permissions, |conv| conv.permissions)
    }

    pub(crate) fn current_skip_permissions(&self) -> bool {
        self.current()
            .map_or(self.antigravity_skip_permissions, |conv| {
                conv.skip_permissions
            })
    }

    pub(crate) fn session_preferences_key(&self, session: &str) -> String {
        format!("{}:{session}", self.backend.key())
    }

    pub(super) fn update_session_preferences(
        &mut self,
        session: &str,
        update: impl FnOnce(&mut winc_config::AgentSessionPreferences),
    ) {
        if session.is_empty() {
            return;
        }
        let key = self.session_preferences_key(session);
        let mut next = self
            .dirty_session_preferences
            .get(&key)
            .or_else(|| self.saved_session_preferences.get(&key))
            .cloned()
            .unwrap_or_default();
        update(&mut next);
        next.updated = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.saved_session_preferences
            .insert(key.clone(), next.clone());
        self.dirty_session_preferences.insert(key, next);
    }

    pub(super) fn record_conversation_session_preferences(&mut self, session: &str) {
        let Some(conv) = self.conversations.get(session) else {
            return;
        };
        let mode = if self.plan_only {
            None
        } else {
            conv.mode.clone()
        };
        let model = conv.model.clone();
        let effort = conv.effort.clone();
        let permissions = (self.backend == Backend::Codex).then_some(conv.permissions);
        let skip_permissions =
            (self.backend == Backend::Antigravity).then_some(conv.skip_permissions);
        if mode.is_none()
            && model.is_none()
            && effort.is_none()
            && permissions.is_none()
            && skip_permissions.is_none()
        {
            return;
        }
        self.update_session_preferences(session, |prefs| {
            if mode.is_some() {
                prefs.mode = mode;
            }
            if model.is_some() {
                prefs.model = model;
            }
            if effort.is_some() {
                prefs.effort = effort;
            }
            if permissions.is_some() {
                prefs.permissions = permissions;
            }
            if skip_permissions.is_some() {
                prefs.skip_permissions = skip_permissions;
            }
        });
    }

    pub(crate) fn choose_permissions(&mut self, mode: PermissionMode) {
        self.permissions = mode;
        if let Some(session) = self.selected.clone()
            && let Some(conv) = self.conversations.get_mut(&session)
        {
            conv.permissions = mode;
            self.update_session_preferences(&session, |prefs| {
                prefs.permissions = Some(mode);
            });
        }
    }

    pub(super) fn update_saved_preferences(
        &mut self,
        update: impl FnOnce(&mut winc_config::AgentPreferences),
    ) {
        let mut next = self.saved_preferences.clone();
        update(&mut next);
        if next != self.saved_preferences {
            self.saved_preferences = next;
            self.preferences_dirty = true;
        }
    }

    pub(crate) fn modes(&self) -> &[ModeOption] {
        self.current()
            .map_or(&[], |session| session.modes.as_slice())
    }

    pub(crate) fn commands(&self) -> &[SlashCommand] {
        self.current()
            .map_or(&[], |session| session.commands.as_slice())
    }

    pub(crate) fn current_mode(&self) -> Option<&ModeOption> {
        let session = self.current()?;
        let chosen = session.mode.as_deref();
        session
            .modes
            .iter()
            .find(|mode| Some(mode.id.as_str()) == chosen)
            .or_else(|| session.modes.first())
    }

    pub(crate) fn has_permission_control(&self) -> bool {
        self.backend == Backend::Codex
            || self.backend == Backend::Antigravity
            || !self.modes().is_empty()
    }

    pub(crate) fn has_model_control(&self) -> bool {
        self.backend == Backend::Codex || !self.models().is_empty()
    }

    pub(crate) fn has_git_worktree_control(&self) -> bool {
        !self.standalone && self.git_repo.is_some()
    }

    pub(crate) fn worktree_local_detail(&self) -> std::borrow::Cow<'static, str> {
        let local = self.workspace_root.as_deref().or(self.git_repo.as_deref());
        if let Some(local) = local
            && let Some(wt) = self.worktrees.iter().find(|w| w.path == local)
            && let Some(detail) = worktree_head_label(wt)
        {
            return std::borrow::Cow::Owned(detail);
        }
        std::borrow::Cow::Borrowed(t!("agent-worktree-local-detail"))
    }

    pub(crate) fn worktree_entries(&self) -> Vec<(String, String, bool, Option<PathBuf>)> {
        let mut entries = vec![(
            t!("agent-worktree-local").to_owned(),
            self.worktree_local_detail().into_owned(),
            self.selected_worktree.is_none(),
            None,
        )];
        let mut selected_listed = self.selected_worktree.is_none();
        for (index, wt) in self.worktrees.iter().enumerate() {
            if wt.head.is_none() || wt.prunable {
                continue;
            }
            if self.workspace_root.as_deref() == Some(wt.path.as_path())
                || self.git_repo.as_deref() == Some(wt.path.as_path())
            {
                continue;
            }
            let name = if index == 0 {
                t!("agent-worktree-main").to_owned()
            } else {
                winc_editor::git::repo_name(&wt.path)
            };
            let detail = worktree_head_label(wt).unwrap_or_default();
            let selected = self.selected_worktree.as_deref() == Some(wt.path.as_path());
            selected_listed |= selected;
            entries.push((name, detail, selected, Some(wt.path.clone())));
        }
        if !selected_listed && let Some(path) = &self.selected_worktree {
            entries.push((
                winc_editor::git::repo_name(path),
                String::new(),
                true,
                Some(path.clone()),
            ));
        }
        entries
    }

    pub(crate) fn cost_summary(&self) -> Option<String> {
        let (amount, currency) = self.current()?.cost.as_ref()?;
        if currency.eq_ignore_ascii_case("USD") {
            Some(format!("${amount:.2}"))
        } else {
            Some(format!("{amount:.2} {currency}"))
        }
    }

    pub(crate) fn elicitation(&self) -> Option<&ElicitationDraft> {
        self.elicitations
            .iter()
            .find(|draft| Some(&draft.request.session) == self.selected.as_ref())
    }

    pub(crate) fn elicitation_mut(&mut self) -> Option<&mut ElicitationDraft> {
        let selected = self.selected.as_ref()?;
        self.elicitations
            .iter_mut()
            .find(|draft| &draft.request.session == selected)
    }

    pub(crate) fn elicitation_field_focused(&self) -> bool {
        self.tab == Tab::Chat
            && self.approval().is_none()
            && self
                .elicitation()
                .is_some_and(|draft| draft.focused_field.is_some())
    }

    pub(crate) fn active_field_mut(&mut self) -> &mut TextField {
        if self.find_open && self.find_focused {
            return &mut self.find_field;
        }
        if self.history_field_focused() {
            return self
                .history_active_field_mut()
                .expect("focused history field");
        }
        if self.tab == Tab::Chat && self.approval().is_none() {
            let selected = self.selected.as_ref();
            if let Some(index) = self.elicitations.iter().position(|draft| {
                Some(&draft.request.session) == selected && draft.focused_field.is_some()
            }) && let Some(field_idx) = self.elicitations[index].focused_field
                && field_idx < self.elicitations[index].texts.len()
            {
                return &mut self.elicitations[index].texts[field_idx];
            }
        }
        &mut self.field
    }

    /// 返回当前对话中包含 `find_query`（大小写不敏感）的卡片 ordinal 列表。
    pub(crate) fn find_matches(&self) -> Vec<usize> {
        let needle = self.find_query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let Some(conv) = self.current() else {
            return Vec::new();
        };
        let chat = &conv.transcript;
        chat.cards
            .iter()
            .enumerate()
            .filter(|(_, card)| {
                !card.process_hidden && card.item.text.to_lowercase().contains(&needle)
            })
            .map(|(i, _)| chat.first + i)
            .collect()
    }

    pub(crate) fn step_find_match(&mut self, forward: bool) -> bool {
        let matches = self.find_matches();
        if matches.is_empty() {
            self.find_current = 0;
            return false;
        }
        let len = matches.len();
        self.find_current = if forward {
            (self.find_current + 1) % len
        } else {
            self.find_current.checked_sub(1).unwrap_or(len - 1)
        };
        let ordinal = matches[self.find_current];
        if let Some(chat) = self.transcript() {
            chat.anchor = Some((ordinal, 0.0));
            chat.reset_follow_state();
        }
        true
    }

    pub(crate) fn submit_elicitation(&mut self) {
        let Some(draft) = self.elicitation() else {
            return;
        };
        let id = draft.request.id;
        let Some(values) = draft.build_accept() else {
            return;
        };
        self.submit(Command::AnswerElicitation {
            elicitation: id,
            response: ElicitationResponse::Accept(values),
        });
    }

    pub(crate) fn respond_elicitation(&mut self, response: ElicitationResponse) {
        let Some(id) = self.elicitation().map(|draft| draft.request.id) else {
            return;
        };
        self.submit(Command::AnswerElicitation {
            elicitation: id,
            response,
        });
    }

    pub(crate) fn supports_steer(&self) -> bool {
        self.backend == Backend::Codex
    }

    pub(crate) fn current(&self) -> Option<&Conversation> {
        self.conversations.get(self.selected.as_deref()?)
    }

    pub(crate) fn current_mut(&mut self) -> Option<&mut Conversation> {
        self.conversations.get_mut(self.selected.as_deref()?)
    }

    pub(crate) fn transcript(&mut self) -> Option<&mut Transcript> {
        self.current_mut().map(|session| &mut session.transcript)
    }

    pub(crate) fn session_title(&self) -> Option<&str> {
        self.current()
            .map(|session| session.session.title.as_str())
            .filter(|title| !title.is_empty())
    }

    pub(crate) fn changes(&self) -> Option<&BTreeMap<PathBuf, editor::Change>> {
        self.current().map(|session| &session.changes)
    }

    pub(crate) fn busy(&self) -> bool {
        self.current()
            .is_some_and(|s| s.running.is_some() || s.send_request.is_some())
    }

    pub(crate) fn thinking(&self) -> bool {
        let Some(session) = self.current() else {
            return false;
        };
        let Some(turn) = &session.running else {
            return session
                .send_request
                .as_ref()
                .is_some_and(|request| !request.steer);
        };
        if session.transcript.has_buffered_message(turn) {
            return false;
        }
        !session.transcript.cards.iter().rev().any(|card| {
            &card.turn == turn
                && match card.item.kind {
                    ItemKind::User => false,
                    ItemKind::Message => !card.item.text.trim().is_empty(),
                    _ => true,
                }
        })
    }

    pub(crate) fn turn_elapsed(&self) -> Option<Duration> {
        match self.current()?.timing.as_ref()? {
            TurnTiming::Running(start) => Some(start.elapsed()),
            TurnTiming::Finished(elapsed) => Some(*elapsed),
        }
    }

    pub(crate) fn any_active(&self) -> bool {
        self.opening.is_some() || self.has_active_task()
    }

    pub(super) fn has_active_task(&self) -> bool {
        self.conversations.values().any(|s| {
            s.running.is_some()
                || s.send_request.is_some()
                || s.compact_request.is_some()
                || s.pending_restore.send_after_restore
        }) || self.opening.is_some_and(|opening| opening.send)
            || self.follow_up_opening.is_some()
            || (self.connection == Connection::Connecting && !self.follow_up_pending.is_empty())
            || !self.approvals.is_empty()
            || !self.elicitations.is_empty()
    }

    /// Returns the state summarized by the worktree tab icon.
    pub(crate) fn workspace_state(&self) -> WorktreeAgentState {
        if !self.approvals.is_empty() || !self.elicitations.is_empty() {
            return WorktreeAgentState::Waiting;
        }
        if self.any_active()
            || self
                .conversations
                .values()
                .any(|session| session.status == Some(TurnStatus::Running))
        {
            return WorktreeAgentState::Running;
        }
        let status = self
            .current()
            .and_then(|session| session.status)
            .or_else(|| {
                self.conversations
                    .values()
                    .filter_map(|session| session.status)
                    .max_by_key(|status| match status {
                        TurnStatus::Running => 3,
                        TurnStatus::Failed | TurnStatus::Interrupted => 2,
                        TurnStatus::Completed => 1,
                    })
            });
        match status {
            Some(TurnStatus::Running) => WorktreeAgentState::Running,
            Some(TurnStatus::Completed) => WorktreeAgentState::Completed,
            Some(TurnStatus::Failed | TurnStatus::Interrupted) => WorktreeAgentState::Failed,
            None => WorktreeAgentState::Idle,
        }
    }

    pub(crate) fn backend_switch_blocked(&self) -> bool {
        let initializing_new_session = self.opening.is_some_and(|opening| opening.is_new)
            && self.conversations.values().all(|session| {
                session.running.is_none()
                    && session.send_request.is_none()
                    && session.compact_request.is_none()
            })
            && self.approvals.is_empty()
            && self.elicitations.is_empty();
        self.any_active() && !initializing_new_session
    }

    pub(crate) fn can_send(&self) -> bool {
        (!self.plan_only || self.plan_mode())
            && self.connection == Connection::Ready
            && self.catalog_ready()
            && self.opening.is_none()
            && self.approval().is_none()
            && self.elicitation().is_none()
            && self.current().is_none_or(|session| {
                session.send_request.is_none()
                    && session.stop_request.is_none()
                    && session.compact_request.is_none()
                    && !session.pending_restore.send_after_restore
            })
            && self.current().is_none_or(|session| session.loaded)
            && (!self.field.text().trim().is_empty()
                || !self.attachments.is_empty()
                || !self.images.is_empty())
    }

    pub(crate) fn can_stop(&self) -> bool {
        self.current()
            .is_some_and(|s| s.running.is_some() && s.stop_request.is_none())
    }

    /// 返回当前面板是否已进入可强制断开重连/重试的无响应状态。
    pub(crate) fn stall_state(
        &self,
        now: Instant,
        idle_timeout: Option<Duration>,
    ) -> Option<StallReason> {
        if self.connection == Connection::Connecting {
            return self
                .connecting_since
                .filter(|since| now.saturating_duration_since(*since) >= CONNECT_STALL_TIMEOUT)
                .map(|_| StallReason::Connecting);
        }
        if self.connection != Connection::Ready {
            return None;
        }
        let session = self.current()?;
        if session.running.is_some()
            && (session.stop_failed
                || session
                    .stop_requested_at
                    .is_some_and(|at| now.saturating_duration_since(at) >= STOP_STALL_TIMEOUT))
        {
            return Some(StallReason::Stopping);
        }
        if self.approval().is_some() || self.elicitation().is_some() {
            return None;
        }
        let active = session.running.is_some()
            || session.send_request.is_some()
            || session.compact_request.is_some();
        if active
            && let Some(limit) =
                idle_timeout.map(|base| effective_idle_timeout(base, session.has_active_tool()))
            && session
                .last_activity
                .is_some_and(|last| now.saturating_duration_since(last) >= limit)
        {
            return Some(StallReason::Idle);
        }
        None
    }

    /// 返回下一次可能跨过无响应阈值的时间点，用于定时器唤醒刷新 UI。
    pub(crate) fn next_stall_wake(
        &self,
        now: Instant,
        idle_timeout: Option<Duration>,
    ) -> Option<Instant> {
        if self.stall_state(now, idle_timeout).is_some() {
            return None;
        }
        if self.connection == Connection::Connecting {
            return self
                .connecting_since
                .map(|since| since + CONNECT_STALL_TIMEOUT);
        }
        if self.connection != Connection::Ready {
            return None;
        }
        let session = self.current()?;
        let stop_wake = session
            .running
            .as_ref()
            .and(session.stop_requested_at)
            .map(|at| at + STOP_STALL_TIMEOUT);
        let idle_wake = if self.approval().is_none()
            && self.elicitation().is_none()
            && (session.running.is_some()
                || session.send_request.is_some()
                || session.compact_request.is_some())
        {
            idle_timeout
                .map(|base| effective_idle_timeout(base, session.has_active_tool()))
                .and_then(|limit| session.last_activity.map(|last| last + limit))
        } else {
            None
        };
        stop_wake.into_iter().chain(idle_wake).min()
    }

    pub(crate) fn approval(&self) -> Option<&Approval> {
        self.approvals
            .iter()
            .find(|approval| Some(&approval.turn.session) == self.selected.as_ref())
    }

    #[cfg(test)]
    pub(crate) fn status(&self) -> std::borrow::Cow<'_, str> {
        self.status_for(None)
    }

    pub(super) fn progress_label(&self, now: Instant) -> &'static str {
        use winc_editor::proxy::TunnelStatus;
        let Some(session) = self.current() else {
            return t!("agent-running");
        };
        if session.has_active_tool() {
            return t!("agent-health-tool");
        }
        let idle = session
            .last_activity
            .map_or(0, |last| now.saturating_duration_since(last).as_secs());
        if idle >= 30 {
            match winc_editor::proxy::agent_tunnel_status() {
                TunnelStatus::Connecting { .. } | TunnelStatus::Reconnecting { .. } => {
                    return t!("agent-health-reconnecting");
                }
                TunnelStatus::Failed { .. } | TunnelStatus::Stopped => {
                    return t!("agent-health-offline");
                }
                _ => {}
            }
        }
        if idle >= 60 {
            t!("agent-health-quiet")
        } else if idle >= 30 {
            t!("agent-health-check")
        } else if idle >= 15 {
            t!("agent-health-wait")
        } else if session.turn_has_output {
            t!("agent-health-output")
        } else {
            t!("agent-running")
        }
    }

    pub(crate) fn status_for(&self, stall: Option<StallReason>) -> std::borrow::Cow<'_, str> {
        if let Some(reason) = stall {
            return match reason {
                StallReason::Connecting => t!("agent-connect-stalled").into(),
                StallReason::Stopping => t!("agent-stop-stalled").into(),
                StallReason::Idle => t!("agent-stalled").into(),
            };
        }
        if let Some(error) = self.error.as_deref() {
            return std::borrow::Cow::Borrowed(error);
        }
        match self.connection {
            Connection::Connecting => t!("agent-connecting", name = self.backend.name()).into(),
            Connection::Login => match self.backend {
                Backend::Codex => t!("agent-login").into(),
                Backend::Antigravity => t!("agent-antigravity-login").into(),
                Backend::OpenCode => t!("agent-opencode-login").into(),
                Backend::Claude => t!("agent-backend-login", name = self.backend.name()).into(),
            },
            Connection::Unavailable => t!("agent-unavailable", name = self.backend.name()).into(),
            Connection::Ready if self.approval().is_some() => t!("agent-awaiting").into(),
            Connection::Ready if self.elicitation().is_some() => t!("agent-awaiting-input").into(),
            Connection::Ready if self.opening.is_some() => t!("agent-opening").into(),
            Connection::Ready if self.compacting() => t!("agent-compact-started").into(),
            Connection::Ready if self.busy() => self.progress_label(Instant::now()).into(),
            Connection::Ready => match self.current().and_then(|s| s.status) {
                Some(TurnStatus::Interrupted) => t!("agent-interrupted").into(),
                Some(TurnStatus::Completed) => t!("agent-completed").into(),
                Some(TurnStatus::Failed) => t!("agent-failed", name = self.backend.name()).into(),
                Some(TurnStatus::Running) => t!("agent-running").into(),
                None => t!("agent-ready").into(),
            },
        }
    }

    pub(crate) fn history_trimmed(&self) -> Option<(usize, usize)> {
        self.current()?.history_trimmed
    }

    pub(crate) fn submit(&mut self, command: Command) -> Option<u64> {
        let backend = self.backend;
        let Some(provider) = &mut self.provider else {
            return None;
        };
        match provider.submit(command) {
            Ok(id) => {
                self.error = None;
                Some(id)
            }
            Err(error) => {
                self.error = Some(match error {
                    SubmitError::Busy => t!("agent-queue-full", name = backend.name()),
                    SubmitError::Disconnected => {
                        t!("agent-disconnected", name = backend.name())
                    }
                    SubmitError::PromptTooLarge => t!("agent-prompt-too-large").into(),
                });
                None
            }
        }
    }

    pub(crate) fn scroll_viewport(&mut self, pixels: f32) {
        if self.tab == Tab::Chat && self.approval().is_none() && self.elicitation().is_none() {
            let viewport = self.viewport.h;
            if let Some(session) = self.current_mut() {
                session.transcript.scroll(pixels, viewport);
                if session.transcript.anchor.is_some() {
                    session.flush_stream();
                }
            }
        } else {
            self.scroll = (self.scroll + pixels).clamp(0.0, self.max_scroll);
        }
    }

    pub(crate) fn older(&self) -> Option<bool> {
        let session = self.current()?;
        session.older_cursor.as_ref()?;
        (session.loaded && session.transcript.cards.len() < MAX_CARDS)
            .then_some(session.older_request.is_none())
    }

    pub(crate) fn load_older(&mut self) {
        if self.older() != Some(true) {
            return;
        }
        let Some(session) = self.current() else {
            return;
        };
        let Some(cursor) = session.older_cursor.clone() else {
            return;
        };
        let command = Command::Older {
            session: session.session.id.clone(),
            cursor,
        };
        if let Some(id) = self.submit(command) {
            let viewport = self.viewport.h;
            let session = self.current_mut().expect("selected session");
            session.older_request = Some(id);
            if session.transcript.anchor.is_none() {
                let (row, offset) = session.transcript.bottom(viewport);
                session.transcript.anchor = Some((session.transcript.first + row, offset));
            }
        }
    }

    pub(crate) fn new_conversation(&mut self, send: bool) {
        self.auto_resume_request = None;
        let command = self.pending_bot_id.as_ref()
            .and_then(|id| self.bot_mentions.iter().find(|bot| &bot.id == id))
            .and_then(|bot| bot.workspace_binding.clone())
            .map_or(Command::NewSession, |(project, home)| Command::NewBotSession(project, home));
        if self.connection == Connection::Ready
            && self.opening.is_none()
            && let Some(id) = self.submit(command)
        {
            self.opening = Some(Opening {
                request: id,
                send,
                is_new: true,
            });
        }
    }

    pub(crate) fn queued(&self) -> impl Iterator<Item = &QueuedMessage> {
        self.current()
            .into_iter()
            .flat_map(|session| session.queue.iter())
    }

    pub(crate) fn editing_queue(&self) -> bool {
        self.current()
            .is_some_and(|session| session.editing.is_some())
    }

    /// 返回当前会话最近一次提交的非空用户消息（优先取 `last_submission`，否则回退到转录中的最后一条用户消息）。
    fn latest_user_message(&self) -> Option<&str> {
        let session = self.current()?;
        session
            .last_submission
            .as_ref()
            .map(|msg| msg.text.trim())
            .filter(|text| !text.is_empty())
            .or_else(|| {
                session
                    .transcript
                    .cards
                    .iter()
                    .rev()
                    .filter(|card| card.item.kind == ItemKind::User)
                    .map(|card| card.item.text.trim())
                    .find(|text| !text.is_empty())
            })
    }

    /// 输入框为空时，填入最新一次输入的消息（并把光标移到末尾）。
    pub(crate) fn recall_latest_input(&mut self) -> bool {
        if !self.field.text().is_empty() {
            return false;
        }
        if let Some(latest) = self.latest_user_message().map(str::to_owned) {
            self.field.remember_text(&latest);
        }
        self.field.recall(true)
    }

    pub(crate) fn draft_message(&self) -> QueuedMessage {
        QueuedMessage {
            text: self.field.text().to_owned(),
            attachments: self.attachments.clone(),
            images: self.images.clone(),
        }
    }

    pub(crate) fn put_draft(&mut self, draft: QueuedMessage) {
        self.field.set_text(&draft.text);
        self.attachments = draft.attachments;
        self.images = draft.images;
    }

    pub(crate) fn enqueue(&mut self) {
        if !self.can_send() {
            return;
        }
        let mut draft = self.draft_message();
        draft.text = draft.text.trim().to_owned();
        let Some(session) = self.current_mut() else {
            return;
        };
        if let Some((index, previous)) = session.editing.take() {
            session.queue.insert(index.min(session.queue.len()), draft);
            self.put_draft(previous);
        } else {
            session.queue.push_back(draft);
            self.field.set_text("");
            self.attachments.clear();
            self.images.clear();
        }
    }

    pub(crate) fn send_queued(&mut self, session_id: &str, index: usize, immediate: bool) {
        let Some(session) = self.conversations.get(session_id) else {
            return;
        };
        if self.connection != Connection::Ready
            || !session.loaded
            || session.send_request.is_some()
            || session.stop_request.is_some()
            || session.compact_request.is_some()
            || self
                .approvals
                .iter()
                .any(|approval| approval.turn.session == session_id)
            || (session.running.is_some() && (!immediate || !self.supports_steer()))
        {
            return;
        }
        if let Some(draft) = session.queue.get(index).cloned() {
            self.send_message(session_id, draft, Some(index));
        }
    }

    pub(crate) fn send(&mut self) {
        if self.workspace_prompt.is_some() {
            return;
        }
        let has_draft = !self.field.text().trim().is_empty()
            || !self.attachments.is_empty()
            || !self.images.is_empty();
        // 即时草稿 Tab：正在连接或创建新会话时允许直接按发送，就绪后自动发出。
        if has_draft
            && (self.pending_new_session || self.opening.is_some_and(|o| o.is_new))
            && (self.connection != Connection::Ready || self.opening.is_some())
        {
            if let Some(opening) = self.opening.as_mut().filter(|o| o.is_new) {
                opening.send = true;
            } else {
                self.send_when_opened = true;
            }
            return;
        }
        if !self.can_send() {
            return;
        }
        if self.needs_workspace_prompt() {
            self.workspace_prompt = Some(WorkspacePrompt { scroll: 0 });
            return;
        }
        let Some(session_id) = self.selected.clone() else {
            self.new_conversation(true);
            return;
        };
        self.send_message(&session_id, self.draft_message(), None);
    }

    pub(super) fn send_message(&mut self, session_id: &str, draft: QueuedMessage, queue_index: Option<usize>) {
        let Some(session) = self.conversations.get(session_id) else {
            return;
        };
        if self.plan_only && !self.capabilities.plan_mode && !actions::conversation_in_plan(session)
        {
            return;
        }
        let mut prompt = draft.text.trim().to_owned();
        for attachment in &draft.attachments {
            attachment.append_to(&mut prompt);
        }
        let images = draft.images.iter().map(|image| image.png.clone()).collect();
        let steer = session.running.is_some();
        let command = if let Some(turn) = session.running.clone() {
            Command::Steer {
                turn,
                text: prompt,
                images,
            }
        } else {
            let bot_context = if !session.system_prompt_sent
                && session.transcript.cards.is_empty()
                && session.finished.is_none()
            {
                session
                    .system_prompt
                    .as_deref()
                    .and_then(format_bot_system_prompt)
            } else {
                None
            };
            let mentioned = format_mentioned_bots_context(&draft.text, &self.bot_mentions);
            let context = match (bot_context, mentioned) {
                (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            Command::Send {
                session: session_id.to_owned(),
                text: prompt,
                workspace_binding: session.bot_id.as_ref().and_then(|id| {
                    self.bot_mentions.iter().find(|bot| &bot.id == id)?.workspace_binding.clone()
                }),
                context,
                images,
                model: self.model_for(Some(session)).map(|model| model.id.clone()),
                effort: self.effort_for(Some(session)).map(str::to_owned),
                permissions: session.permissions,
                plan_mode: self.capabilities.plan_mode && (self.plan_only || session.plan_mode),
            }
        };
        let submission = Submission {
            queued: queue_index.is_some(),
            id: 0,
            steer,
            text: draft.text,
            attachments: draft.attachments,
            images: draft.images,
        };
        self.finish_send_message(session_id, command, submission, queue_index);
    }

    pub(super) fn finish_send_message(
        &mut self,
        session_id: &str,
        command: Command,
        submission: Submission,
        queue_index: Option<usize>,
    ) {
        let Some(session) = self.conversations.get(session_id) else {
            return;
        };
        let steer = submission.steer;
        let usage_before = session.tokens;
        if !steer
            && !submission.text.trim().eq_ignore_ascii_case("/compact")
            && let Some(compact) = self.auto_compact_command(session)
        {
            let request = self.submit(compact);
            let session = self
                .conversations
                .get_mut(session_id)
                .expect("sending session");
            if let Some(request) = request {
                if let Some(index) = queue_index {
                    session.queue.remove(index);
                }
                session.compact_request = Some(request);
                session.last_activity = Some(Instant::now());
                session.auto_compaction = Some(AutoCompaction {
                    turn: None,
                    usage_before,
                    command,
                    submission,
                    queue_index,
                });
                if queue_index.is_none() {
                    self.show_tab(Tab::Chat);
                }
            } else {
                session.status = Some(TurnStatus::Failed);
            }
        } else if self.submit_message(session_id, command, submission).is_ok()
            && let Some(index) = queue_index
        {
            self.conversations
                .get_mut(session_id)
                .expect("queued session")
                .queue
                .remove(index);
        }
    }

    fn auto_compact_command(&self, session: &Conversation) -> Option<Command> {
        if self.follow_up.as_ref() == Some(&session.session.id) {
            return None;
        }
        let (_, used, window) = session.tokens;
        if used <= 400_000
            && !window
                .is_some_and(|window| window > 0 && u128::from(used) * 10 > u128::from(window) * 9)
        {
            return None;
        }
        if self.capabilities.compact {
            return Some(Command::Compact(session.session.id.clone()));
        }
        session
            .commands
            .iter()
            .any(|command| command.name.eq_ignore_ascii_case("compact"))
            .then(|| Command::Send {
                session: session.session.id.clone(),
                text: "/compact".into(),
                context: None,
                workspace_binding: None,
                images: Vec::new(),
                model: None,
                effort: None,
                permissions: session.permissions,
                plan_mode: false,
            })
    }

    fn submit_message(
        &mut self,
        session_id: &str,
        command: Command,
        mut submission: Submission,
    ) -> Result<(), Submission> {
        let Some(id) = self.submit(command) else {
            return Err(submission);
        };
        let submitted = submission.text.trim().to_owned();
        let queued = submission.queued;
        submission.id = id;
        let session = self
            .conversations
            .get_mut(session_id)
            .expect("sending session");
        if !queued {
            session.flush_stream();
            session.transcript.continue_follow_on_send();
            if !submission.steer {
                session.timing = None;
            }
        }
        session.last_activity = Some(Instant::now());
        if !submission.steer {
            session.turn_has_output = false;
            session.stop_failed = false;
            session.stop_requested_at = None;
            session.system_prompt_sent = true;
        }
        let show_chat = !queued && self.selected.as_deref() == Some(session_id);
        session.send_request = Some(submission);
        if !queued && !submitted.is_empty() {
            self.field.remember_text(&submitted);
        }
        if show_chat {
            self.show_tab(Tab::Chat);
        }
        Ok(())
    }

    pub(super) fn finish_auto_compaction(&mut self, turn: &TurnKey, status: TurnStatus) {
        let Some(session) = self.conversations.get_mut(&turn.session) else {
            return;
        };
        if !session
            .auto_compaction
            .as_ref()
            .is_some_and(|pending| pending.turn.as_ref() == Some(turn))
        {
            return;
        }
        session.compact_request = None;
        if status != TurnStatus::Completed {
            session.fail_auto_compaction();
            self.error = Some(t!("agent-auto-compact-failed").into());
            return;
        }
        let AutoCompaction {
            command,
            submission,
            usage_before,
            queue_index,
            ..
        } = session.auto_compaction.take().expect("matching compaction");
        if session.tokens == usage_before {
            session.tokens = (0, 0, None);
        }
        if let Err(submission) = self.submit_message(&turn.session, command, submission) {
            let session = self
                .conversations
                .get_mut(&turn.session)
                .expect("compacted session");
            if let Some(index) = queue_index {
                session.restore_queued_submission(index, submission);
            }
            session.status = Some(TurnStatus::Failed);
        }
    }

    pub(crate) fn acknowledge_submission(&mut self, session_id: &str, request: u64, steer: bool) {
        let Some(session) = self.conversations.get_mut(session_id) else {
            return;
        };
        if !session
            .send_request
            .as_ref()
            .is_some_and(|sent| sent.id == request && sent.steer == steer)
        {
            return;
        }
        let sent = session.send_request.take().expect("matching submission");
        if !steer {
            session.last_submission = Some(QueuedMessage {
                text: sent.text.clone(),
                attachments: sent.attachments.clone(),
                images: sent.images.clone(),
            });
        }
        self.seed_title(session_id, &sent.text);
        if sent.queued {
            return;
        }
        let session = self
            .conversations
            .get_mut(session_id)
            .expect("matching session");
        let (field, attachments, images) = if self.selected.as_deref() == Some(session_id) {
            (&mut self.field, &mut self.attachments, &mut self.images)
        } else {
            (
                &mut session.draft,
                &mut session.attachments,
                &mut session.images,
            )
        };
        field.remember_text(sent.text.trim());
        if field.text() == sent.text {
            field.set_text("");
        }
        attachments.retain(|current| {
            !sent
                .attachments
                .iter()
                .any(|sent| std::rc::Rc::ptr_eq(sent, current))
        });
        images.retain(|current| {
            !sent
                .images
                .iter()
                .any(|sent| std::rc::Rc::ptr_eq(sent, current))
        });
    }

    pub(crate) fn stop(&mut self) {
        let Some(turn) = self.current().and_then(|s| s.running.clone()) else {
            return;
        };
        if self.can_stop()
            && let Some(id) = self.submit(Command::Stop(turn))
        {
            let session = self.current_mut().expect("selected session");
            session.stop_request = Some(id);
            session.stop_requested_at = Some(Instant::now());
            session.stop_failed = false;
        }
    }

    /// 判断该面板是否承载着手动会话或正在发起手动新建请求（避免被派工会话打扰）。
    pub(crate) fn has_manual_activity(&self) -> bool {
        self.pending_new_session
            || self
                .opening
                .is_some_and(|opening| opening.is_new && !self.dispatch_opening)
            || self.conversations.values().any(|c| c.dispatch_id.is_none())
    }

    /// 判断该面板的实际连接模式是否与派工目标 `skip_permissions` 兼容。
    ///
    /// - 已有 `provider` 时，必须精确匹配 `provider_skip_permissions == Some(target_skip)`；
    ///   模式未知（`None`）或不匹配一律视为不兼容。
    /// - 尚无 `provider` 时，若队列或失败占位已绑定另一模式，也视为不兼容。
    pub(crate) fn antigravity_dispatch_compatible(&self, target_skip: bool) -> bool {
        if self.provider.is_some() {
            return self.provider_skip_permissions == Some(target_skip);
        }
        if !self.dispatch_queue.is_empty() {
            return self.antigravity_skip_permissions == target_skip
                && self
                    .dispatch_queue
                    .iter()
                    .all(|d| d.skip_permissions == Some(target_skip));
        }
        if !self.failed_dispatches.is_empty() && self.antigravity_skip_permissions != target_skip {
            return false;
        }
        true
    }

    /// 校验队首待派工请求是否与当前连接的实际 `skip_permissions` 模式一致。
    pub(crate) fn can_open_head_dispatch(&self) -> bool {
        let Some(head) = self.dispatch_queue.front() else {
            return false;
        };
        if self.backend != Backend::Antigravity {
            return true;
        }
        let Some(target_skip) = head.skip_permissions else {
            return false;
        };
        self.provider.is_some() && self.provider_skip_permissions == Some(target_skip)
    }

    /// 记录一条在连接前或权限校验阶段失败/被拒的派工占位（不会写入 `dispatch_queue` 或 `conversations`）。
    pub(crate) fn record_failed_dispatch(
        &mut self,
        backend: Backend,
        dispatch_id: String,
        title: String,
        error_code: &'static str,
        order: Option<u64>,
    ) {
        let assigned_order = order.unwrap_or_else(next_global_session_order);
        self.next_session_order = self.next_session_order.max(assigned_order);
        self.failed_dispatches.push(FailedDispatch {
            backend,
            dispatch_id,
            title,
            error_code,
            order: assigned_order,
        });
    }

    /// 弹出并安全拒绝队首派工请求，避免其在错误连接模式下继续创建会话或永久卡在队列中。
    pub(crate) fn reject_head_dispatch(&mut self, error_code: &'static str) {
        if let Some(dispatch) = self.dispatch_queue.pop_front() {
            self.dispatch_opening = false;
            let pending_order = self.pending_session_order.take();
            self.record_failed_dispatch(
                self.backend,
                dispatch.dispatch_id,
                dispatch.title,
                error_code,
                pending_order,
            );
        }
    }

    /// 在当前连接就绪且无在途 `opening` 时，严格按实际连接模式启动队首派工；
    /// 权限不匹配或提交失败时安全拒绝并继续检查后续队列项。
    pub(crate) fn start_next_dispatch(&mut self) {
        while !self.dispatch_queue.is_empty() {
            if !self.can_open_head_dispatch() {
                self.reject_head_dispatch("rejected");
                continue;
            }
            self.dispatch_opening = true;
            self.new_conversation(false);
            if self.opening.is_none() {
                self.reject_head_dispatch("failed");
                continue;
            }
            break;
        }
    }

    /// 切换 Antigravity `skip_permissions` 独立进程池前的清理，不动其他会话状态与 `catalog`。
    pub(crate) fn prepare_permission_pool_switch(&mut self) {
        self.permissions_open = false;
        self.worktree_open = false;
        self.auto_resume_request = None;
        self.opening = None;
        self.dispatch_opening = false;
        self.preload_requests.clear();
        self.follow_up_opening = None;
        self.follow_up_failed = false;
    }

    /// 绑定新的 Antigravity `skip_permissions` 进程池 `provider`，仅重置当前目标会话的 `loaded`
    /// 以触发 `Event::Ready` 自动恢复；保留 `catalog` 及其他会话的 `loaded`/`transcript`/`draft`/`queue`。
    pub(crate) fn finish_permission_pool_switch(&mut self, provider: Box<dyn AgentProvider>) {
        self.provider = Some(provider);
        self.connection = Connection::Connecting;
        self.connecting_since = Some(Instant::now());
        self.error = None;
        if let Some(selected) = self.selected.clone()
            && let Some(session) = self.conversations.get_mut(&selected)
        {
            session.loaded = false;
            session.older_request = None;
        }
    }

    /// 强制断开当前后端连接并记录重试上下文，随后由调用方重新建立连接。
    pub(crate) fn prepare_force_reconnect(&mut self) {
        let mut pending_retry = None;
        let mut captured_queued_send_session: Option<String> = None;
        let mut captured_compaction_session: Option<String> = None;
        if let Some(selected_id) = self.selected.clone()
            && self.follow_up.as_deref() != Some(selected_id.as_str())
            && let Some(session) = self.conversations.get(&selected_id)
        {
            if let Some(sent) = session.send_request.as_ref().filter(|sent| !sent.steer) {
                if sent.queued {
                    captured_queued_send_session = Some(selected_id.clone());
                }
                pending_retry = Some(PendingRetry {
                    message: QueuedMessage {
                        text: sent.text.clone(),
                        attachments: sent.attachments.clone(),
                        images: sent.images.clone(),
                    },
                    auto_send: true,
                });
            } else if let Some(pending) = session.auto_compaction.as_ref() {
                captured_compaction_session = Some(selected_id.clone());
                pending_retry = Some(PendingRetry {
                    message: QueuedMessage {
                        text: pending.submission.text.clone(),
                        attachments: pending.submission.attachments.clone(),
                        images: pending.submission.images.clone(),
                    },
                    auto_send: true,
                });
            } else if session.running.is_some()
                && let Some(last) = session.last_submission.clone()
            {
                pending_retry = Some(PendingRetry {
                    message: last,
                    auto_send: !session.turn_has_output && !session.has_active_tool(),
                });
            }
        }
        self.rate_limits.clear();
        self.account_tier = None;
        self.rate_limits_request = None;
        self.rate_limits_refresh = None;
        self.auto_resume_request = None;
        self.provider = None;
        self.provider_skip_permissions = None;
        self.connection = Connection::Unavailable;
        self.connecting_since = None;
        self.follow_up_opening = None;
        self.opening = None;
        self.dispatch_opening = false;
        self.approvals.clear();
        self.elicitations.clear();
        self.error = None;
        for (id, session) in &mut self.conversations {
            session.flush_stream();
            if captured_queued_send_session.as_deref() != Some(id.as_str())
                && let Some(sent) = session.send_request.as_ref().filter(|sent| sent.queued)
            {
                session.queue.push_front(QueuedMessage {
                    text: sent.text.clone(),
                    attachments: sent.attachments.clone(),
                    images: sent.images.clone(),
                });
            }
            session.loaded = false;
            session.older_request = None;
            session.compact_request = None;
            if captured_compaction_session.as_deref() == Some(id.as_str()) {
                session.auto_compaction = None;
            } else {
                session.fail_auto_compaction();
            }
            if session.running.take().is_some() || session.send_request.take().is_some() {
                session.status = Some(TurnStatus::Interrupted);
            }
            session.finish_timing();
            session.send_request = None;
            session.stop_request = None;
            session.stop_requested_at = None;
            session.stop_failed = false;
            session.last_activity = None;
            session.turn_has_output = false;
            session.last_submission = None;
        }
        self.pending_retry = pending_retry;
    }

    pub(super) fn restore_retry_draft(&mut self, message: QueuedMessage) {
        if self.field.text().trim().is_empty()
            && self.attachments.is_empty()
            && self.images.is_empty()
        {
            self.put_draft(message);
        }
    }

    pub(super) fn maybe_complete_pending_retry(&mut self) {
        if self.pending_retry.is_none() {
            return;
        }
        if self.connection != Connection::Ready
            || self.opening.is_some()
            || !self.catalog_ready()
            || self.approval().is_some()
            || self.elicitation().is_some()
        {
            return;
        }
        let Some(selected) = self.selected.clone() else {
            return;
        };
        let Some(conv) = self.conversations.get(&selected) else {
            return;
        };
        if !conv.loaded || conv.pending_restore.has_pending_work() {
            return;
        }
        let retry = self.pending_retry.take().expect("pending retry");
        if conv.running.is_some() || conv.send_request.is_some() || conv.compact_request.is_some() {
            return;
        }
        if retry.auto_send && (!self.plan_only || self.plan_mode()) {
            self.send_message(&selected, retry.message, None);
        } else {
            self.restore_retry_draft(retry.message);
            self.error = Some(t!("agent-force-reconnected-draft").into());
        }
    }

    pub(crate) fn flush_all_streams(&mut self) {
        for session in self.conversations.values_mut() {
            session.flush_stream();
            session.transcript.reset_follow_state();
        }
    }

    #[cfg(test)]
    pub(crate) fn event(&mut self, event: Event) {
        self.ingest_event(event, false);
    }

    fn notification_session_title<'a>(&'a self, session: &'a str) -> &'a str {
        let title = self
            .conversations
            .get(session)
            .map_or("", |conversation| conversation.session.title.trim());
        if title.is_empty() {
            winc_agent::prefix(session, 8)
        } else {
            winc_agent::prefix(title, 160)
        }
    }

    fn is_viewing_session(&self, session: &str, pane_focused: bool) -> bool {
        pane_focused
            && self.shown
            && self.tab == Tab::Chat
            && self.selected.as_deref() == Some(session)
    }

    pub(crate) fn completion_notice(
        &self,
        event: &Event,
        pane_focused: bool,
    ) -> Option<AgentNotification> {
        let Event::TurnEnded(turn, TurnStatus::Completed) = event else {
            return None;
        };
        let conversation = self.conversations.get(&turn.session)?;
        if self.follow_up.as_ref() == Some(&turn.session)
            || conversation.running.as_ref() != Some(turn)
            || conversation.auto_compaction.is_some()
            || self.is_viewing_session(&turn.session, pane_focused)
        {
            return None;
        }
        let title = self.notification_session_title(&turn.session);
        Some(AgentNotification {
            kind: AgentNotificationKind::Completed,
            body: t!("agent-notification-completed-body", session = title),
            workspace: self.root.clone()?,
            session: turn.session.clone(),
            backend: self.backend,
        })
    }

    /// Builds a system notification when a new approval or user-input request arrives outside the focused chat.
    pub(crate) fn attention_notice(
        &self,
        event: &Event,
        pane_focused: bool,
    ) -> Option<AgentNotification> {
        let (kind, session, body) = match event {
            Event::Approval(approval) => {
                let session = approval.turn.session.as_str();
                if self.follow_up.as_ref() == Some(&approval.turn.session)
                    || self.approvals.iter().any(|known| known.id == approval.id)
                    || self.is_viewing_session(session, pane_focused)
                {
                    return None;
                }
                let action = match approval.kind {
                    winc_agent::ApprovalKind::Command => t!("agent-approve-command"),
                    winc_agent::ApprovalKind::Files => t!("agent-approve-files"),
                    winc_agent::ApprovalKind::Permissions => t!("agent-approve-permissions"),
                };
                let title = self.notification_session_title(session);
                (
                    AgentNotificationKind::Approval,
                    session,
                    t!(
                        "agent-notification-approval-body",
                        name = self.backend.name(),
                        session = title,
                        action = action
                    ),
                )
            }
            Event::Elicitation(elicit) => {
                let session = elicit.session.as_str();
                if self.follow_up.as_ref() == Some(&elicit.session)
                    || self
                        .elicitations
                        .iter()
                        .any(|known| known.request.id == elicit.id)
                    || self.is_viewing_session(session, pane_focused)
                {
                    return None;
                }
                let title = self.notification_session_title(session);
                (
                    AgentNotificationKind::Input,
                    session,
                    t!(
                        "agent-notification-input-body",
                        name = self.backend.name(),
                        session = title
                    ),
                )
            }
            _ => return None,
        };
        Some(AgentNotification {
            kind,
            body,
            workspace: self.root.clone()?,
            session: session.to_owned(),
            backend: self.backend,
        })
    }
}

pub(crate) fn append(target: &mut String, text: &str, limit: usize) {
    target.push_str(winc_agent::prefix(text, limit.saturating_sub(target.len())));
}

pub(crate) fn worktree_head_label(wt: &winc_editor::git::Worktree) -> Option<String> {
    match wt.head.as_ref()? {
        winc_editor::git::Head::Branch(name) => Some(name.clone()),
        winc_editor::git::Head::Detached(oid) => {
            Some(t!("agent-worktree-detached", oid = oid.as_str()))
        }
    }
}

pub(crate) fn next_agent_worktree_branch(
    branches: &[winc_editor::git::Branch],
    worktrees: &[winc_editor::git::Worktree],
) -> String {
    let mut index = 1usize;
    loop {
        let candidate = format!("agent-{index}");
        let taken_branch = branches.iter().any(|b| !b.remote && b.name == candidate);
        let taken_tree = worktrees
            .iter()
            .any(|w| w.branch() == Some(candidate.as_str()));
        if !taken_branch && !taken_tree {
            return candidate;
        }
        index += 1;
    }
}

pub(crate) fn failure(backend: Backend, error: Failure) -> String {
    match error {
        Failure::ExecutableNotFound => match backend {
            Backend::Codex => t!("agent-no-executable").into(),
            Backend::Claude => t!("agent-no-claude").into(),
            Backend::Antigravity => t!("agent-no-antigravity").into(),
            Backend::OpenCode => t!("agent-no-opencode").into(),
        },
        Failure::Workspace => t!("agent-no-workspace", name = backend.name()),
        Failure::Start | Failure::Exited => t!("agent-disconnected", name = backend.name()),
        Failure::Protocol => t!("agent-protocol", name = backend.name()),
        Failure::Timeout => t!("agent-timeout", name = backend.name()),
        Failure::Rejected(code) => t!("agent-rejected", name = backend.name(), code = code),
    }
}

#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;
