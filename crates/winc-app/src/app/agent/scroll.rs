use super::*;

impl App {
    pub(in crate::app) fn scroll_agent(&mut self, x: f32, y: f32, dx: f32, pixels: f32) -> bool {
        if !self.agent_rects().body.contains(x, y) {
            return false;
        }
        let animations_on = self.animations_on();
        let peer = self.over_agent_peer(x, y);
        if let Some(panel) = if peer {
            &mut self.agent_split.peer
        } else {
            &mut self.agent
        } {
            if panel.workspace_prompt_open() {
                panel.scroll_workspace_prompt(pixels);
                self.request_redraw();
                return true;
            }
            if panel.queue_viewport.contains(x, y) {
                panel.queue_scroll = (panel.queue_scroll + pixels).max(0.0);
            } else if panel.field.view.area.contains(x, y) {
                panel.field.wheel_scroll(pixels);
            } else if panel.viewport.h > 0.0 {
                if dx.abs() > pixels.abs()
                    && let Some((_, target)) = panel
                        .table_hits
                        .iter()
                        .find(|(rect, _)| rect.contains(x, y))
                        .copied()
                {
                    panel.scroll_table(target, dx);
                    self.request_redraw();
                    return true;
                }
                if pixels != 0.0
                    && let Some((_, card)) = panel
                        .command_scroll_hits
                        .iter()
                        .find(|(rect, _)| rect.contains(x, y))
                        .copied()
                    && panel.scroll_command_output(card, pixels)
                {
                    self.request_redraw();
                    return true;
                }
                if pixels != 0.0
                    && let Some((_, turn)) = panel
                        .tool_scroll_hits
                        .iter()
                        .find(|(rect, _)| rect.contains(x, y))
                        .cloned()
                    && panel.scroll_tool_box(&turn, pixels, Instant::now(), animations_on)
                {
                    self.request_redraw();
                    return true;
                }
                panel.scroll_viewport(pixels);
                if pixels != 0.0 {
                    panel.reveal_scrollbar(Instant::now(), animations_on);
                }
            }
            self.request_redraw();
        }
        true
    }

    pub(in crate::app) fn drag_agent_table_scrollbar(
        &mut self,
        target: [usize; 3],
        x: f32,
        last_x: f32,
        scale: f32,
    ) {
        if let Some(panel) = &mut self.agent {
            panel.scroll_table(target, (x - last_x) * scale);
            self.pointer.drag = Drag::AgentTableScrollbar {
                target,
                last_x: x,
                scale,
            };
            self.request_redraw();
        }
    }
}

impl Panel {
    fn scroll_command_output(&mut self, ordinal: usize, pixels: f32) -> bool {
        let Some(card) = self.transcript().and_then(|chat| chat.card_mut(ordinal)) else {
            return false;
        };
        let Some(max) = card
            .layout
            .as_ref()
            .map(|layout| layout.command_max_scroll())
        else {
            return false;
        };
        if max <= 0.0 {
            return false;
        }
        let current = if card.output_follow {
            max
        } else {
            card.output_scroll.clamp(0.0, max)
        };
        let next = (current + pixels).clamp(0.0, max);
        if (next - current).abs() <= 0.01 {
            return false;
        }
        card.output_scroll = next;
        card.output_follow = next >= max - 1.0;
        true
    }

    fn scroll_tool_box(
        &mut self,
        turn: &TurnKey,
        pixels: f32,
        now: Instant,
        animate: bool,
    ) -> bool {
        let Some(scroll) = self
            .transcript()
            .and_then(|chat| chat.tool_box_scrolls.get_mut(turn))
        else {
            return false;
        };
        if scroll.max_scroll <= 0.0 {
            return false;
        }
        let current = if scroll.follow_bottom {
            scroll.max_scroll
        } else {
            scroll.offset.clamp(0.0, scroll.max_scroll)
        };
        let next = (current + pixels).clamp(0.0, scroll.max_scroll);
        if (next - current).abs() <= 0.01 {
            return false;
        }
        scroll.offset = next;
        scroll.follow_bottom = next >= scroll.max_scroll - 1.0;
        scroll.reveal_scrollbar(now, animate);
        true
    }

    fn scroll_table(&mut self, [card, section, table]: [usize; 3], pixels: f32) {
        if let Some(layout) = self
            .transcript()
            .and_then(|chat| chat.card_mut(card))
            .and_then(|card| card.layout.as_mut())
        {
            layout.scroll_table(section, table, pixels);
        }
    }
}
