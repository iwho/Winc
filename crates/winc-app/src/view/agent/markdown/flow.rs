use std::sync::Arc;

use winc_preview::markdown::{Alert, Align, Block, IMAGE_MARK, Inline, Item as ListItem, Style};
use winc_typeset::{Colors, Cx, Env, Out, Span};

use super::*;

#[derive(Clone, Copy)]
pub(super) struct ChatStyle {
    pub(super) dark: bool,
    pub(super) text: Color,
    pub(super) muted: Color,
    pub(super) link: Color,
    pub(super) link_underline: Color,
    pub(super) divider: Color,
    pub(super) inline_code_bg: Color,
    pub(super) code_bg: Color,
    pub(super) code_header_bg: Color,
    pub(super) code_border: Color,
    pub(super) quote_bg: Color,
    pub(super) quote_bar: Color,
    pub(super) mark_bg: Color,
}

impl ChatStyle {
    pub(super) fn from_palette(p: &winc_theme::Palette) -> Self {
        let dark = p.dark;
        Self {
            dark,
            text: p.text,
            muted: p.text_muted,
            link: p.accent,
            link_underline: p.accent.alpha(if dark { 0.42 } else { 0.36 }),
            divider: p.text.alpha(if dark { 0.12 } else { 0.10 }),
            inline_code_bg: p.text.alpha(if dark { 0.085 } else { 0.07 }),
            code_bg: p.group_bg,
            code_header_bg: p.text.alpha(if dark { 0.045 } else { 0.035 }),
            code_border: p.border,
            quote_bg: p.text.alpha(if dark { 0.028 } else { 0.024 }),
            quote_bar: p.text.alpha(if dark { 0.26 } else { 0.22 }),
            mark_bg: if dark {
                Color::hex(0xbb8009).alpha(0.30)
            } else {
                Color::hex(0xfff8c5)
            },
        }
    }

    fn alert(dark: bool, alert: Alert) -> Color {
        let (light, night) = match alert {
            Alert::Note => (0x0969da, 0x4493f8),
            Alert::Tip => (0x1a7f37, 0x3fb950),
            Alert::Important => (0x8250df, 0xab7df8),
            Alert::Warning => (0x9a6700, 0xd29922),
            Alert::Caution => (0xd1242f, 0xf85149),
        };
        Color::hex(if dark { night } else { light })
    }
}

#[derive(Clone, Copy)]
pub(super) struct BlockEnv {
    pub(super) color: Color,
    pub(super) depth: usize,
}

#[derive(Clone, Copy)]
struct Para {
    pub(super) size: f32,
    pub(super) bold: bool,
    pub(super) color: Color,
    pub(super) line: f32,
    pub(super) align: Align,
}

#[derive(Clone, Copy)]
struct Flow {
    pub(super) height: f32,
    pub(super) first_baseline: Option<f32>,
}

pub(super) struct ChatTypeset<'a, 'f> {
    pub(super) frame: &'a mut Frame<'f>,
    pub(super) app: &'a App,
    pub(super) base: f32,
    pub(super) style: ChatStyle,
    pub(super) memo: &'a mut Memo,
    pub(super) toggled: &'a HashSet<u64>,
    pub(super) surface: Color,
    pub(super) nowrap: bool,
    pub(super) toggles: HashMap<u64, u32>,
    pub(super) anchors: Vec<(String, f32, f32)>,
    pub(super) table_copies: Vec<(Rect, Arc<str>, Arc<str>)>,
    pub(super) math_copies: Vec<(Rect, Arc<str>)>,
    pub(super) image_slots: Vec<(Rect, String, String)>,
    pub(super) text: String,
    pub(super) chars: usize,
}

impl ChatTypeset<'_, '_> {
    pub(super) fn lay_top_block(&mut self, block: &Block, width: f32, env: BlockEnv) -> LaidBlock {
        let mut out = Out::default();
        self.text.clear();
        self.chars = 0;
        self.anchors.clear();
        self.table_copies.clear();
        self.math_copies.clear();
        self.image_slots.clear();
        let _ = self.memo.take_touched();
        let flow = self.block(block, 0.0, 0.0, width, env, &mut out);
        out.anchors.extend(self.anchors.drain(..));
        let memo_keys = self.memo.take_touched();
        let mut laid = LaidBlock::new(
            flow.height,
            out.items,
            out.anchors,
            std::mem::take(&mut self.text).into_boxed_str(),
            self.chars,
            memo_keys,
        );
        laid.scrolls = out.scrolls;
        laid
    }

    fn blocks(
        &mut self,
        blocks: &[Block],
        x: f32,
        y: f32,
        width: f32,
        env: BlockEnv,
        out: &mut Out,
    ) -> Flow {
        let mut top = y;
        let mut first_baseline = None;
        let mut prev_bottom: Option<f32> = None;
        for block in blocks {
            let (margin_top, margin_bottom) = block_margins(block, self.base, env.depth > 0);
            if let Some(below) = prev_bottom {
                top += below.max(margin_top);
            }
            let flow = self.block(block, x, top, width, env, out);
            if first_baseline.is_none() {
                first_baseline = flow.first_baseline;
            }
            top += flow.height;
            prev_bottom = Some(margin_bottom);
        }
        Flow {
            height: top - y,
            first_baseline,
        }
    }

    fn block(
        &mut self,
        block: &Block,
        x: f32,
        y: f32,
        width: f32,
        env: BlockEnv,
        out: &mut Out,
    ) -> Flow {
        match block {
            Block::Paragraph(inline)
                if inline.text.trim().chars().count() == 1
                    && inline.text.trim().starts_with(IMAGE_MARK)
                    && inline.images.len() == 1
                    && !crate::app::preview::markdown::targets::is_remote(&inline.images[0].url) =>
            {
                let img = &inline.images[0];
                let h = img
                    .height
                    .map_or(140.0, |px| (px as f32).clamp(32.0, 320.0));
                let w = match img.width {
                    Some(winc_preview::markdown::Length::Px(px)) => (px as f32).min(width),
                    Some(winc_preview::markdown::Length::Percent(bp)) => {
                        width * (bp as f32 / 10_000.0)
                    }
                    None => width,
                }
                .max(48.0);
                let alt = if img.alt.is_empty() {
                    winc_i18n::t!("preview-markdown-image-alt").to_owned()
                } else {
                    img.alt.clone()
                };
                self.image_slots
                    .push((Rect::new(x, y, w, h), img.url.clone(), alt));
                Flow {
                    height: h,
                    first_baseline: None,
                }
            }
            Block::Paragraph(inline) => {
                self.flow(inline, x, y, width, self.body_para(env), &mut out.items)
            }
            Block::Heading(level, inline) => self.heading(*level, inline, x, y, width, env, out),
            Block::Code { lang, text, .. } if lang != "mermaid" => {
                self.code(lang, text, x, y, width, out)
            }
            Block::Quote(alert, blocks) => self.quote(*alert, blocks, x, y, width, env, out),
            Block::List(start, items) => self.list(*start, items, x, y, width, env, out),
            Block::Rule(_) => self.rule(x, y, width, &mut out.items),
            Block::Footnote(label, blocks) => self.footnote(label, blocks, x, y, width, env, out),
            Block::Details {
                open,
                summary,
                blocks,
            } => self.details(*open, summary, blocks, x, y, width, env, out),
            Block::Table(aligns, rows, _) => {
                let flow = self.delegate(block, x, y, width, env, out);
                let md = format_table_markdown(aligns, rows);
                let csv = format_table_csv(rows);
                self.table_copies.push((
                    Rect::new(x, y, width, flow.height),
                    Arc::from(md),
                    Arc::from(csv),
                ));
                flow
            }
            Block::Math(tex, _) => {
                let flow = self.delegate(block, x, y, width, env, out);
                self.math_copies.push((
                    Rect::new(x, y, width, flow.height),
                    Arc::from(tex.as_str()),
                ));
                flow
            }
            // Mermaid 图等其余块继续委托给 winc-typeset。
            _ => self.delegate(block, x, y, width, env, out),
        }
    }

