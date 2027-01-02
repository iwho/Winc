use super::*;

/// 流式尾巴渐变在最后一次出字后继续保留的时间，之后完全展开。
const STREAM_FADE_LINGER: Duration = Duration::from_millis(320);

#[derive(Clone, Copy)]
pub(crate) struct ProcessSummary {
    pub(crate) tools: usize,
    pub(crate) expanded: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ToolBoxInfo {
    /// 本轮统一工具滚动框内的全部工具卡片在 `Transcript.cards` 中的下标（保持时间顺序）。
    pub(crate) members: Vec<usize>,
    /// 工具列表完整内容高度（逻辑像素）。
    pub(crate) content_height: f32,
    /// 工具列表内已展开卡片相较单行收起高度的额外增量之和。
    pub(crate) expanded_extra: f32,
}

impl ToolBoxInfo {
    /// 计算工具框当前应展示的可视高度：
    /// 默认以 5 行高度（[`TOOL_BOX_MAX_HEIGHT`]）为上限；工具卡片展开时叠加其展开高度，
    /// 并受 [`TOOL_BOX_EXPANDED_MAX_HEIGHT`] 限制以免一次撑开过多。
    pub(crate) fn visible_height(&self) -> f32 {
        let cap =
            (TOOL_BOX_MAX_HEIGHT + self.expanded_extra.max(0.0)).min(TOOL_BOX_EXPANDED_MAX_HEIGHT);
        self.content_height.min(cap)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ToolBoxScroll {
    pub(crate) offset: f32,
    pub(crate) max_scroll: f32,
    pub(crate) follow_bottom: bool,
    pub(crate) scrollbar: scrollbar::ScrollbarReveal,
}

impl Default for ToolBoxScroll {
    fn default() -> Self {
        Self {
            offset: 0.0,
            max_scroll: 0.0,
            follow_bottom: true,
            scrollbar: scrollbar::ScrollbarReveal::default(),
        }
    }
}

impl ToolBoxScroll {
    pub(crate) fn reveal_scrollbar(&mut self, now: Instant, animate: bool) {
        self.scrollbar.on_scroll(now, animate);
    }

    pub(crate) fn hide_scrollbar(&mut self) {
        self.scrollbar.hide();
    }

    pub(crate) fn scrollbar_opacity(&mut self, now: Instant, animate: bool) -> f32 {
        self.scrollbar.opacity_at(now, animate)
    }

    pub(crate) fn tick_scrollbar(
        &mut self,
        now: Instant,
        animate: bool,
    ) -> (Option<Instant>, bool) {
        self.scrollbar.tick(now, animate)
    }

    pub(crate) fn scrollbar_animating(&self, now: Instant) -> bool {
        self.scrollbar.animating_at(now)
    }
}

pub(crate) struct Card {
    pub(crate) turn: TurnKey,
    pub(crate) item: Item,
    pub(crate) done: bool,
    pub(crate) message_time: Option<(i32, i32)>,
    pub(crate) expanded: bool,
    pub(crate) height: f32,
    pub(crate) process_summary: Option<ProcessSummary>,
    pub(crate) process_hidden: bool,
    pub(crate) process_share: f32,
    pub(crate) process_collapse: Option<super::animation::Clock>,
    pub(crate) process_was_visible: bool,
    pub(crate) process_expanded: Option<bool>,
    pub(crate) tool_box_head: Option<ToolBoxInfo>,
    pub(crate) in_tool_box: bool,
    pub(crate) short_path: Option<String>,
    pub(crate) turn_finished: bool,
    pub(crate) turn_elapsed: Option<Duration>,
    /// 长命令输出是否已切换到完整显示模式。
    pub(crate) show_all_output: bool,
    /// 命令卡片内部输出视口的当前纵向滚动偏移（逻辑像素）。
    pub(crate) output_scroll: f32,
    /// 命令卡片展开后输出增量更新时是否继续贴紧输出底部。
    pub(crate) output_follow: bool,
    /// 本地记录命令卡片开始执行的时间点，供未上报 `durationMs` 的后端兜底计算耗时。
    pub(crate) started_at: Option<Instant>,
    /// 本地测得的命令耗时（毫秒），仅在 `item.duration_ms` 缺失时用于展示。
    pub(crate) elapsed_ms: Option<u64>,
    /// 流式末尾渐变的结束时刻；最后一次出字后留一小段时间让尾巴淡出，停笔就完全展开。
    pub(crate) stream_fade_until: Option<Instant>,
    pub(crate) dirty: bool,
    pub(crate) layout: Option<crate::view::agent::CardLayout>,
    /// 卡片内已切换展开/收起状态的 Markdown 折叠项（高 Mermaid 图、`<details>` 等）。
    pub(crate) toggled_markdown: std::collections::HashSet<u64>,
    /// 卡片内 `winc_typeset` 跨帧排版缓存（公式、表格、Mermaid）。
    pub(crate) markdown_memo: winc_typeset::Memo,
    /// 锚点/脚注跳转后的高亮带 `(card_body_y, height, started_at)`。
    pub(crate) anchor_flash: Option<(f32, f32, Instant)>,
    /// 是否以原始 Markdown 源码形式显示消息卡片。
    pub(crate) show_raw: bool,
}

impl Card {
    pub(crate) fn new(turn: TurnKey, item: Item, done: bool) -> Self {
        let is_command = matches!(item.kind, ItemKind::Command | ItemKind::Test);
        Self {
            turn,
            item,
            done,
            message_time: None,
            expanded: false,
            height: ESTIMATED_HEIGHT,
            process_summary: None,
            process_hidden: false,
            process_share: 1.0,
            process_collapse: None,
            process_was_visible: false,
            process_expanded: None,
            tool_box_head: None,
            in_tool_box: false,
            short_path: None,
            turn_finished: false,
            turn_elapsed: None,
            show_all_output: false,
            output_scroll: 0.0,
            output_follow: true,
            started_at: (!done && is_command).then(Instant::now),
            elapsed_ms: None,
            stream_fade_until: None,
            dirty: true,
            layout: None,
            toggled_markdown: std::collections::HashSet::new(),
            markdown_memo: winc_typeset::Memo::default(),
            anchor_flash: None,
            show_raw: false,
        }
    }

    pub(crate) fn is_command_card(&self) -> bool {
        matches!(self.item.kind, ItemKind::Command | ItemKind::Test)
    }

    pub(crate) fn command_failed(&self) -> bool {
        self.item.status == "failed" || self.item.exit_code.is_some_and(|code| code != 0)
    }

    pub(crate) fn command_duration_ms(&self) -> Option<u64> {
        self.item.duration_ms.or(self.elapsed_ms)
    }

    /// 流式末尾残留的渐变强度：最后一次出字后随 [`STREAM_FADE_LINGER`] 线性衰减到 0。
    pub(crate) fn stream_fade_strength(&self, now: Instant) -> Option<f32> {
        let remaining = self.stream_fade_until?.checked_duration_since(now)?;
        Some((remaining.as_secs_f32() / STREAM_FADE_LINGER.as_secs_f32()).clamp(0.0, 1.0))
    }

    pub(crate) fn is_process(&self) -> bool {
        !matches!(
            self.item.kind,
            ItemKind::User | ItemKind::Message | ItemKind::Compaction | ItemKind::Error
        )
    }

    fn empty_commentary(&self) -> bool {
        self.item.kind == ItemKind::Commentary && self.item.text.trim().is_empty()
    }

    pub(crate) fn display_height(&self) -> f32 {
        let summary = if self.process_summary.is_some() {
            PROCESS_ROW
        } else {
            0.0
        };
        if self.process_hidden {
            return summary;
        }
        if let Some(info) = &self.tool_box_head {
            let visible = info.visible_height();
            return summary + visible * self.process_share;
        }
        if self.in_tool_box {
            return summary;
        }
        summary + self.height * self.process_share
    }
}

pub(crate) struct DraftImage {
    pub(crate) png: std::sync::Arc<[u8]>,
    pub(crate) preview: winc_preview::image::Pixels,
}

pub(crate) struct Submission {
    pub(crate) queued: bool,
    pub(crate) id: u64,
    pub(crate) steer: bool,
    pub(crate) text: String,
    pub(crate) attachments: Vec<std::rc::Rc<editor::Attachment>>,
    pub(crate) images: Vec<std::rc::Rc<DraftImage>>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TextPoint {
    pub(crate) section: usize,
    pub(crate) offset: usize,
}

pub(crate) struct TextHit {
    pub(crate) card: usize,
    pub(crate) point: TextPoint,
    pub(crate) rect: Rect,
    pub(crate) x: f32,
    pub(crate) advances: std::sync::Arc<[f32]>,
    pub(crate) words: std::sync::Arc<[(usize, usize)]>,
    pub(crate) paragraphs: std::sync::Arc<[(usize, usize)]>,
    pub(crate) section_len: usize,
}

impl TextHit {
    pub(crate) fn position(&self, x: f32) -> TextPoint {
        let mut edge = self.x;
        let mut offset = self.point.offset;
        for width in self.advances.iter().copied() {
            if x < edge + width * 0.5 {
                break;
            }
            edge += width;
            offset += 1;
        }
        TextPoint {
            offset,
            ..self.point
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TextSelection {
    pub(crate) card: usize,
    pub(crate) anchor: TextPoint,
    pub(crate) head: TextPoint,
}

impl TextSelection {
    pub(crate) fn ordered(self) -> (TextPoint, TextPoint) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }
}

pub(crate) fn expanded_text_selection(
    point: TextPoint,
    clicks: u8,
    words: &[(usize, usize)],
    paragraphs: &[(usize, usize)],
    section_len: usize,
) -> (TextPoint, TextPoint) {
    let bounds = match clicks {
        2 => words
            .iter()
            .copied()
            .find(|&(start, end)| start <= point.offset && point.offset < end)
            .or_else(|| {
                point.offset.checked_sub(1).and_then(|at| {
                    words
                        .iter()
                        .copied()
                        .find(|&(start, end)| start <= at && at < end)
                })
            }),
        3 => paragraphs
            .iter()
            .copied()
            .find(|&(start, end)| start <= point.offset && point.offset < end)
            .or(Some((0, section_len))),
        _ => None,
    };
    let Some((start, end)) = bounds else {
        return (point, point);
    };
    (
        TextPoint {
            offset: start,
            ..point
        },
        TextPoint {
            offset: end,
            ..point
        },
    )
}

pub(crate) struct BufferedDelta {
    pub(crate) turn: TurnKey,
    pub(crate) id: String,
    pub(crate) kind: DeltaKind,
    pub(crate) text: String,
    pub(crate) offset: usize,
}

pub(crate) struct StreamContextCache {
    turn: TurnKey,
    id: String,
    len: usize,
    ctx: stream::LineContext,
}

impl BufferedDelta {
    pub(crate) fn remaining(&self) -> &str {
        &self.text[self.offset..]
    }

    pub(crate) fn remaining_len(&self) -> usize {
        self.text.len().saturating_sub(self.offset)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActiveTurnProcess {
    None,
    InProcess {
        leader: usize,
    },
    FinalAnswer {
        leader: usize,
        answer_start: usize,
        user_expanded: bool,
    },
}

pub(crate) struct Transcript {
    pub(crate) cards: VecDeque<Card>,
    pub(crate) indices: HashMap<(TurnKey, String), usize>,
    pub(crate) bytes: usize,
    pub(crate) first: usize,
    pub(crate) anchor: Option<(usize, f32)>,
    pub(crate) follow_pos: Option<(usize, f32)>,
    pub(crate) follow_layout: Option<(f32, f32)>,
    pub(crate) follow_last_tick: Option<Instant>,
    pub(crate) follow_smooth: bool,
    pub(crate) follow_forward_only: bool,
    pub(crate) follow_animating: bool,
    pub(crate) follow_stepping: bool,
    pub(crate) follow_step_wait_since: Option<Instant>,
    pub(crate) follow_step_wait_lag: f32,
    pub(crate) reading_anchor: Option<(TurnKey, usize)>,
    pub(crate) reading_from_offset: Option<f32>,
    pub(crate) reading_glide: Option<super::animation::Clock>,
    pub(crate) reading_animating: bool,
    pub(crate) reading_seen_turn: Option<TurnKey>,
    pub(crate) unread: bool,
    pub(crate) laid: std::ops::Range<usize>,
    pub(crate) heights: heights::HeightIndex,
    pub(crate) processes_dirty: bool,
    processes_expanded_default: bool,
    pub(crate) process_animating: bool,
    pub(crate) tool_box_scrolls: HashMap<TurnKey, ToolBoxScroll>,
    pub(crate) groups_dirty: bool,
    groups_root: Option<PathBuf>,
    pub(crate) stream_queue: VecDeque<BufferedDelta>,
    pub(crate) stream_bytes: usize,
    pub(crate) stream_last_tick: Option<Instant>,
    pub(crate) stream_last_emit: Option<Instant>,
    /// 所有卡片中最近一次流式渐变的结束时刻，用来在淡出期间继续出帧。
    pub(crate) stream_fade_until: Option<Instant>,
    pub(crate) stream_budget: f32,
    pub(crate) stream_hold: Option<stream::HoldState>,
    pub(crate) stream_ctx: Option<StreamContextCache>,
}

impl Default for Transcript {
    fn default() -> Self {
        Self {
            cards: VecDeque::new(),
            indices: HashMap::new(),
            bytes: 0,
            first: MAX_CARDS,
            anchor: None,
            follow_pos: None,
            follow_layout: None,
            follow_last_tick: None,
            follow_smooth: false,
            follow_forward_only: false,
            follow_animating: false,
            follow_stepping: false,
            follow_step_wait_since: None,
            follow_step_wait_lag: 0.0,
            reading_anchor: None,
            reading_from_offset: None,
            reading_glide: None,
            reading_animating: false,
            reading_seen_turn: None,
            unread: false,
            laid: 0..0,
            heights: heights::HeightIndex::default(),
            processes_dirty: true,
            processes_expanded_default: true,
            process_animating: false,
            tool_box_scrolls: HashMap::new(),
            groups_dirty: true,
            groups_root: None,
            stream_queue: VecDeque::new(),
            stream_bytes: 0,
            stream_last_tick: None,
            stream_last_emit: None,
            stream_fade_until: None,
            stream_budget: 0.0,
            stream_hold: None,
            stream_ctx: None,
        }
    }
}

impl Transcript {
    pub(crate) fn layout_processes(&mut self, expanded_by_default: bool, animate: bool) {
        if !self.processes_dirty
            && !self.process_animating
            && self.processes_expanded_default == expanded_by_default
        {
            return;
        }
        self.processes_expanded_default = expanded_by_default;
        self.processes_dirty = false;
        self.process_animating = false;
        let mut first = 0;
        while first < self.cards.len() {
            let turn = self.cards[first].turn.clone();
            let turn = &turn;
            // ACP agents send progress notes as ordinary messages. A message that is
            // followed by tools or a plan in the same turn is an intermediate note, not
            // the final reply, so treat it as commentary and fold it with the process.
            let turn_end = first
                + self
                    .cards
                    .iter()
                    .skip(first)
                    .take_while(|card| card.turn == *turn)
                    .count();
            // Keep commentary visible on its own until the turn reports a plan or an action.
            let last_process = (first..turn_end).rev().find(|&index| {
                let card = &self.cards[index];
                card.is_process() && card.item.kind != ItemKind::Commentary
            });
            if let Some(last_process) = last_process {
                for card in self.cards.range_mut(first..last_process) {
                    if card.item.kind == ItemKind::Message {
                        card.item.kind = ItemKind::Commentary;
                        card.dirty = true;
                    }
                }
            }
            let mut end = first;
            let mut leader = None;
            let mut tools = 0;
            let mut process_was_visible = false;
            while end < self.cards.len() && self.cards[end].turn == *turn {
                let card = &self.cards[end];
                if last_process.is_some() && card.is_process() && !card.empty_commentary() {
                    leader.get_or_insert(end);
                    process_was_visible |= card.process_was_visible;
                    tools += usize::from(!matches!(
                        card.item.kind,
                        ItemKind::Commentary | ItemKind::Plan
                    ));
                }
                end += 1;
            }
            let has_final_answer = last_process.is_some_and(|last| {
                (last + 1..end).any(|index| {
                    let card = &self.cards[index];
                    card.item.kind == ItemKind::Message && !card.item.text.trim().is_empty()
                })
            });
            let should_collapse = leader.is_some_and(|index| {
                let lead = &self.cards[index];
                lead.turn_finished || has_final_answer
            });
            let expanded = leader.is_some_and(|index| {
                let lead = &self.cards[index];
                lead.process_expanded
                    .unwrap_or(expanded_by_default && !should_collapse)
            });
            let share = leader.map_or(1.0, |index| {
                let lead = &mut self.cards[index];
                if expanded || !animate {
                    lead.process_collapse = None;
                    return f32::from(expanded);
                }
                if should_collapse
                    && process_was_visible
                    && lead.process_expanded.is_none()
                    && lead
                        .process_summary
                        .is_some_and(|previous| previous.expanded)
                {
                    lead.process_collapse = Some(super::animation::Clock::new(PROCESS_COLLAPSE));
                }
                let share = lead.process_collapse.map_or(0.0, |clock| clock.fade_out());
                if share <= 0.0 {
                    lead.process_collapse = None;
                }
                share
            });
            self.process_animating |= !expanded && share > 0.0 && leader.is_some();
            for index in first..end {
                let height = {
                    let card = &mut self.cards[index];
                    card.process_share = if card.is_process() { share } else { 1.0 };
                    card.process_hidden = card.empty_commentary() || card.process_share <= 0.0;
                    card.process_summary =
                        (Some(index) == leader).then_some(ProcessSummary { tools, expanded });
                    card.display_height()
                };
                self.heights.set(index, height);
            }
            first = end;
        }
    }

    pub(crate) fn height_prefix(&mut self, count: usize) -> f32 {
        self.heights.prefix_sum(count)
    }

    pub(crate) fn height_suffix(&mut self, start: usize) -> f32 {
        self.heights.suffix_sum(start)
    }

    pub(crate) fn mark_processes_dirty(&mut self) {
        self.processes_dirty = true;
        self.groups_dirty = true;
    }

    pub(crate) fn mark_groups_dirty(&mut self) {
        self.groups_dirty = true;
    }

    /// 按轮次汇总全部工具调用到单一滚动列表（不按分类拆分，默认最多显示最近 5 条）。
    pub(crate) fn layout_execution_groups(&mut self, workspace_root: Option<&std::path::Path>) {
        let root_changed = self.groups_root.as_deref() != workspace_root;
        if !self.groups_dirty && !root_changed {
            return;
        }
        self.groups_dirty = false;
        if root_changed {
            self.groups_root = workspace_root.map(std::path::Path::to_path_buf);
        }
        let default_row_h = winc_theme::TREE_ROW + winc_theme::BUTTON_GAP;
        let len = self.cards.len();
        let mut start = 0;
        while start < len {
            let turn = self.cards[start].turn.clone();
            let mut end = start + 1;
            while end < len && self.cards[end].turn == turn {
                end += 1;
            }
            let mut members = Vec::new();
            for idx in start..end {
                self.cards[idx].tool_box_head = None;
                self.cards[idx].in_tool_box = false;
                self.cards[idx].short_path = None;
                if execution::ToolCategory::is_groupable(self.cards[idx].item.kind) {
                    members.push(idx);
                }
            }
            if !members.is_empty() {
                let short_paths = {
                    let items: Vec<&Item> =
                        members.iter().map(|&idx| &self.cards[idx].item).collect();
                    execution::group_short_paths(&items, workspace_root)
                };
                let mut content_height = 0.0_f32;
                let mut expanded_extra = 0.0_f32;
                for (&idx, short_path) in members.iter().zip(short_paths) {
                    self.cards[idx].short_path = short_path;
                    let h = self.cards[idx].height;
                    let effective_h = if h > 0.0 { h } else { default_row_h };
                    content_height += effective_h;
                    if self.cards[idx].expanded {
                        expanded_extra += (effective_h - default_row_h).max(0.0);
                    }
                }
                let head = members[0];
                for &idx in &members[1..] {
                    self.cards[idx].in_tool_box = true;
                }
                self.cards[head].tool_box_head = Some(ToolBoxInfo {
                    members,
                    content_height,
                    expanded_extra,
                });
            }
            for idx in start..end {
                let h = self.cards[idx].display_height();
                self.heights.set(idx, h);
            }
            start = end;
        }
    }

    pub(crate) fn clear_layouts(&mut self) {
        let end = self.laid.end.min(self.first + self.cards.len());
        let start = self.laid.start.max(self.first);
        for ordinal in start..end {
            self.cards[ordinal - self.first].layout = None;
        }
        self.laid = 0..0;
    }

    pub(crate) fn pop_front(&mut self) -> Option<Card> {
        let card = self.cards.pop_front()?;
        self.first += 1;
        self.bytes -= card.item.text.len() + card.item.output.len();
        self.heights.pop_front();
        self.processes_dirty = true;
        self.groups_dirty = true;
        self.indices
            .remove(&(card.turn.clone(), card.item.id.clone()));
        Some(card)
    }

    pub(crate) fn clear(&mut self) {
        self.first += self.cards.len() + MAX_CARDS;
        self.cards.clear();
        self.indices.clear();
        self.heights.clear();
        self.processes_dirty = true;
        self.groups_dirty = true;
        self.bytes = 0;
        self.anchor = None;
        self.clear_reading_mode();
        self.reading_seen_turn = None;
        self.reset_follow_state();
        self.unread = false;
        self.laid = 0..0;
        self.process_animating = false;
        self.tool_box_scrolls.clear();
        self.stream_queue.clear();
        self.stream_bytes = 0;
        self.stream_last_tick = None;
        self.stream_last_emit = None;
        self.stream_fade_until = None;
        self.stream_budget = 0.0;
        self.stream_hold = None;
        self.stream_ctx = None;
    }

    pub(crate) fn reset_follow_state(&mut self) {
        self.follow_pos = None;
        self.follow_last_tick = None;
        self.follow_smooth = false;
        self.follow_forward_only = false;
        self.follow_animating = false;
        self.follow_stepping = false;
        self.follow_step_wait_since = None;
        self.follow_step_wait_lag = 0.0;
    }

    /// 用户在阅读模式或当前滚动位置继续发消息时，退出阅读模式但保留当前位置（`follow_pos`），
    /// 让新追加的消息和流式输出从当前位置平滑向下滚动，而不是瞬间跳回旧底部重新开始。
    pub(crate) fn continue_follow_on_send(&mut self) {
        let preserve = self
            .follow_pos
            .or_else(|| self.reading_anchor.as_ref().map(|&(_, ordinal)| (ordinal, 0.0)))
            .or(self.anchor);
        self.clear_reading_mode();
        self.follow_last_tick = None;
        self.follow_animating = false;
        self.follow_stepping = false;
        self.follow_step_wait_since = None;
        self.follow_step_wait_lag = 0.0;
        if let Some(pos) = preserve {
            self.anchor = None;
            self.follow_pos = Some(pos);
            self.follow_smooth = true;
            self.follow_forward_only = true;
        } else {
            self.follow_pos = None;
            self.follow_smooth = false;
            self.follow_forward_only = false;
        }
    }

    pub(crate) fn clear_reading_mode(&mut self) {
        self.reading_anchor = None;
        self.reading_from_offset = None;
        self.reading_glide = None;
        self.reading_animating = false;
    }

    pub(crate) fn start_reading_glide(&mut self) {
        self.reading_glide = Some(super::animation::Clock::new(PROCESS_COLLAPSE));
    }

    pub(crate) fn active_turn_process_state(&self) -> ActiveTurnProcess {
        let Some(last_card) = self.cards.back() else {
            return ActiveTurnProcess::None;
        };
        let turn = &last_card.turn;
        let len = self.cards.len();
        let first = self
            .cards
            .iter()
            .position(|card| card.turn == *turn)
            .unwrap_or(0);
        let last_process = (first..len).rev().find(|&index| {
            let card = &self.cards[index];
            card.is_process() && card.item.kind != ItemKind::Commentary
        });
        let Some(last_process) = last_process else {
            return ActiveTurnProcess::None;
        };
        let leader = (first..len)
            .find(|&index| self.cards[index].process_summary.is_some())
            .or_else(|| {
                (first..len).find(|&index| {
                    let card = &self.cards[index];
                    card.is_process() && !card.empty_commentary()
                })
            });
        let Some(leader) = leader else {
            return ActiveTurnProcess::None;
        };
        if let Some(answer_start) = (last_process + 1..len).find(|&index| {
            let card = &self.cards[index];
            card.item.kind == ItemKind::Message && !card.item.text.trim().is_empty()
        }) {
            ActiveTurnProcess::FinalAnswer {
                leader,
                answer_start,
                user_expanded: self.cards[leader].process_expanded == Some(true),
            }
        } else {
            ActiveTurnProcess::InProcess { leader }
        }
    }

    pub(crate) fn arm_smooth_follow(&mut self) {
        if self.anchor.is_none() {
            self.follow_smooth = true;
        }
    }

    pub(crate) fn has_stream_pending(&self) -> bool {
        !self.stream_queue.is_empty()
    }

    /// 是否还有卡片正在播放流式尾巴的淡出，用来在停笔后继续出帧直到完全展开。
    pub(crate) fn fade_animating(&self, now: Instant) -> bool {
        self.stream_fade_until.is_some_and(|until| until > now)
    }

    /// Whether buffered stream text for the card at `index` is still being revealed.
    ///
    /// The message footer (time and copy button) stays hidden until the text is
    /// completely on screen, otherwise it slides down with every revealed line.
    pub(crate) fn card_streaming(&self, index: usize) -> bool {
        let Some(card) = self.cards.get(index) else {
            return false;
        };
        self.stream_queue.iter().any(|entry| {
            entry.turn == card.turn && entry.id == card.item.id && entry.remaining_len() > 0
        })
    }

    pub(crate) fn has_buffered_message(&self, turn: &TurnKey) -> bool {
        self.stream_queue.iter().any(|entry| {
            &entry.turn == turn
                && match entry.kind {
                    DeltaKind::Message => !entry.remaining().trim().is_empty(),
                    DeltaKind::Commentary | DeltaKind::Plan | DeltaKind::Output => true,
                }
        })
    }

    pub(crate) fn follow_up_question(&self, index: usize) -> Option<&Card> {
        let answer = self.cards.get(index)?;
        if answer.item.kind != ItemKind::Message || !answer.done {
            return None;
        }
        self.cards
            .iter()
            .take(index)
            .rev()
            .find(|card| card.turn == answer.turn && card.item.kind == ItemKind::User)
    }

    pub(crate) fn full_card_text(&self, card: &Card) -> String {
        let mut text = card.item.text.clone();
        for entry in &self.stream_queue {
            if entry.turn == card.turn
                && entry.id == card.item.id
                && matches!(
                    entry.kind,
                    DeltaKind::Message | DeltaKind::Commentary | DeltaKind::Plan
                )
            {
                append(&mut text, entry.remaining(), MAX_BODY);
            }
        }
        text
    }

    pub(crate) fn apply_delta(
        &mut self,
        turn: TurnKey,
        id: String,
        kind: DeltaKind,
        text: &str,
        finished: bool,
    ) {
        if text.is_empty() {
            return;
        }
        let item_kind = match kind {
            DeltaKind::Message => ItemKind::Message,
            DeltaKind::Commentary => ItemKind::Commentary,
            DeltaKind::Plan => ItemKind::Plan,
            DeltaKind::Output => ItemKind::Tool,
        };
        self.update(turn, id, item_kind, |card| {
            if finished {
                card.done = true;
                card.turn_finished = true;
            }
            match kind {
                DeltaKind::Message | DeltaKind::Commentary | DeltaKind::Plan => {
                    let before = card.item.text.len();
                    append(&mut card.item.text, text, MAX_BODY);
                    card.dirty |= card.item.text.len() != before;
                }
                DeltaKind::Output => {
                    let before = card.item.output.len();
                    append(&mut card.item.output, text, MAX_OUTPUT);
                    card.dirty |= card.expanded && card.item.output.len() != before;
                }
            }
        });
    }

    pub(crate) fn enqueue_delta(
        &mut self,
        turn: TurnKey,
        id: String,
        kind: DeltaKind,
        text: String,
    ) {
        if text.is_empty() {
            return;
        }
        let card_len = self
            .indices
            .get(&(turn.clone(), id.clone()))
            .and_then(|&ordinal| self.cards.get(ordinal.saturating_sub(self.first)))
            .map_or(0, |card| card.item.text.len());
        let queued_for_card: usize = self
            .stream_queue
            .iter()
            .filter(|entry| entry.turn == turn && entry.id == id && entry.kind == kind)
            .map(BufferedDelta::remaining_len)
            .sum();
        let allowed = MAX_BODY.saturating_sub(card_len.saturating_add(queued_for_card));
        let slice = winc_agent::prefix(&text, allowed);
        if slice.is_empty() {
            return;
        }
        let added = slice.len();
        if let Some(back) = self
            .stream_queue
            .back_mut()
            .filter(|entry| entry.turn == turn && entry.id == id && entry.kind == kind)
        {
            back.text.push_str(slice);
        } else {
            self.stream_queue.push_back(BufferedDelta {
                turn,
                id,
                kind,
                text: slice.to_owned(),
                offset: 0,
            });
        }
        self.stream_bytes = self.stream_bytes.saturating_add(added);
        while self.stream_bytes > MAX_TRANSCRIPT_BYTES {
            let Some(front) = self.stream_queue.pop_front() else {
                self.stream_bytes = 0;
                break;
            };
            let rest = &front.text[front.offset..];
            self.stream_bytes = self.stream_bytes.saturating_sub(rest.len());
            self.apply_delta(front.turn, front.id, front.kind, rest, false);
        }
    }

    pub(crate) fn stream_backlog_cols(&self) -> f32 {
        let mut cols = 0.0;
        for entry in &self.stream_queue {
            for ch in entry.remaining().chars() {
                cols += stream::char_columns(ch);
                if cols >= 8_000.0 {
                    return cols;
                }
            }
        }
        cols
    }

    pub(crate) fn advance_stream(&mut self, now: Instant, finished_turn: Option<&TurnKey>) -> bool {
        if self.stream_queue.is_empty() {
            self.stream_last_tick = None;
            self.stream_last_emit = None;
            self.stream_budget = 0.0;
            self.stream_hold = None;
            self.stream_ctx = None;
            return false;
        }
        let dt = self.stream_last_tick.map_or(1.0 / 60.0, |prev| {
            now.saturating_duration_since(prev)
                .as_secs_f32()
                .clamp(0.0, 0.05)
        });
        self.stream_last_tick = Some(now);
        let backlog = self.stream_backlog_cols();
        let extra = (backlog - stream::STREAM_RAMP_THRESHOLD).max(0.0) * stream::STREAM_RAMP_GAIN;
        let rate = (stream::STREAM_BASE_COLS_PER_SEC + extra).clamp(
            stream::STREAM_BASE_COLS_PER_SEC,
            stream::STREAM_MAX_COLS_PER_SEC,
        );
        self.stream_budget = (self.stream_budget + rate * dt).min(rate * 0.20);
        if let Some(last_emit) = self.stream_last_emit {
            let hold_grew = self.stream_hold.is_some_and(|hold| {
                self.stream_queue
                    .front()
                    .is_some_and(|front| front.remaining_len() > hold.observed_len)
            });
            if !hold_grew
                && now.saturating_duration_since(last_emit) < stream::STREAM_BATCH_INTERVAL
            {
                return false;
            }
        } else {
            let initial_batch = rate * stream::STREAM_BATCH_INTERVAL.as_secs_f32();
            self.stream_budget = self.stream_budget.max(initial_batch);
        }
        let mut released = false;
        while self.stream_budget >= 1.0 {
            let queue_len = self.stream_queue.len();
            let Some((turn, id, kind, rest_len)) = self.stream_queue.front().map(|front| {
                (
                    front.turn.clone(),
                    front.id.clone(),
                    front.kind,
                    front.remaining_len(),
                )
            }) else {
                break;
            };
            if rest_len == 0 {
                self.stream_queue.pop_front();
                self.stream_hold = None;
                continue;
            }
            let is_finished = finished_turn == Some(&turn);
            let allow_wait = !is_finished && queue_len == 1;
            let markdown_kind = matches!(
                kind,
                DeltaKind::Message | DeltaKind::Commentary | DeltaKind::Plan
            );
            let ctx = if markdown_kind {
                let revealed = self
                    .indices
                    .get(&(turn.clone(), id.clone()))
                    .and_then(|&ordinal| self.cards.get(ordinal.saturating_sub(self.first)))
                    .map(|card| card.item.text.as_str())
                    .unwrap_or_default();
                let cache_hit = self.stream_ctx.as_ref().is_some_and(|cache| {
                    cache.turn == turn && cache.id == id && cache.len == revealed.len()
                });
                if !cache_hit {
                    self.stream_ctx = Some(StreamContextCache {
                        turn: turn.clone(),
                        id: id.clone(),
                        len: revealed.len(),
                        ctx: stream::LineContext::from_revealed(revealed),
                    });
                }
                self.stream_ctx.as_ref().expect("stream context cached").ctx
            } else {
                stream::LineContext::plain_text()
            };
            let can_hold =
                stream::HoldState::can_hold(&mut self.stream_hold, now, rest_len, allow_wait);
            let plan = {
                let front = self.stream_queue.front().expect("checked non-empty front");
                stream::plan_chunk(front.remaining(), &ctx, self.stream_budget, can_hold)
            };
            match plan {
                stream::ChunkPlan::Hold => {
                    stream::HoldState::mark_held(&mut self.stream_hold, now, rest_len);
                    break;
                }
                stream::ChunkPlan::Release { bytes, cost } => {
                    if bytes == 0 {
                        break;
                    }
                    let chunk = {
                        let front = self
                            .stream_queue
                            .front_mut()
                            .expect("checked non-empty front");
                        let chunk = front.remaining()[..bytes].to_owned();
                        front.offset += bytes;
                        if front.offset >= front.text.len() {
                            self.stream_queue.pop_front();
                        }
                        chunk
                    };
                    stream::HoldState::on_release(&mut self.stream_hold, bytes, &chunk);
                    self.stream_bytes = self.stream_bytes.saturating_sub(bytes);
                    self.stream_budget -= cost;
                    self.apply_delta(turn.clone(), id.clone(), kind, &chunk, is_finished);
                    let fade_until = now + STREAM_FADE_LINGER;
                    if let Some(&ordinal) = self.indices.get(&(turn.clone(), id.clone()))
                        && let Some(card) = self.cards.get_mut(ordinal.saturating_sub(self.first))
                    {
                        card.stream_fade_until = Some(fade_until);
                    }
                    self.stream_fade_until = Some(fade_until);
                    if markdown_kind {
                        let new_len = self
                            .indices
                            .get(&(turn.clone(), id.clone()))
                            .and_then(|&ordinal| self.cards.get(ordinal.saturating_sub(self.first)))
                            .map(|card| card.item.text.len());
                        if let Some(cache) = self.stream_ctx.as_mut()
                            && cache.turn == turn
                            && cache.id == id
                        {
                            if new_len == Some(cache.len.saturating_add(chunk.len())) {
                                cache.ctx.advance(&chunk);
                                cache.len += chunk.len();
                            } else {
                                self.stream_ctx = None;
                            }
                        }
                    }
                    released = true;
                }
            }
        }
        if released {
            self.stream_last_emit = Some(now);
            self.arm_smooth_follow();
        }
        if self.stream_queue.is_empty() {
            self.stream_last_tick = None;
            self.stream_last_emit = None;
            self.stream_budget = 0.0;
            self.stream_hold = None;
            self.stream_ctx = None;
        }
        released
    }

    pub(crate) fn flush_stream(&mut self, finished_turn: Option<&TurnKey>) -> bool {
        if self.stream_queue.is_empty() {
            self.stream_last_tick = None;
            self.stream_last_emit = None;
            self.stream_budget = 0.0;
            self.stream_hold = None;
            self.stream_ctx = None;
            return false;
        }
        while let Some(front) = self.stream_queue.pop_front() {
            let rest = front.remaining();
            let is_finished = finished_turn == Some(&front.turn);
            self.apply_delta(
                front.turn.clone(),
                front.id.clone(),
                front.kind,
                rest,
                is_finished,
            );
        }
        self.stream_bytes = 0;
        self.stream_last_tick = None;
        self.stream_last_emit = None;
        self.stream_budget = 0.0;
        self.stream_hold = None;
        self.stream_ctx = None;
        true
    }

    pub(crate) fn flush_stream_matching(
        &mut self,
        mut predicate: impl FnMut(&BufferedDelta) -> bool,
        finished_turn: Option<&TurnKey>,
    ) {
        if self.stream_queue.is_empty() {
            return;
        }
        let mut flushed_any = false;
        let mut kept = VecDeque::with_capacity(self.stream_queue.len());
        while let Some(entry) = self.stream_queue.pop_front() {
            if predicate(&entry) {
                flushed_any = true;
                let rest = entry.remaining();
                self.stream_bytes = self.stream_bytes.saturating_sub(rest.len());
                let is_finished = finished_turn == Some(&entry.turn);
                self.apply_delta(
                    entry.turn.clone(),
                    entry.id.clone(),
                    entry.kind,
                    rest,
                    is_finished,
                );
            } else {
                kept.push_back(entry);
            }
        }
        self.stream_queue = kept;
        if flushed_any || self.stream_queue.is_empty() {
            self.stream_hold = None;
            self.stream_ctx = None;
        }
        if self.stream_queue.is_empty() {
            self.stream_last_tick = None;
            self.stream_last_emit = None;
            self.stream_budget = 0.0;
        }
    }

    pub(crate) fn reconcile_buffered_item(&mut self, turn: &TurnKey, item: &mut Item) -> bool {
        if !matches!(
            item.kind,
            ItemKind::Message | ItemKind::Commentary | ItemKind::Plan
        ) {
            return false;
        }
        let has_buffered = self
            .stream_queue
            .iter()
            .any(|entry| entry.turn == *turn && entry.id == item.id);
        if !has_buffered {
            return false;
        }
        if item.text.is_empty() {
            return true;
        }
        let revealed = self
            .indices
            .get(&(turn.clone(), item.id.clone()))
            .and_then(|&ordinal| self.cards.get(ordinal.saturating_sub(self.first)))
            .map(|card| card.item.text.as_str())
            .unwrap_or_default();
        self.stream_hold = None;
        self.stream_ctx = None;
        if let Some(suffix) = item.text.strip_prefix(revealed) {
            let kind = match item.kind {
                ItemKind::Commentary => DeltaKind::Commentary,
                ItemKind::Plan => DeltaKind::Plan,
                _ => DeltaKind::Message,
            };
            let suffix = suffix.to_owned();
            let mut kept = VecDeque::with_capacity(self.stream_queue.len());
            while let Some(entry) = self.stream_queue.pop_front() {
                if entry.turn == *turn && entry.id == item.id {
                    self.stream_bytes = self.stream_bytes.saturating_sub(entry.remaining_len());
                } else {
                    kept.push_back(entry);
                }
            }
            self.stream_queue = kept;
            if !suffix.is_empty() {
                self.enqueue_delta(turn.clone(), item.id.clone(), kind, suffix);
            }
            item.text.clear();
            true
        } else {
            let mut kept = VecDeque::with_capacity(self.stream_queue.len());
            while let Some(entry) = self.stream_queue.pop_front() {
                if entry.turn == *turn && entry.id == item.id {
                    self.stream_bytes = self.stream_bytes.saturating_sub(entry.remaining_len());
                } else {
                    kept.push_back(entry);
                }
            }
            self.stream_queue = kept;
            false
        }
    }

    pub(crate) fn push(&mut self, card: Card) {
        if self.cards.len() == MAX_CARDS {
            self.pop_front();
        }
        if self
            .reading_anchor
            .as_ref()
            .is_some_and(|(turn, _)| *turn != card.turn)
        {
            if self.anchor.is_none()
                && self.follow_pos.is_none()
                && let Some(&(_, ordinal)) = self.reading_anchor.as_ref()
            {
                self.follow_pos = Some((ordinal, 0.0));
            }
            if self.anchor.is_none() && self.follow_pos.is_some() {
                self.follow_smooth = true;
                self.follow_forward_only = true;
            }
            self.clear_reading_mode();
        }
        self.bytes += card.item.text.len() + card.item.output.len();
        self.heights.push_back(card.display_height());
        self.processes_dirty = true;
        self.groups_dirty = true;
        self.indices.insert(
            (card.turn.clone(), card.item.id.clone()),
            self.first + self.cards.len(),
        );
        self.cards.push_back(card);
    }

    pub(crate) fn prepend(&mut self, turns: Vec<winc_agent::Turn>) -> bool {
        for turn in turns.into_iter().rev() {
            for item in turn.items.into_iter().rev() {
                let key = (turn.key.clone(), item.id.clone());
                if self.indices.contains_key(&key) {
                    continue;
                }
                let bytes = item.text.len() + item.output.len();
                if self.cards.len() >= MAX_CARDS || self.bytes + bytes > MAX_TRANSCRIPT_BYTES {
                    return false;
                }
                self.first -= 1;
                self.bytes += bytes;
                self.indices.insert(key, self.first);
                let mut card =
                    Card::new(turn.key.clone(), item, turn.status != TurnStatus::Running);
                card.turn_finished = turn.status != TurnStatus::Running;
                self.heights.push_front(card.display_height());
                self.processes_dirty = true;
                self.groups_dirty = true;
                self.cards.push_front(card);
            }
        }
        true
    }

    pub(crate) fn update(
        &mut self,
        turn: TurnKey,
        id: String,
        kind: ItemKind,
        update: impl FnOnce(&mut Card),
    ) {
        let key = (turn, id);
        let ordinal = match self.indices.get(&key) {
            Some(&ordinal) => ordinal,
            None => {
                self.unread |= self.anchor.is_some();
                self.push(Card::new(
                    key.0,
                    Item {
                        id: key.1,
                        kind,
                        text: String::new(),
                        output: String::new(),
                        status: String::new(),
                        files: Vec::new(),
                        file_stats: Vec::new(),
                        cwd: None,
                        exit_code: None,
                        duration_ms: None,
                    },
                    false,
                ));
                self.first + self.cards.len() - 1
            }
        };
        let index = ordinal - self.first;
        let card = &mut self.cards[index];
        let old_kind = card.item.kind;
        let old_status = card.item.status.clone();
        let old_done = card.done;
        let old_exit = card.item.exit_code;
        let old_files_len = card.item.files.len();
        let was_empty_commentary = card.empty_commentary();
        let was_empty_message =
            card.item.kind == ItemKind::Message && card.item.text.trim().is_empty();
        let old_turn_finished = card.turn_finished;
        if card.message_time.is_none()
            && matches!(kind, ItemKind::User | ItemKind::Message | ItemKind::FileChange)
        {
            let (_, _, _, hour, minute, _) = crate::system::local_time();
            card.message_time = Some((hour, minute));
            card.dirty = true;
        }
        self.bytes -= card.item.text.len() + card.item.output.len();
        update(card);
        self.bytes += card.item.text.len() + card.item.output.len();
        let is_empty_message =
            card.item.kind == ItemKind::Message && card.item.text.trim().is_empty();
        if card.item.kind != old_kind
            || card.turn_finished != old_turn_finished
            || card.empty_commentary() != was_empty_commentary
            || is_empty_message != was_empty_message
        {
            self.processes_dirty = true;
        }
        if card.item.kind != old_kind
            || card.item.status != old_status
            || card.done != old_done
            || card.item.exit_code != old_exit
            || card.item.files.len() != old_files_len
        {
            self.groups_dirty = true;
        }
        let height = card.display_height();
        self.heights.set(index, height);
    }

    pub(crate) fn card_mut(&mut self, ordinal: usize) -> Option<&mut Card> {
        self.cards.get_mut(ordinal.checked_sub(self.first)?)
    }

    pub(crate) fn scroll(&mut self, pixels: f32, viewport: f32) {
        let Some(last) = self.cards.len().checked_sub(1) else {
            return;
        };
        let reading_pos = self.reading_anchor.as_ref().and_then(|(_, ordinal)| {
            let idx = ordinal.checked_sub(self.first)?;
            (idx < self.cards.len()).then_some((*ordinal, 0.0))
        });
        let (bottom, bottom_offset) = self.bottom(viewport);
        let (mut row, mut offset) = self
            .anchor
            .or(self.follow_pos)
            .or(reading_pos)
            .map_or((bottom, bottom_offset), |(row, offset)| {
                (row.saturating_sub(self.first).min(last), offset)
            });
        offset += pixels;
        while offset < 0.0 && row > 0 {
            row -= 1;
            offset += self.cards[row].display_height();
        }
        while row < last && offset >= self.cards[row].display_height() {
            offset -= self.cards[row].display_height();
            row += 1;
        }
        let past_bottom =
            pixels > 0.0 && (row > bottom || (row == bottom && offset >= bottom_offset - 1.0));
        if self.follow_forward_only && past_bottom && !(bottom == 0 && bottom_offset == 0.0) {
            return;
        }
        if (bottom == 0 && bottom_offset == 0.0) || past_bottom {
            self.follow();
        } else {
            self.clear_reading_mode();
            self.reset_follow_state();
            self.flush_stream(None);
            self.anchor = Some((self.first + row, offset.max(0.0)));
        }
    }

    pub(crate) fn bottom(&self, viewport: f32) -> (usize, f32) {
        let mut remaining = viewport;
        for (i, card) in self.cards.iter().enumerate().rev() {
            remaining -= card.display_height();
            if remaining <= 0.0 {
                return (i, -remaining);
            }
        }
        (0, 0.0)
    }

    pub(crate) fn follow(&mut self) {
        self.anchor = None;
        self.clear_reading_mode();
        self.unread = false;
        self.reset_follow_state();
        self.flush_stream(None);
    }
}