    fn body_para(&self, env: BlockEnv) -> Para {
        Para {
            size: self.base,
            bold: false,
            color: env.color,
            line: BODY_LINE,
            align: Align::None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn heading(
        &mut self,
        level: u8,
        inline: &Inline,
        x: f32,
        y: f32,
        width: f32,
        env: BlockEnv,
        out: &mut Out,
    ) -> Flow {
        let scale = [1.38, 1.23, 1.12, 1.0, 0.92, 0.88][(level as usize).clamp(1, 6) - 1];
        let size = (self.base * scale).round().max(10.0);
        let color = if level >= 5 {
            self.style.muted
        } else {
            env.color
        };
        let para = Para {
            size,
            bold: true,
            color,
            line: HEADING_LINE,
            align: Align::None,
        };
        let mut flow = self.flow(inline, x, y, width, para, &mut out.items);
        if level <= 2 {
            let gap = 5.0;
            out.items.push(Mark::Fill {
                rect: Rect::new(x, y + flow.height + gap, width, 1.0),
                color: self.style.divider,
                radius: 0.0,
            });
            flow.height += gap + 1.0;
        }
        out.anchors
            .push((winc_preview::markdown::slug(&inline.text), y, flow.height));
        flow
    }

    fn code(
        &mut self,
        lang: &str,
        text: &str,
        x: f32,
        y: f32,
        width: f32,
        out: &mut Out,
    ) -> Flow {
        let (syntax_lang, file_path) = parse_fence_info(lang);
        let size = (self.base * 0.88).round().max(10.0);
        let line_h = (size * 1.5).round();
        let metrics = self.frame.metrics_compat(AgentFont::Mono, size);
        let room = (width - CODE_PAD_X * 2.0).max(size);
        let language = winc_syntax::fence(syntax_lang);
        let is_diff = syntax_lang.eq_ignore_ascii_case("diff");
        let is_command = winc_typeset::runs_in_terminal(syntax_lang);
        let tokens = language.map_or_else(Vec::new, |l| winc_syntax::highlight_block(l, text));
        let bg_at = out.items.len();
        let mut top = y + CODE_HEADER + CODE_PAD_Y;
        let mut first_baseline = None;
        let line_room = if self.nowrap { f32::INFINITY } else { room };
        let mut max_line_w = 0.0_f32;
        let diff_added = self.app.palette.git_added.alpha(0.14);
        let diff_deleted = self.app.palette.git_deleted.alpha(0.14);
        let diff_hunk = self.app.palette.accent.alpha(0.10);

        let all_lines: Vec<&str> = text.split('\n').collect();
        const CODE_COLLAPSE_LINES: usize = 24;
        let fold_id = (all_lines.len() > CODE_COLLAPSE_LINES).then(|| {
            let base_id = winc_typeset::memo_key(|h| {
                std::hash::Hash::hash("code-fold", h);
                std::hash::Hash::hash(lang, h);
                std::hash::Hash::hash(text, h);
            });
            let seen = self.toggles.entry(base_id).or_default();
            let id = if *seen == 0 {
                base_id
            } else {
                winc_typeset::memo_key(|h| {
                    std::hash::Hash::hash(&base_id, h);
                    std::hash::Hash::hash(seen, h);
                })
            };
            *seen += 1;
            id
        });
        let code_collapsed = fold_id.is_some_and(|id| !self.toggled.contains(&id));
        let shown_lines = if code_collapsed {
            &all_lines[..CODE_COLLAPSE_LINES]
        } else {
            &all_lines[..]
        };

        for (n, &line) in shown_lines.iter().enumerate() {
            let line_bg = if is_diff {
                if line.starts_with('+') && !line.starts_with("+++") {
                    Some(diff_added)
                } else if line.starts_with('-') && !line.starts_with("---") {
                    Some(diff_deleted)
                } else if line.starts_with("@@") {
                    Some(diff_hunk)
                } else {
                    None
                }
            } else {
                None
            };
            let line_start_item = out.items.len();
            let flow = self.code_line(
                line,
                tokens.get(n).map_or(&[][..], Vec::as_slice),
                x + CODE_PAD_X,
                top,
                line_room,
                size,
                line_h,
                metrics.ascent,
                metrics.descent,
                &mut out.items,
            );
            let mut line_w = 0.0_f32;
            for item in &out.items[line_start_item..] {
                if let Mark::Text {
                    x: tx,
                    span: Some(sp),
                    ..
                } = item
                {
                    let end_x = (*tx - (x + CODE_PAD_X)) + sp.advances.iter().sum::<f32>();
                    line_w = line_w.max(end_x);
                }
            }
            max_line_w = max_line_w.max(line_w);
            if let Some(bg) = line_bg {
                out.items.insert(
                    line_start_item,
                    Mark::Fill {
                        rect: Rect::new(
                            x + 1.0,
                            top,
                            (if self.nowrap {
                                line_w + CODE_PAD_X * 2.0
                            } else {
                                width - 2.0
                            })
                            .max(width - 2.0),
                            flow.height,
                        ),
                        color: bg,
                        radius: 0.0,
                    },
                );
            }
            first_baseline.get_or_insert(top + flow.first_baseline.unwrap_or(0.0));
            top += flow.height;
        }

        let scroll_end = out.items.len() as u32;
        let overflow = self.nowrap && max_line_w > room + 0.5;
        let scroller_extra = if overflow {
            winc_typeset::SCROLL_BAR_ROOM
        } else {
            0.0
        };
        let fold_extra = if fold_id.is_some() { 26.0 } else { 0.0 };
        let height = (top + CODE_PAD_Y + scroller_extra + fold_extra - y)
            .max(CODE_HEADER + CODE_PAD_Y * 2.0);
        let rect = Rect::new(x, y, width, height);

        // 先画代码块整体背景、顶部语言栏与底部分隔线（位于代码文字之下）。
        let header_rect = Rect::new(x + 1.0, y + 1.0, (width - 2.0).max(0.0), CODE_HEADER - 1.0);
        let mut chrome = vec![
            Mark::Fill {
                rect,
                color: self.style.code_bg,
                radius: CODE_RADIUS,
            },
            Mark::Corners {
                rect: header_rect,
                color: self.style.code_header_bg,
                radii: [CODE_RADIUS - 1.0, CODE_RADIUS - 1.0, 0.0, 0.0],
            },
            Mark::Fill {
                rect: Rect::new(x + 1.0, y + CODE_HEADER, (width - 2.0).max(0.0), 1.0),
                color: self.style.code_border.alpha(0.55),
                radius: 0.0,
            },
        ];
        let ui_small = self.app.fonts.ui_small;
        let ui_metrics = self.frame.metrics_compat(AgentFont::Ui, ui_small);
        let label_baseline =
            y + (CODE_HEADER - ui_metrics.ascent - ui_metrics.descent) / 2.0 + ui_metrics.ascent;
        let header_label = match file_path {
            Some(path) => path.to_owned(),
            None if syntax_lang.is_empty() => "code".to_owned(),
            None => syntax_lang.to_owned(),
        };
        let label_color = if file_path.is_some() {
            self.style.link
        } else {
            self.style.muted
        };
        chrome.push(Mark::Text {
            x: x + CODE_PAD_X,
            baseline: label_baseline,
            text: header_label.clone().into(),
            font: font(AgentFont::Ui, ui_small, Faux::default()),
            color: label_color,
            span: None,
        });
        if let Some(path) = file_path {
            let label_w = self
                .frame
                .measure_compat(AgentFont::Ui, ui_small, &header_label);
            chrome.push(Mark::Link {
                rect: Rect::new(x + CODE_PAD_X, y, label_w, CODE_HEADER),
                url: path.into(),
                text: None,
                title: None,
                occurrence: 0,
            });
        }
        let chrome_len = chrome.len() as u32;
        out.items.splice(bg_at..bg_at, chrome);
        if overflow {
            let items_range = (bg_at as u32 + chrome_len)..(scroll_end + chrome_len);
            out.scrolls.push(winc_typeset::Scroller {
                items: items_range,
                rect: Rect::new(
                    x + CODE_PAD_X,
                    y + CODE_HEADER,
                    room,
                    height - CODE_HEADER,
                ),
                content: max_line_w,
                bg: Some(self.style.code_bg),
            });
        }

        if let Some(id) = fold_id {
            let toggle_h = 22.0;
            let toggle_y = y + height - toggle_h - 3.0;
            if code_collapsed {
                let fade_steps = 4;
                let fade_h = 24.0;
                for step in 0..fade_steps {
                    let alpha = (step + 1) as f32 / fade_steps as f32;
                    let band_h = fade_h / fade_steps as f32;
                    out.items.push(Mark::Fill {
                        rect: Rect::new(
                            x + 1.0,
                            toggle_y - fade_h + band_h * step as f32,
                            (width - 2.0).max(0.0),
                            band_h + 0.5,
                        ),
                        color: self.style.code_bg.alpha(alpha),
                        radius: 0.0,
                    });
                }
            }
            let label = if code_collapsed {
                t!("agent-code-expand", count = all_lines.len()).to_string()
            } else {
                t!("agent-code-collapse").to_string()
            };
            let tw = self
                .frame
                .measure_compat(AgentFont::Ui, ui_small, &label);
            let pill_w = (tw + 18.0).min((width - 16.0).max(24.0));
            let pill = Rect::new(
                (x + (width - pill_w) / 2.0).round(),
                toggle_y,
                pill_w,
                toggle_h,
            );
            out.items.push(Mark::Fill {
                rect: pill,
                color: self.style.code_header_bg,
                radius: toggle_h / 2.0,
            });
            out.items.push(Mark::Text {
                x: pill.x + (pill.w - tw) / 2.0,
                baseline: toggle_y
                    + (toggle_h - ui_metrics.ascent - ui_metrics.descent) / 2.0
                    + ui_metrics.ascent,
                text: label.into(),
                font: font(AgentFont::Ui, ui_small, Faux::default()),
                color: self.style.muted,
                span: None,
            });
            out.items.push(Mark::Link {
                rect: pill,
                url: format!("{}{id:x}", winc_typeset::DETAILS).into(),
                text: None,
                title: None,
                occurrence: out.items.len(),
            });
        }

        // 外框细描边盖在最上层，保持圆角锐利；最后压入复制/换行/运行按钮命中项。
        out.items.push(Mark::path(
            rounded_frame(rect, CODE_RADIUS),
            1.0,
            self.style.code_border,
        ));
        out.items.push(Mark::Code {
            rect,
            text: text.into(),
            chars: 0..0,
            diagram: false,
            command: is_command,
            source: None,
        });

        Flow {
            height,
            first_baseline,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn code_line(
        &mut self,
        line: &str,
        tokens: &[winc_syntax::Token],
        x: f32,
        y: f32,
        room: f32,
        size: f32,
        line_h: f32,
        ascent: f32,
        descent: f32,
        out: &mut Vec<Mark>,
    ) -> Flow {
        let text_color = self.style.text;
        let raw_chars: Vec<char> = line.chars().collect();
        let mut raw_colors = vec![text_color; raw_chars.len()];
        for token in tokens {
            let color = self.app.palette.token(token.kind, Default::default());
            for c in &mut raw_colors[token.start.min(raw_chars.len())..token.end.min(raw_chars.len())]
            {
                *c = color;
            }
        }
        let (chars, colors) = expand_code_tabs(&raw_chars, &raw_colors);
        let baseline_at = |top: f32| y + top + (line_h - ascent - descent) / 2.0 + ascent;
        let flush = |out: &mut Vec<Mark>,
                     run: &mut (String, Vec<f32>, usize, f32, Option<Color>),
                     top: f32| {
            if !run.0.is_empty() {
                out.push(Mark::Text {
                    x: x + run.3,
                    baseline: baseline_at(top),
                    text: std::mem::take(&mut run.0).into(),
                    font: font(AgentFont::Mono, size, Faux::default()),
                    color: run.4.unwrap_or(text_color),
                    span: Some(Span {
                        start: run.2,
                        advances: std::mem::take(&mut run.1).into(),
                        source: None,
                        jumps: None,
                    }),
                });
            }
            run.4 = None;
        };
        let (mut top, mut pen) = (0.0, 0.0);
        let mut run = (String::new(), Vec::new(), 0, 0.0, None);
        let widths = self
            .frame
            .advances_faux(AgentFont::Mono, Faux::default(), size, &chars);
        for (i, &c) in chars.iter().enumerate() {
            let w = widths[i];
            if pen + w > room && pen > 0.0 {
                flush(out, &mut run, top);
                top += line_h;
                pen = 0.0;
            }
            if run.4.is_some_and(|rc| rc != colors[i]) {
                flush(out, &mut run, top);
            }
            if run.0.is_empty() {
                run.2 = self.chars;
                run.3 = pen;
            }
            run.4 = Some(colors[i]);
            run.0.push(c);
            run.1.push(w);
            self.text.push(c);
            self.chars += 1;
            pen += w;
        }
        flush(out, &mut run, top);
        if chars.is_empty() {
            out.push(Mark::Text {
                x,
                baseline: baseline_at(0.0),
                text: "".into(),
                font: font(AgentFont::Mono, size, Faux::default()),
                color: text_color,
                span: Some(Span {
                    start: self.chars,
                    advances: Arc::new([]),
                    source: None,
                    jumps: None,
                }),
            });
        }
        self.text.push('\n');
        self.chars += 1;
        Flow {
            height: top + line_h,
            first_baseline: Some((line_h - ascent - descent) / 2.0 + ascent),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn quote(
        &mut self,
        alert: Option<Alert>,
        blocks: &[Block],
        x: f32,
        y: f32,
        width: f32,
        env: BlockEnv,
        out: &mut Out,
    ) -> Flow {
        let base = self.base;
        let bar_w = 2.0;
        let pad_left = 12.0;
        let pad_right = 28.0;
        let pad_y = 6.0;
        let inner_x = x + bar_w + pad_left;
        let room = (width - bar_w - pad_left - pad_right).max(1.0);
        let (bar_color, bg_color, inner_env) = match alert {
            Some(alert) => {
                let c = ChatStyle::alert(self.style.dark, alert);
                let bg = c.alpha(if self.style.dark { 0.09 } else { 0.06 });
                (
                    c,
                    bg,
                    BlockEnv {
                        depth: env.depth + 1,
                        ..env
                    },
                )
            }
            None => (
                self.style.quote_bar,
                self.style.quote_bg,
                BlockEnv {
                    color: self.style.muted,
                    depth: env.depth + 1,
                },
            ),
        };
        let bg_at = out.items.len();
        out.items.push(Mark::Corners {
            rect: Rect::default(),
            color: bg_color,
            radii: [2.0, 5.0, 5.0, 2.0],
        });
        let mut top = y + pad_y;
        let mut first_baseline = None;
        if let Some(alert) = alert {
            let title = match alert {
                Alert::Note => t!("agent-alert-note"),
                Alert::Tip => t!("agent-alert-tip"),
                Alert::Important => t!("agent-alert-important"),
                Alert::Warning => t!("agent-alert-warning"),
                Alert::Caution => t!("agent-alert-caution"),
            };
            let inline = Inline {
                text: title.to_owned(),
                runs: vec![winc_preview::markdown::Run {
                    end: title.len(),
                    style: Style::default(),
                }],
                ..Inline::default()
            };
            let para = Para {
                size: base,
                bold: true,
                color: bar_color,
                line: BODY_LINE,
                align: Align::None,
            };
            let flow = self.flow(&inline, inner_x, top, room, para, &mut out.items);
            first_baseline = flow.first_baseline;
            top += flow.height + 3.0;
        }
        let text_start = self.text.len();
        let flow = self.blocks(blocks, inner_x, top, room, inner_env, out);
        first_baseline = first_baseline.or(flow.first_baseline);
        let height = (top + flow.height + pad_y - y).max(base * BODY_LINE);
        // Clear nested quote targets in place so `out.scrolls` item indices stay valid.
        for item in &mut out.items[bg_at..] {
            if let Mark::Quote { rect, text } = item {
                *rect = Rect::default();
                *text = Arc::from("");
            }
        }
        out.items[bg_at] = Mark::Corners {
            rect: Rect::new(x, y, width, height),
            color: bg_color,
            radii: [2.0, 5.0, 5.0, 2.0],
        };
        out.items.push(Mark::Fill {
            rect: Rect::new(x, y, bar_w, height),
            color: bar_color,
            radius: 1.5,
        });
        let quote_text = self.text[text_start..].trim();
        if !quote_text.is_empty() {
            out.items.push(Mark::Quote {
                rect: Rect::new(x, y, width, height),
                text: Arc::from(quote_text),
            });
        }
        Flow {
            height,
            first_baseline,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn list(
        &mut self,
        start: Option<u64>,
        items: &[ListItem],
        x: f32,
        y: f32,
        width: f32,
        env: BlockEnv,
        out: &mut Out,
    ) -> Flow {
        let base = self.base;
        let mut indent = (base * 1.45).round();
        if let Some(start) = start {
            let last_num = start.saturating_add(items.len().saturating_sub(1) as u64);
            let marker = format!("{last_num}.");
            let needed = self.frame.measure_compat(AgentFont::Prose, base, &marker) + base * 0.5;
            indent = indent.max(needed.ceil());
        }
        let content_x = x + indent;
        let room = (width - indent).max(1.0);
        let inner = BlockEnv {
            depth: env.depth + 1,
            ..env
        };
        let gap = (base * 0.3).round();
        let mut top = y;
        let mut first_baseline = None;
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                top += gap;
            }
            let (item_x, item_room) = if item.bare {
                (x, width)
            } else {
                (content_x, room)
            };
            let flow = self.blocks(&item.blocks, item_x, top, item_room, inner, out);
            first_baseline = first_baseline.or(flow.first_baseline);
            let baseline = flow.first_baseline;
            match (item.task, start) {
                _ if item.bare => {}
                (Some(checked), _) => {
                    let size = (base * 0.9).round();
                    let mid = baseline.map_or(top + base * 0.8, |b| b - base * 0.35);
                    out.items.push(Mark::Check {
                        rect: Rect::new(
                            content_x - size - base * 0.4,
                            mid - size / 2.0,
                            size,
                            size,
                        ),
                        checked,
                        source: u32::MAX,
                    });
                }
                (None, Some(start)) => {
                    let marker = format!("{}.", start + i as u64);
                    self.marker(
                        &marker,
                        content_x,
                        top,
                        baseline,
                        self.style.muted,
                        &mut out.items,
                    );
                }
                (None, None) => self.bullet(content_x, top, baseline, env.depth, &mut out.items),
            }
            top += flow.height.max(if item.blocks.is_empty() {
                base * BODY_LINE
            } else {
                0.0
            });
        }
        Flow {
            height: top - y,
            first_baseline,
        }
    }

    fn rule(&self, x: f32, y: f32, width: f32, out: &mut Vec<Mark>) -> Flow {
        out.push(Mark::Fill {
            rect: Rect::new(x, y, width, 1.0),
            color: self.style.divider,
            radius: 0.0,
        });
        Flow {
            height: 1.0,
            first_baseline: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn footnote(
        &mut self,
        label: &str,
        blocks: &[Block],
        x: f32,
        y: f32,
        width: f32,
        env: BlockEnv,
        out: &mut Out,
    ) -> Flow {
        let inner = BlockEnv {
            color: self.style.muted,
            depth: env.depth + 1,
        };
        let marker = format!("{label}.");
        let indent = (self.base * 1.45)
            .max(
                self.frame
                    .measure_compat(AgentFont::Prose, self.base, &marker)
                    + self.base * 0.5,
            )
            .ceil();
        let room = (width - indent).max(1.0);
        let flow = self.blocks(blocks, x + indent, y, room, inner, out);
        self.marker(
            &marker,
            x + indent,
            y,
            flow.first_baseline,
            self.style.muted,
            &mut out.items,
        );
        out.anchors
            .push((format!("fn-{label}"), y, flow.height));
        flow
    }

    #[allow(clippy::too_many_arguments)]
    fn details(
        &mut self,
        open: bool,
        summary: &Inline,
        blocks: &[Block],
        x: f32,
        y: f32,
        width: f32,
        env: BlockEnv,
        out: &mut Out,
    ) -> Flow {
        let base_id = winc_typeset::memo_key(|h| {
            std::hash::Hash::hash("details", h);
            std::hash::Hash::hash(&summary.text, h);
        });
        let seen = self.toggles.entry(base_id).or_default();
        let id = if *seen == 0 {
            base_id
        } else {
            winc_typeset::memo_key(|h| {
                std::hash::Hash::hash(&base_id, h);
                std::hash::Hash::hash(seen, h);
            })
        };
        *seen += 1;
        let open = open != self.toggled.contains(&id);
        let indent = (self.base * 1.25).round();
        let room = (width - indent).max(1.0);
        let para = Para {
            bold: true,
            ..self.body_para(env)
        };
        let flow = self.flow(summary, x + indent, y, room, para, &mut out.items);
        let arrow = if open { "▾" } else { "▸" };
        self.marker(
            arrow,
            x + indent,
            y,
            flow.first_baseline,
            self.style.muted,
            &mut out.items,
        );
        // 整行可点；排在 summary 内部链接之后，保证标题里的链接优先命中。
        out.items.push(Mark::Link {
            occurrence: out.items.len(),
            rect: Rect::new(x, y, width, flow.height),
            url: format!("{}{id:x}", winc_typeset::DETAILS).into(),
            text: None,
            title: None,
        });
        if !open {
            return flow;
        }
        let top = y + flow.height + (self.base * 0.4).round();
        let inner = self.blocks(
            blocks,
            x,
            top,
            width,
            BlockEnv {
                depth: env.depth + 1,
                ..env
            },
            out,
        );
        Flow {
            height: top + inner.height - y,
            first_baseline: flow.first_baseline,
        }
    }

    fn marker(
        &mut self,
        marker: &str,
        content_x: f32,
        y: f32,
        baseline: Option<f32>,
        color: Color,
        out: &mut Vec<Mark>,
    ) {
        let size = self.base;
        let baseline = baseline.unwrap_or_else(|| {
            let m = self.frame.metrics_compat(AgentFont::Prose, size);
            y + (size * BODY_LINE - m.ascent - m.descent) / 2.0 + m.ascent
        });
        let w = self.frame.measure_compat(AgentFont::Prose, size, marker);
        out.push(Mark::Text {
            x: content_x - size * 0.4 - w,
            baseline,
            text: marker.into(),
            font: font(AgentFont::Prose, size, Faux::default()),
            color,
            span: None,
        });
    }

    fn bullet(
        &self,
        content_x: f32,
        top: f32,
        baseline: Option<f32>,
        depth: usize,
        out: &mut Vec<Mark>,
    ) {
        let base = self.base;
        let mid = baseline.map_or(top + base * 0.8, |b| b - base * 0.34);
        let cx = content_x - base * 0.65;
        let color = self.style.muted;
        match depth {
            0 => {
                let r = (base * 0.16).max(2.0);
                out.push(Mark::Fill {
                    rect: Rect::new(cx - r, mid - r, r * 2.0, r * 2.0),
                    color,
                    radius: r,
                });
            }
            1 => {
                let r = (base * 0.15).max(2.0);
                out.push(Mark::path(
                    vec![Stroke::Circle(cx, mid, r)],
                    (base * 0.08).max(1.0),
                    color,
                ));
            }
            _ => {
                let side = (base * 0.28).max(3.5);
                out.push(Mark::Fill {
                    rect: Rect::new(cx - side / 2.0, mid - side / 2.0, side, side),
                    color,
                    radius: 1.0,
                });
            }
        }
    }

    fn delegate(
        &mut self,
        block: &Block,
        x: f32,
        y: f32,
        width: f32,
        env: BlockEnv,
        out: &mut Out,
    ) -> Flow {
        let p = self.app.palette.clone();
        let images = HashMap::new();
        let mut sub_out = Out::default();
        let mut cx = Cx {
            frame: self.frame,
            base: self.base,
            prose: winc_theme::PROSE_FONT,
            token: &|kind, scope| p.token(kind, scope),
            surface: self.surface,
            accent: p.accent,
            colors: Colors::new(p.text, p.text_muted, p.accent, p.dark)
                .with_table_stripes(p.text.alpha(if p.dark { 0.045 } else { 0.035 })),
            dark: p.dark,
            images: &images,
            image_path: &|_| None,
            wanted: Vec::new(),
            memo: self.memo,
            toggled: self.toggled,
            text: String::new(),
            chars: 0,
            raw: None,
            cell: None,
            preedit: false,
            line_numbers: false,
            code_header: 0.0,
            code_wrap: true,
            bleed: (0.0, 0.0),
            tall: 360.0,
            repeat: 0,
            toggles: HashMap::new(),
            heading_number: None,
        };
        let sub_env = Env {
            color: env.color,
            depth: env.depth,
        };
        let flow = cx.block(block, x, y, width, sub_env, &mut sub_out);
        let item_base = out.items.len() as u32;
        let char_base = self.chars;
        for item in &mut sub_out.items {
            if let Mark::Text {
                span: Some(span), ..
            } = item
            {
                span.start += char_base;
            }
        }
        for scroller in &mut sub_out.scrolls {
            scroller.items = scroller.items.start + item_base..scroller.items.end + item_base;
        }
        out.items.extend(sub_out.items);
        out.anchors.extend(sub_out.anchors);
        out.scrolls.extend(sub_out.scrolls);
        self.text.push_str(&cx.text);
        self.chars += cx.chars;
        self.end_paragraph();
        Flow {
            height: flow.height,
            first_baseline: None,
        }
    }

    fn end_paragraph(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
            self.chars += 1;
        }
    }

    fn flow(
        &mut self,
        inline: &Inline,
        x: f32,
        y: f32,
        width: f32,
        para: Para,
        out: &mut Vec<Mark>,
    ) -> Flow {
        let (atoms, runs) = self.atoms(inline, para, width);
        let lines = break_lines(&atoms, width);
        let mut top = y;
        let mut first_baseline = None;
        let main = self.frame.metrics_compat(AgentFont::Prose, para.size);
        let mut prev_end = 0;
        for line in lines {
            if atoms[prev_end..line.start]
                .iter()
                .any(|a| matches!(a.kind, AtomKind::Newline))
            {
                self.text.push('\n');
                self.chars += 1;
            }
            prev_end = line.end;
            let slice = &atoms[line];
            let (mut ascent, mut descent) = (main.ascent, main.descent);
            let mut line_h = para.size * para.line;
            for atom in slice {
                match &atom.kind {
                    AtomKind::Char(_) => {
                        let st = runs[atom.run];
                        if st.size > para.size {
                            let m = self.frame.metrics_compat(st.font, st.size);
                            ascent = ascent.max(m.ascent);
                            descent = descent.max(m.descent);
                            line_h = line_h.max(st.size * para.line);
                        }
                    }
                    AtomKind::Math { boxed, .. } => {
                        ascent = ascent.max(boxed.asc + 1.0);
                        descent = descent.max(boxed.desc + 1.0);
                        line_h = line_h.max(boxed.asc + boxed.desc + 4.0);
                    }
                    _ => {}
                }
            }
            let half = ((line_h - ascent - descent) / 2.0).max(0.0);
            let baseline = top + ascent + half;
            first_baseline.get_or_insert(baseline);
            let height = ascent + descent + half * 2.0;

            let used: f32 = slice
                .iter()
                .rev()
                .skip_while(|a| a.space)
                .map(|a| a.width)
                .sum();
            let align = match para.align {
                Align::None => inline.align,
                align => align,
            };
            let mut pen = x + match align {
                Align::Center => ((width - used) / 2.0).max(0.0),
                Align::Right => (width - used).max(0.0),
                Align::None | Align::Left => 0.0,
            };
            self.emit_line(slice, &runs, &mut pen, baseline, (top, height), inline, out);
            top += height;
        }
        self.end_paragraph();
        Flow {
            height: top - y,
            first_baseline,
        }
    }

    fn style_of(&self, inline: &Inline, style: Style, para: Para) -> RunStyle {
        let code = style.has(Style::CODE);
        let note = style.has(Style::NOTE);
        let (sup, sub) = (style.has(Style::SUP), style.has(Style::SUB));
        let size = if code {
            (para.size * 0.88).round().max(10.0)
        } else if note || sup || sub {
            (para.size * 0.75).round().max(9.0)
        } else if style.has(Style::SMALL) {
            (para.size * 0.88).round().max(10.0)
        } else {
            para.size
        };
        let rgba = |index: u16| -> Option<Color> {
            let &[r, g, b, a] = inline.colors.get(index.checked_sub(1)? as usize)?;
            Some(Color {
                r: f32::from(r) / 255.0,
                g: f32::from(g) / 255.0,
                b: f32::from(b) / 255.0,
                a: f32::from(a) / 255.0,
            })
        };
        RunStyle {
            font: if code {
                AgentFont::Mono
            } else {
                AgentFont::Prose
            },
            faux: Faux {
                bold: !code && (para.bold || style.has(Style::STRONG)),
                italic: style.has(Style::EMPHASIS),
            },
            size,
            color: rgba(style.color).unwrap_or(if style.has(Style::SYNTAX) {
                self.style.muted
            } else if style.link != 0 || note {
                self.style.link
            } else {
                para.color
            }),
            background: rgba(style.background),
            flags: style.flags,
            link: style.link,
            rise: if note || sup {
                para.size * 0.32
            } else if sub {
                -para.size * 0.14
            } else {
                0.0
            },
        }
    }

    fn atoms(&mut self, inline: &Inline, para: Para, width: f32) -> (Vec<Atom>, Vec<RunStyle>) {
        let mut atoms = Vec::with_capacity(inline.text.len());
        let mut runs = Vec::new();
        let mut images = inline.images.iter();
        for (range, style) in inline.runs() {
            let run = runs.len();
            let st = self.style_of(inline, style, para);
            runs.push(st);
            let code = style.has(Style::CODE);
            let pad = (st.size * 0.28).round().max(3.0);
            let gap = (st.size * 0.13).round().max(1.0);
            let lead = atoms.len();
            let trailing_gap = if code {
                let previous = inline.text[..range.start].chars().next_back();
                let next = inline.text[range.end..].chars().next();
                let leading_gap = if previous.is_some_and(|c| !c.is_whitespace()) {
                    gap
                } else {
                    0.0
                };
                atoms.push(Atom {
                    kind: AtomKind::Pad {
                        leading: true,
                        gap: leading_gap,
                    },
                    width: pad + leading_gap,
                    run,
                    brk: !previous.is_some_and(no_break_after),
                    space: false,
                });
                if next.is_some_and(|c| !c.is_whitespace()) {
                    gap
                } else {
                    0.0
                }
            } else {
                0.0
            };
            if style.has(Style::MATH) {
                let tex = &inline.text[range];
                let boxed = Arc::new(winc_typeset::lay_inline_math(
                    self.frame,
                    winc_theme::PROSE_FONT,
                    tex,
                    st.size,
                    st.color,
                    self.style.dark,
                ));
                let prev = atoms.last().and_then(|a| match a.kind {
                    AtomKind::Char(p) => Some(p),
                    _ => None,
                });
                atoms.push(Atom {
                    kind: AtomKind::Math {
                        boxed: boxed.clone(),
                        tex: Arc::from(tex),
                    },
                    width: boxed.w + 2.0,
                    run,
                    brk: !prev.is_some_and(no_break_after) && !atoms.is_empty(),
                    space: false,
                });
                continue;
            }
            for c in inline.text[range].chars() {
                if c == IMAGE_MARK {
                    let image = images.next();
                    let alt = image
                        .filter(|img| !img.alt.is_empty())
                        .map_or(winc_i18n::t!("preview-markdown-image-alt"), |img| {
                            img.alt.as_str()
                        });
                    if let Some(img) = image
                        && crate::app::preview::markdown::targets::is_remote(&img.url)
                    {
                        let badge = format!("[{alt} ↗]");
                        for ch in badge.chars() {
                            Self::push_char(&mut atoms, ch, run);
                        }
                        continue;
                    }
                    for alt_c in alt.chars() {
                        Self::push_char(&mut atoms, alt_c, run);
                    }
                    continue;
                }
                if c == '\n' {
                    atoms.push(Atom {
                        kind: AtomKind::Newline,
                        width: 0.0,
                        run,
                        brk: true,
                        space: false,
                    });
                    continue;
                }
                Self::push_char(&mut atoms, c, run);
            }
            for segment in atoms[lead + usize::from(code)..]
                .split_mut(|atom| matches!(atom.kind, AtomKind::Newline))
            {
                if segment.is_empty() {
                    continue;
                }
                let chars: Vec<_> = segment
                    .iter()
                    .filter_map(|atom| match atom.kind {
                        AtomKind::Char(c) => Some(c),
                        _ => None,
                    })
                    .collect();
                let advances = self.frame.advances_faux(st.font, st.faux, st.size, &chars);
                for (atom, advance) in segment.iter_mut().zip(advances) {
                    atom.width = advance;
                    atom.brk &= advance != 0.0;
                }
            }
            if code {
                if let Some(first) = atoms.get_mut(lead + 1) {
                    first.brk = false;
                }
                atoms.push(Atom {
                    kind: AtomKind::Pad {
                        leading: false,
                        gap: trailing_gap,
                    },
                    width: pad + trailing_gap,
                    run,
                    brk: false,
                    space: false,
                });
                // Move a short code span as one unit. Longer spans can still wrap.
                if atoms[lead..].iter().map(|atom| atom.width).sum::<f32>() <= width {
                    for atom in &mut atoms[lead + 1..] {
                        atom.brk = false;
                        atom.space = false;
                    }
                }
            }
        }
        (atoms, runs)
    }

    fn push_char(atoms: &mut Vec<Atom>, c: char, run: usize) {
        let c = if c == '\t' { ' ' } else { c };
        let prev = atoms.last().and_then(|atom| match atom.kind {
            AtomKind::Char(previous) => Some(previous),
            _ => None,
        });
        let joined_cluster = prev.is_some_and(|p| {
            p == '\u{200D}'
                || c == '\u{200D}'
                || matches!(
                    c,
                    '\u{0300}'..='\u{036F}'
                        | '\u{1AB0}'..='\u{1AFF}'
                        | '\u{1DC0}'..='\u{1DFF}'
                        | '\u{20D0}'..='\u{20FF}'
                        | '\u{FE0E}'..='\u{FE0F}'
                        | '\u{FE20}'..='\u{FE2F}'
                        | '\u{1F3FB}'..='\u{1F3FF}'
                        | '\u{E0020}'..='\u{E007F}'
                )
        });
        let brk = if joined_cluster {
            false
        } else {
            match prev {
                Some(p) => can_break(p, c),
                None => !atoms.is_empty() && !no_break_before(c),
            }
        };
        atoms.push(Atom {
            kind: AtomKind::Char(c),
            width: 0.0,
            run,
            brk,
            space: is_space(c),
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_line(
        &mut self,
        atoms: &[Atom],
        runs: &[RunStyle],
        pen: &mut f32,
        baseline: f32,
        (top, height): (f32, f32),
        inline: &Inline,
        out: &mut Vec<Mark>,
    ) {
        let mut i = 0;
        while i < atoms.len() {
            let run = atoms[i].run;
            let st = runs[run];
            let group = out.len();
            let start = *pen;
            let j = i + atoms[i..].iter().take_while(|atom| atom.run == run).count();
            let chunk = &atoms[i..j];
            if chunk.len() == 1
                && let AtomKind::Math { boxed, tex } = &chunk[0].kind
            {
                let dx = *pen + 1.0;
                for item in &boxed.items {
                    out.push(item.moved(dx, baseline - st.rise, 0));
                }
                self.text.push_str(tex);
                self.chars += tex.chars().count();
                *pen += chunk[0].width;
                i = j;
                continue;
            }
            let leading: f32 = chunk
                .iter()
                .take_while(|atom| !matches!(atom.kind, AtomKind::Char(_)))
                .map(|atom| atom.width)
                .sum();
            let trailing_pad: f32 = chunk
                .iter()
                .rev()
                .take_while(|atom| !matches!(atom.kind, AtomKind::Char(_)))
                .map(|atom| atom.width)
                .sum();
            let chars: Vec<_> = chunk
                .iter()
                .filter_map(|atom| match atom.kind {
                    AtomKind::Char(c) => Some(c),
                    _ => None,
                })
                .collect();
            let mut trailing_space = 0.0;
            if chars.is_empty() {
                *pen += leading;
            } else {
                let text: String = chars.iter().collect();
                // Paint and measure the same styled run. Shaping a mixed Latin/CJK
                // run can change its advance compared with measuring each glyph alone.
                let advances = self.frame.advances_faux(st.font, st.faux, st.size, &chars);
                trailing_space = advances
                    .iter()
                    .rev()
                    .zip(chunk.iter().rev())
                    .take_while(|(_, atom)| atom.space)
                    .map(|(width, _)| width)
                    .sum();
                let width = advances.iter().sum::<f32>();
                self.text.push_str(&text);
                out.push(Mark::Text {
                    x: start + leading,
                    baseline: baseline - st.rise,
                    text: text.into(),
                    font: font(st.font, st.size, st.faux),
                    color: st.color,
                    span: Some(Span {
                        start: self.chars,
                        advances: advances.into(),
                        source: None,
                        jumps: None,
                    }),
                });
                self.chars += chars.len();
                *pen += leading + width + trailing_pad;
            }
            let end = *pen - trailing_space;
            if st.flags & Style::CODE != 0 && end > start {
                let m = self.frame.metrics_compat(st.font, st.size);
                let pad_y = (st.size * 0.07).max(1.0);
                let start_gap = match atoms[i].kind {
                    AtomKind::Pad { leading: true, gap } => gap,
                    _ => 0.0,
                };
                let end_gap = match atoms[j - 1].kind {
                    AtomKind::Pad {
                        leading: false,
                        gap,
                    } => gap,
                    _ => 0.0,
                };
                let rect = Rect::new(
                    start + start_gap,
                    baseline - m.ascent - pad_y,
                    (end - start - start_gap - end_gap).max(0.0),
                    m.ascent + m.descent + pad_y * 2.0,
                );
                out.insert(
                    group,
                    Mark::Fill {
                        rect,
                        color: self.style.inline_code_bg,
                        radius: INLINE_CODE_RADIUS,
                    },
                );
            }
            if let Some(bg) = st.background
                && end > start
            {
                let m = self.frame.metrics_compat(st.font, st.size);
                let pad = st.size * 0.08;
                out.insert(
                    group,
                    Mark::Fill {
                        rect: Rect::new(
                            start,
                            baseline - m.ascent - pad,
                            end - start,
                            m.ascent + m.descent + pad * 2.0,
                        ),
                        color: bg,
                        radius: 2.0,
                    },
                );
            }
            if st.flags & Style::MARK != 0 && end > start {
                let m = self.frame.metrics_compat(st.font, st.size);
                let pad = st.size * 0.1;
                let rect = Rect::new(
                    start,
                    baseline - m.ascent - pad,
                    end - start,
                    m.ascent + m.descent + pad * 2.0,
                );
                out.insert(
                    group,
                    Mark::Fill {
                        rect,
                        color: self.style.mark_bg,
                        radius: 2.0,
                    },
                );
            }
            if st.flags & Style::UNDERLINE != 0 && end > start {
                let thick = (st.size / 16.0).max(1.0);
                out.push(Mark::Fill {
                    rect: Rect::new(start, baseline + st.size * 0.14, end - start, thick),
                    color: st.color,
                    radius: 0.0,
                });
            }
            if st.flags & Style::STRIKE != 0 && end > start {
                let thick = (st.size / 16.0).max(1.0);
                out.push(Mark::Fill {
                    rect: Rect::new(start, baseline - st.size * 0.3, end - start, thick),
                    color: st.color,
                    radius: 0.0,
                });
            }
            if st.link != 0
                && let Some(url) = inline.links.get(st.link as usize - 1)
            {
                if st.flags & Style::NOTE != 0
                    && let Some(num) = url.strip_prefix("#fn-")
                {
                    self.anchors
                        .push((format!("fnref-{num}"), top, height));
                }
                if st.flags & Style::CODE == 0 && end > start {
                    out.push(Mark::Fill {
                        rect: Rect::new(start, baseline + st.size * 0.16, end - start, 1.0),
                        color: self.style.link_underline,
                        radius: 0.0,
                    });
                }
                out.push(Mark::Link {
                    rect: Rect::new(start, top, (end - start).max(1.0), height),
                    url: url.as_str().into(),
                    text: None,
                    title: None,
                    occurrence: 0,
                });
            }
            i = j;
        }
    }
}

#[derive(Clone, Copy)]
struct RunStyle {
    pub(super) font: AgentFont,
    pub(super) faux: Faux,
    pub(super) size: f32,
    pub(super) color: Color,
    pub(super) background: Option<Color>,
    pub(super) flags: u16,
    pub(super) link: u16,
    pub(super) rise: f32,
}

struct Atom {
    pub(super) kind: AtomKind,
    pub(super) width: f32,
    pub(super) run: usize,
    pub(super) brk: bool,
    pub(super) space: bool,
}

enum AtomKind {
    Char(char),
    Pad { leading: bool, gap: f32 },
    Math {
        boxed: Arc<winc_typeset::InlineMath>,
        tex: Arc<str>,
    },
    Newline,
}

/// 将 Markdown 表格序列化为 GFM Markdown 源码（供表格一键复制）。
pub(super) fn format_table_markdown(aligns: &[Align], rows: &[Vec<Inline>]) -> String {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0).max(aligns.len());
    if cols == 0 || rows.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (r, row) in rows.iter().enumerate() {
        out.push('|');
        for c in 0..cols {
            let cell = row
                .get(c)
                .map_or("", |inline| inline.text.trim())
                .replace('|', "\\|")
                .replace('\n', " ");
            out.push(' ');
            out.push_str(&cell);
            out.push_str(" |");
        }
        out.push('\n');
        if r == 0 {
            out.push('|');
            for c in 0..cols {
                let sep = match aligns.get(c).copied().unwrap_or(Align::None) {
                    Align::Left => ":---",
                    Align::Center => ":---:",
                    Align::Right => "---:",
                    Align::None => "---",
                };
                out.push(' ');
                out.push_str(sep);
                out.push_str(" |");
            }
            out.push('\n');
        }
    }
    out.trim_end_matches('\n').to_owned()
}

/// 将 Markdown 表格序列化为 RFC 4180 CSV（供表格一键复制）。
pub(super) fn format_table_csv(rows: &[Vec<Inline>]) -> String {
    let mut out = String::new();
    for (r, row) in rows.iter().enumerate() {
        if r > 0 {
            out.push('\n');
        }
        for (c, cell) in row.iter().enumerate() {
            if c > 0 {
                out.push(',');
            }
            let text = cell.text.trim();
            if text.contains([',', '"', '\n', '\r']) {
                out.push('"');
                out.push_str(&text.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(text);
            }
        }
    }
    out
}

/// 解析代码块 fence info 字符串（如 `rust:src/main.rs` 或 `ts title="foo.ts"`）。
pub(super) fn parse_fence_info(info: &str) -> (&str, Option<&str>) {
    let trimmed = info.trim();
    if trimmed.is_empty() {
        return ("", None);
    }
    if let Some((lang, rest)) = trimmed.split_once(':') {
        let path = rest.split_whitespace().next().unwrap_or("").trim();
        if !path.is_empty()
            && !lang.contains(' ')
            && !path.starts_with("//")
            && (path.contains('/') || path.contains('\\') || path.contains('.'))
        {
            return (lang.trim(), Some(path));
        }
    }
    let mut parts = trimmed.split_whitespace();
    let lang = parts.next().unwrap_or("");
    let title = parts.find_map(|part| {
        part.strip_prefix("title=")
            .map(|v| v.trim_matches(|c| c == '"' || c == '\''))
            .filter(|v| !v.is_empty())
    });
    (lang, title)
}

pub(super) fn expand_code_tabs(chars: &[char], colors: &[Color]) -> (Vec<char>, Vec<Color>) {
    const TAB_WIDTH: usize = 4;
    let mut out_chars = Vec::with_capacity(chars.len());
    let mut out_colors = Vec::with_capacity(colors.len());
    let mut col = 0usize;
    for (&c, &color) in chars.iter().zip(colors.iter()) {
        if c == '\t' {
            let spaces = TAB_WIDTH - (col % TAB_WIDTH);
            out_chars.extend(std::iter::repeat_n(' ', spaces));
            out_colors.extend(std::iter::repeat_n(color, spaces));
            col += spaces;
        } else {
            out_chars.push(c);
            out_colors.push(color);
            col += 1;
        }
    }
    (out_chars, out_colors)
}

/// 对话流专用的块外边距（逻辑像素）；嵌套在列表或引用中时收紧。
pub(super) fn block_margins(block: &Block, base: f32, tight: bool) -> (f32, f32) {
    if tight {
        return match block {
            Block::List(..) => ((base * 0.25).round(), 0.0),
            Block::Paragraph(_) => ((base * 0.3).round(), (base * 0.3).round()),
            _ => ((base * 0.45).round(), (base * 0.45).round()),
        };
    }
    match block {
        Block::Heading(1 | 2, _) => ((base * 1.25).round(), (base * 0.55).round()),
        Block::Heading(..) => ((base * 1.0).round(), (base * 0.4).round()),
        Block::Code { .. } | Block::Table(..) | Block::Math(..) => {
            ((base * 0.65).round(), (base * 0.75).round())
        }
        Block::Quote(..) => ((base * 0.6).round(), (base * 0.7).round()),
        Block::List(..) => ((base * 0.5).round(), (base * 0.65).round()),
        Block::Rule(_) => ((base * 1.0).round(), (base * 1.0).round()),
        Block::Footnote(..) => ((base * 0.4).round(), (base * 0.4).round()),
        Block::Paragraph(_) | Block::Details { .. } => {
            ((base * 0.55).round(), (base * 0.65).round())
        }
    }
}

/// 沿 `rect` 内侧生成圆角描边线段，线宽 1 时精确落于外圈像素。
fn rounded_frame(rect: Rect, radius: f32) -> Vec<Stroke> {
    let (l, t) = (rect.x + 0.5, rect.y + 0.5);
    let (r, b) = (rect.right() - 0.5, rect.bottom() - 0.5);
    let k = radius.min((r - l) / 2.0).min((b - t) / 2.0).max(0.0);
    vec![
        Stroke::Line(l + k, t, r - k, t),
        Stroke::Line(r, t + k, r, b - k),
        Stroke::Line(r - k, b, l + k, b),
        Stroke::Line(l, b - k, l, t + k),
        Stroke::Arc(l + k, t + k, k, -PI, -FRAC_PI_2),
        Stroke::Arc(r - k, t + k, k, -FRAC_PI_2, 0.0),
        Stroke::Arc(r - k, b - k, k, 0.0, FRAC_PI_2),
        Stroke::Arc(l + k, b - k, k, FRAC_PI_2, PI),
    ]
}

fn break_lines(atoms: &[Atom], width: f32) -> Vec<std::ops::Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut x = 0.0;
    let mut last_break: Option<usize> = None;
    while i < atoms.len() {
        let atom = &atoms[i];
        if matches!(atom.kind, AtomKind::Newline) {
            lines.push(start..i);
            start = i + 1;
            i = start;
            x = 0.0;
            last_break = None;
            continue;
        }
        if atom.brk && i > start {
            last_break = Some(i);
        }
        if x + atom.width > width + 0.01 && i > start && !atom.space {
            let forced = |mut at: usize| {
                while at > start + 1
                    && match atoms[at].kind {
                        AtomKind::Char(c) => no_break_before(c),
                        AtomKind::Pad { leading, .. } => !leading,
                        _ => false,
                    }
                {
                    at -= 1;
                }
                if at > start + 1
                    && matches!(atoms[at - 1].kind, AtomKind::Pad { leading: true, .. })
                {
                    at -= 1;
                }
                at
            };
            let at = last_break
                .filter(|&b| b > start)
                .unwrap_or_else(|| forced(i));
            lines.push(start..at);
            start = at;
            while start < atoms.len() && atoms[start].space {
                start += 1;
            }
            i = start;
            x = 0.0;
            last_break = None;
            continue;
        }
        x += atom.width;
        i += 1;
    }
    if start < atoms.len() || lines.is_empty() {
        lines.push(start..atoms.len());
    }
    lines
}

fn is_space(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF
        | 0x20000..=0x2FA1F)
}

fn can_break(p: char, c: char) -> bool {
    (is_space(p) || is_cjk(p) || is_cjk(c))
        && !no_break_before(c)
        && (is_space(p) || !no_break_after(p))
}

fn no_break_before(c: char) -> bool {
    "，。．、；：？！）〕］｝」』】》〉〗〙〟…‥—”’»›,.;:?!)]}%·・".contains(c)
}

fn no_break_after(c: char) -> bool {
    "（〔［｛「『【《〈〖〘〝“‘«‹([{".contains(c)
}
