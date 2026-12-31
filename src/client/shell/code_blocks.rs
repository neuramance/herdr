use super::*;

const CODE_BLOCKS_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(250);
const COPIED_BADGE_DURATION: std::time::Duration = std::time::Duration::from_millis(1200);
const COPY_PILL_LABEL: &str = "[copy]";
const COPIED_PILL_LABEL: &str = "[✓ ok]";
const COPY_PILL_WIDTH: u16 = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CopyButtonHit {
    pub(super) pane_id: String,
    pub(super) rect: Rect,
    pub(super) text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AnchorCacheKey {
    pane_id: String,
    surface_revision: u64,
    inner_rect: Rect,
    scroll_offset: Option<usize>,
    blocks_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CachedCodeBlock {
    text: std::sync::Arc<str>,
    non_empty_lines: Vec<String>,
}

impl CachedCodeBlock {
    fn from_text(text: String) -> Self {
        let non_empty_lines = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        Self {
            text: std::sync::Arc::from(text),
            non_empty_lines,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct ClientCodeBlocksState {
    pane_id: Option<String>,
    fetched_revision: Option<u64>,
    fetched_agent_state: Option<(crate::api::schema::AgentStatus, u64)>,
    in_flight: bool,
    refresh_deadline: Option<std::time::Instant>,
    blocks: Vec<CachedCodeBlock>,
    blocks_generation: u64,
    anchor_cache_key: Option<AnchorCacheKey>,
    anchored_cache: Vec<AnchoredBlock>,
    visible_rows_scratch: Vec<String>,
    pub(super) hovered_button: Option<usize>,
    copied_pill: Option<(Rect, std::sync::Arc<str>)>,
    copied_deadline: Option<std::time::Instant>,
}

impl ClientCodeBlocksState {
    pub(super) fn reset(&mut self) {
        self.pane_id = None;
        self.fetched_revision = None;
        self.fetched_agent_state = None;
        self.in_flight = false;
        self.refresh_deadline = None;
        self.blocks.clear();
        self.blocks_generation = self.blocks_generation.saturating_add(1);
        self.anchor_cache_key = None;
        self.anchored_cache.clear();
        self.hovered_button = None;
        self.copied_pill = None;
        self.copied_deadline = None;
    }

    pub(super) fn next_deadline(&self) -> Option<std::time::Instant> {
        match (self.refresh_deadline, self.copied_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

#[derive(Clone, Debug)]
struct AnchoredBlock {
    pill_col: u16,
    pill_row: u16,
    text: std::sync::Arc<str>,
}

impl ClientShellState {
    fn focused_agent_state(&self, pane_id: &str) -> Option<(crate::api::schema::AgentStatus, u64)> {
        self.snapshot.as_deref().and_then(|snapshot| {
            snapshot
                .agents
                .iter()
                .find(|agent| agent.pane_id == pane_id)
                .map(|agent| (agent.agent_status, agent.state_change_seq))
        })
    }

    pub(super) fn schedule_code_blocks_refresh(&mut self, immediate: bool) {
        let Some(pane_id) = self.focused_pane_id() else {
            self.code_blocks.reset();
            return;
        };
        let Some(agent_state) = self.focused_agent_state(&pane_id) else {
            if self.code_blocks.pane_id.is_some() {
                self.code_blocks.reset();
            }
            return;
        };
        let revision = self.pane_surface.as_ref().and_then(|surface| {
            surface
                .panes
                .iter()
                .find(|pane| pane.pane_id == pane_id)
                .map(|pane| pane.content_revision)
        });
        let pane_changed = self.code_blocks.pane_id.as_deref() != Some(pane_id.as_str());
        if pane_changed {
            self.code_blocks.pane_id = Some(pane_id);
            self.code_blocks.fetched_revision = None;
            self.code_blocks.fetched_agent_state = None;
            self.code_blocks.in_flight = false;
            self.code_blocks.blocks.clear();
            self.code_blocks.blocks_generation =
                self.code_blocks.blocks_generation.saturating_add(1);
            self.code_blocks.anchor_cache_key = None;
            self.code_blocks.anchored_cache.clear();
            self.code_blocks.hovered_button = None;
        }
        let agent_state_changed = self.code_blocks.fetched_agent_state != Some(agent_state);
        if !pane_changed
            && !agent_state_changed
            && revision.is_some()
            && self.code_blocks.fetched_revision == revision
        {
            return;
        }
        let now = std::time::Instant::now();
        let settled_turn = agent_state_changed
            && matches!(
                agent_state.0,
                crate::api::schema::AgentStatus::Idle
                    | crate::api::schema::AgentStatus::Done
                    | crate::api::schema::AgentStatus::Blocked
            );
        self.code_blocks.refresh_deadline = Some(if immediate || pane_changed || settled_turn {
            now
        } else {
            now + CODE_BLOCKS_DEBOUNCE
        });
    }

    pub(crate) fn tick_code_blocks(
        &mut self,
        now: std::time::Instant,
        outcome: &mut ClientShellInput,
    ) {
        if self
            .code_blocks
            .copied_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.code_blocks.copied_pill = None;
            self.code_blocks.copied_deadline = None;
            outcome.repaint = true;
        }
        let Some(deadline) = self.code_blocks.refresh_deadline else {
            return;
        };
        if now < deadline || self.code_blocks.in_flight {
            return;
        }
        self.code_blocks.refresh_deadline = None;
        let Some(pane_id) = self.focused_pane_id() else {
            return;
        };
        let Some(agent_state) = self.focused_agent_state(&pane_id) else {
            return;
        };
        if !self.endpoint_is_online(&self.active_endpoint_id)
            || !self.active_endpoint_supports_method("pane.code_blocks")
        {
            return;
        }
        let revision = self.pane_surface.as_ref().and_then(|surface| {
            surface
                .panes
                .iter()
                .find(|pane| pane.pane_id == pane_id)
                .map(|pane| pane.content_revision)
        });
        if self.code_blocks.pane_id.as_deref() == Some(pane_id.as_str())
            && self.code_blocks.fetched_agent_state == Some(agent_state)
            && revision.is_some()
            && self.code_blocks.fetched_revision == revision
        {
            return;
        }
        self.code_blocks.pane_id = Some(pane_id.clone());
        self.code_blocks.in_flight = true;
        if !self.push_endpoint_method_with_kind(
            crate::api::schema::Method::PaneCodeBlocks(crate::api::schema::PaneTarget {
                pane_id: pane_id.clone(),
            }),
            PendingEndpointKind::PaneCodeBlocks {
                pane_id,
                revision,
                agent_state,
            },
            outcome,
        ) {
            self.code_blocks.in_flight = false;
        }
    }

    fn active_endpoint_supports_method(&self, method_name: &str) -> bool {
        self.endpoints
            .iter()
            .find(|endpoint| endpoint.endpoint_id == self.active_endpoint_id)
            .and_then(|endpoint| endpoint.methods.as_ref())
            .is_some_and(|methods| methods.iter().any(|method| method == method_name))
    }

    pub(super) fn complete_code_blocks(
        &mut self,
        pane_id: String,
        revision: Option<u64>,
        agent_state: (crate::api::schema::AgentStatus, u64),
        result: Result<crate::api::schema::ResponseResult, ClientShellEndpointError>,
    ) -> (bool, Vec<ClientShellAction>) {
        if self.code_blocks.pane_id.as_deref() != Some(pane_id.as_str()) {
            return (false, Vec::new());
        }
        self.code_blocks.in_flight = false;
        match result {
            Ok(crate::api::schema::ResponseResult::PaneCodeBlocks {
                pane_id: returned_id,
                blocks,
            }) if returned_id == pane_id => {
                self.code_blocks.fetched_revision = revision;
                self.code_blocks.fetched_agent_state = Some(agent_state);
                let changed = self.code_blocks.blocks.len() != blocks.len()
                    || self
                        .code_blocks
                        .blocks
                        .iter()
                        .zip(blocks.iter())
                        .any(|(cached, next)| cached.text.as_ref() != next.as_str());
                if changed {
                    self.code_blocks.blocks =
                        blocks.into_iter().map(CachedCodeBlock::from_text).collect();
                    self.code_blocks.blocks_generation =
                        self.code_blocks.blocks_generation.saturating_add(1);
                    self.code_blocks.anchor_cache_key = None;
                    self.code_blocks.anchored_cache.clear();
                    self.code_blocks.hovered_button = None;
                }
                (changed, Vec::new())
            }
            _ => (false, Vec::new()),
        }
    }

    pub(super) fn handle_copy_button_click(
        &mut self,
        point: (u16, u16),
        outcome: &mut ClientShellInput,
    ) -> bool {
        if !self.config.mouse_capture
            || self.mode != ClientShellMode::Terminal
            || self.overlay.is_some()
            || self.popup_pending
            || self.hits.popup.is_some()
            || super::contains(self.hits.notification_toast, point)
        {
            return false;
        }
        let Some(hit) = self
            .hits
            .copy_buttons
            .iter()
            .find(|hit| super::contains(hit.rect, point))
            .cloned()
        else {
            return false;
        };
        self.code_blocks.copied_pill = Some((hit.rect, std::sync::Arc::from(hit.text.as_str())));
        self.code_blocks.copied_deadline = Some(std::time::Instant::now() + COPIED_BADGE_DURATION);
        outcome
            .actions
            .push(ClientShellAction::ClipboardWrite(hit.text.into_bytes()));
        outcome.ui_sound = Some(crate::sound::UiSound::Button);
        outcome.repaint = true;
        true
    }

    pub(super) fn update_copy_button_hover(
        &mut self,
        point: (u16, u16),
        outcome: &mut ClientShellInput,
    ) {
        let hovered = if self.config.mouse_capture
            && self.mode == ClientShellMode::Terminal
            && self.overlay.is_none()
            && !self.popup_pending
            && self.hits.popup.is_none()
            && !super::contains(self.hits.notification_toast, point)
        {
            self.hits
                .copy_buttons
                .iter()
                .position(|hit| super::contains(hit.rect, point))
        } else {
            None
        };
        if self.code_blocks.hovered_button != hovered {
            if self.code_blocks.hovered_button.is_none() && hovered.is_some() {
                outcome.prewarm_sound = true;
            }
            self.code_blocks.hovered_button = hovered;
            outcome.repaint = true;
        }
    }

    pub(super) fn code_blocks_blocks_patch(
        &self,
        patch: &crate::protocol::PaneSurfacePatch,
    ) -> bool {
        if self.code_blocks.blocks.is_empty() {
            return false;
        }
        let Some(pane_id) = self.code_blocks.pane_id.as_deref() else {
            return false;
        };
        let Some(hit) = self.hits.panes.iter().find(|hit| hit.pane_id == pane_id) else {
            return false;
        };
        let Some(patched_pane) = patch.panes.iter().find(|pane| pane.pane_id == pane_id) else {
            return false;
        };
        let prev_scroll = hit.scroll.map(|s| s.offset_from_bottom);
        let next_scroll = patched_pane
            .scroll
            .map(|s| usize::try_from(s.offset_from_bottom).unwrap_or(usize::MAX));
        if prev_scroll != next_scroll || patch.rows.len() > 3 {
            return true;
        }
        if self.hits.copy_buttons.is_empty() {
            return false;
        }
        let Some(surface) = self.pane_surface.as_ref() else {
            return true;
        };
        let Some(surface_pane) = surface.panes.iter().find(|pane| pane.pane_id == pane_id) else {
            return true;
        };
        let y_origin = hit.inner_rect.y.saturating_sub(surface_pane.inner_rect.y);
        patch.rows.iter().any(|row| {
            let screen_y = row.y.saturating_add(y_origin);
            self.hits
                .copy_buttons
                .iter()
                .any(|button| button.pane_id == pane_id && button.rect.y == screen_y)
        })
    }

    pub(super) fn prepare_code_block_anchors(&mut self, pane_surface_origin: (u16, u16)) {
        if !self.config.mouse_capture
            || self.mode != ClientShellMode::Terminal
            || self.overlay.is_some()
            || self.code_blocks.blocks.is_empty()
        {
            return;
        }
        let Some(pane_id) = self.code_blocks.pane_id.clone() else {
            return;
        };
        if self.focused_pane_id().as_deref() != Some(pane_id.as_str()) {
            return;
        }
        let Some(surface) = self.pane_surface.as_ref() else {
            return;
        };
        let Some(pane) = surface.panes.iter().find(|pane| pane.pane_id == pane_id) else {
            return;
        };
        let inner_rect = Rect::new(
            pane_surface_origin.0.saturating_add(pane.inner_rect.x),
            pane_surface_origin.1.saturating_add(pane.inner_rect.y),
            pane.inner_rect.width,
            pane.inner_rect.height,
        );
        let key = AnchorCacheKey {
            pane_id: pane_id.clone(),
            surface_revision: surface.surface_revision,
            inner_rect,
            scroll_offset: pane
                .scroll
                .map(|s| usize::try_from(s.offset_from_bottom).unwrap_or(usize::MAX)),
            blocks_generation: self.code_blocks.blocks_generation,
        };
        if self.code_blocks.anchor_cache_key.as_ref() == Some(&key) {
            return;
        }
        if inner_rect.width < COPY_PILL_WIDTH + 4 || inner_rect.height < 2 {
            self.code_blocks.anchored_cache.clear();
            self.code_blocks.anchor_cache_key = Some(key);
            return;
        }
        let anchored = if self.fill_visible_pane_rows(&pane_id) {
            anchor_visible_code_blocks(
                &self.code_blocks.visible_rows_scratch,
                &self.code_blocks.blocks,
                inner_rect.width,
            )
        } else {
            Vec::new()
        };
        self.code_blocks.anchored_cache = anchored;
        self.code_blocks.anchor_cache_key = Some(key);
    }

    pub(super) fn reconcile_code_blocks_in_patch(
        &mut self,
        area: Rect,
        composed_rows: &mut Vec<crate::protocol::PaneSurfacePatchRow>,
    ) {
        let Some(pane_id) = self.code_blocks.pane_id.clone() else {
            return;
        };
        if !self.config.mouse_capture
            || self.mode != ClientShellMode::Terminal
            || self.overlay.is_some()
            || self.focused_pane_id().as_deref() != Some(pane_id.as_str())
        {
            return;
        }
        let Some(hit) = self
            .hits
            .panes
            .iter()
            .find(|hit| hit.pane_id == pane_id)
            .cloned()
        else {
            return;
        };
        let mut dirty_ys: Vec<u16> = self
            .hits
            .copy_buttons
            .iter()
            .filter(|button| button.pane_id == pane_id)
            .map(|button| button.rect.y)
            .collect();

        self.prepare_code_block_anchors((area.x, area.y));

        let palette = &self.config.palette;
        let mut next_buttons = Vec::with_capacity(self.code_blocks.anchored_cache.len());
        let mut pill_overlays: Vec<(u16, u16, &'static str, u32, u32)> = Vec::new();
        for (idx, button) in self.code_blocks.anchored_cache.iter().enumerate() {
            let screen_x = hit.inner_rect.x.saturating_add(button.pill_col);
            let screen_y = hit.inner_rect.y.saturating_add(button.pill_row);
            if screen_y >= hit.inner_rect.bottom()
                || screen_x.saturating_add(COPY_PILL_WIDTH) > hit.inner_rect.right()
            {
                continue;
            }
            let rect = Rect::new(screen_x, screen_y, COPY_PILL_WIDTH, 1);
            let is_copied =
                self.code_blocks
                    .copied_pill
                    .as_ref()
                    .is_some_and(|(copied_rect, copied_text)| {
                        *copied_rect == rect && copied_text == &button.text
                    });
            let is_hovered = self.code_blocks.hovered_button == Some(idx);
            let (label, fg, bg) = if is_copied {
                (COPIED_PILL_LABEL, palette.green, palette.surface0)
            } else if is_hovered {
                (COPY_PILL_LABEL, palette.text, palette.surface1)
            } else {
                (COPY_PILL_LABEL, palette.overlay0, palette.surface0)
            };
            dirty_ys.push(screen_y);
            pill_overlays.push((
                screen_y,
                button.pill_col,
                label,
                crate::protocol::color_to_u32(fg),
                crate::protocol::color_to_u32(bg),
            ));
            next_buttons.push(CopyButtonHit {
                pane_id: pane_id.clone(),
                rect,
                text: button.text.to_string(),
            });
        }
        self.hits.copy_buttons = next_buttons;
        if dirty_ys.is_empty() {
            return;
        }
        dirty_ys.sort_unstable();
        dirty_ys.dedup();

        let Some(surface) = self.pane_surface.as_ref() else {
            return;
        };
        let Some(surface_pane) = surface.panes.iter().find(|pane| pane.pane_id == pane_id) else {
            return;
        };
        let frame_w = usize::from(surface.frame.width);
        let pane_w = usize::from(surface_pane.inner_rect.width);
        let pane_x = usize::from(surface_pane.inner_rect.x);
        if frame_w == 0 || pane_w == 0 {
            return;
        }

        composed_rows.retain(|row| {
            !(dirty_ys.binary_search(&row.y).is_ok()
                && row.x < hit.inner_rect.right()
                && row
                    .x
                    .saturating_add(row.cells.len().min(u16::MAX as usize) as u16)
                    > hit.inner_rect.x)
        });
        for &screen_y in &dirty_ys {
            let Some(vrow) = screen_y.checked_sub(hit.inner_rect.y) else {
                continue;
            };
            if vrow >= surface_pane.inner_rect.height {
                continue;
            }
            let src_y = usize::from(surface_pane.inner_rect.y.saturating_add(vrow));
            let start = src_y.saturating_mul(frame_w).saturating_add(pane_x);
            let end = start.saturating_add(pane_w);
            let Some(src_slice) = surface.frame.cells.get(start..end) else {
                continue;
            };
            let mut cells = src_slice.to_vec();
            for &(pill_y, pill_col, label, fg_u32, bg_u32) in &pill_overlays {
                if pill_y != screen_y {
                    continue;
                }
                for (offset, ch) in label.chars().enumerate() {
                    if let Some(cell) = cells.get_mut(usize::from(pill_col).saturating_add(offset))
                    {
                        cell.symbol.clear();
                        cell.symbol.push(ch);
                        cell.fg = fg_u32;
                        cell.bg = bg_u32;
                        cell.modifier = 0;
                        cell.skip = false;
                        cell.hyperlink = None;
                    }
                }
            }
            composed_rows.push(crate::protocol::PaneSurfacePatchRow {
                x: hit.inner_rect.x,
                y: screen_y,
                cells,
            });
        }
    }

    fn fill_visible_pane_rows(&mut self, pane_id: &str) -> bool {
        let Some(surface) = self.pane_surface.as_ref() else {
            return false;
        };
        let Some(pane) = surface.panes.iter().find(|pane| pane.pane_id == pane_id) else {
            return false;
        };
        let width = usize::from(pane.inner_rect.width);
        let height = usize::from(pane.inner_rect.height);
        let frame_width = usize::from(surface.frame.width);
        if width == 0 || height == 0 || frame_width == 0 {
            return false;
        }
        let rows = &mut self.code_blocks.visible_rows_scratch;
        if rows.len() < height {
            rows.resize_with(height, || String::with_capacity(width));
        } else {
            rows.truncate(height);
        }
        for (vrow, line) in rows.iter_mut().enumerate() {
            line.clear();
            let y = usize::from(pane.inner_rect.y).saturating_add(vrow);
            let row_offset = y.saturating_mul(frame_width);
            let start_col = usize::from(pane.inner_rect.x);
            for col in 0..width {
                let idx = row_offset.saturating_add(start_col).saturating_add(col);
                let Some(cell) = surface.frame.cells.get(idx) else {
                    break;
                };
                if cell.skip {
                    continue;
                }
                if cell.symbol.is_empty() {
                    line.push(' ');
                } else {
                    line.push_str(&cell.symbol);
                }
            }
        }
        true
    }

    pub(super) fn render_code_block_copy_buttons(
        &self,
        frame: &mut FrameData,
        occlusion: &mut crate::kitty_graphics::surface::Occlusion,
    ) -> Vec<CopyButtonHit> {
        let mut buttons = Vec::new();
        if !self.config.mouse_capture
            || self.mode != ClientShellMode::Terminal
            || self.overlay.is_some()
            || self.code_blocks.blocks.is_empty()
            || self.code_blocks.anchored_cache.is_empty()
        {
            return buttons;
        }
        let Some(pane_id) = self.code_blocks.pane_id.as_ref() else {
            return buttons;
        };
        if self.focused_pane_id().as_deref() != Some(pane_id.as_str()) {
            return buttons;
        }
        let Some(hit) = self.hits.panes.iter().find(|hit| &hit.pane_id == pane_id) else {
            return buttons;
        };

        let palette = &self.config.palette;
        let frame_w = usize::from(frame.width);
        let frame_h = usize::from(frame.height);

        for (idx, button) in self.code_blocks.anchored_cache.iter().enumerate() {
            let screen_x = hit.inner_rect.x.saturating_add(button.pill_col);
            let screen_y = hit.inner_rect.y.saturating_add(button.pill_row);
            if usize::from(screen_y) >= frame_h
                || usize::from(screen_x.saturating_add(COPY_PILL_WIDTH)) > frame_w
            {
                continue;
            }
            let rect = Rect::new(screen_x, screen_y, COPY_PILL_WIDTH, 1);
            occlusion.cover(rect);

            let is_copied =
                self.code_blocks
                    .copied_pill
                    .as_ref()
                    .is_some_and(|(copied_rect, copied_text)| {
                        *copied_rect == rect && copied_text == &button.text
                    });
            let is_hovered = self.code_blocks.hovered_button == Some(idx);
            let (label, fg, bg) = if is_copied {
                (COPIED_PILL_LABEL, palette.green, palette.surface0)
            } else if is_hovered {
                (COPY_PILL_LABEL, palette.text, palette.surface1)
            } else {
                (COPY_PILL_LABEL, palette.overlay0, palette.surface0)
            };
            let fg_u32 = crate::protocol::color_to_u32(fg);
            let bg_u32 = crate::protocol::color_to_u32(bg);
            let row_offset = usize::from(screen_y).saturating_mul(frame_w);
            for (offset, ch) in label.chars().enumerate() {
                let cell_idx = row_offset
                    .saturating_add(usize::from(screen_x))
                    .saturating_add(offset);
                if let Some(cell) = frame.cells.get_mut(cell_idx) {
                    cell.symbol.clear();
                    cell.symbol.push(ch);
                    cell.fg = fg_u32;
                    cell.bg = bg_u32;
                    cell.modifier = 0;
                    cell.skip = false;
                    cell.hyperlink = None;
                }
            }
            buttons.push(CopyButtonHit {
                pane_id: pane_id.clone(),
                rect,
                text: button.text.to_string(),
            });
        }
        buttons
    }
}

struct VisibleRowInfo<'a> {
    trimmed: &'a str,
    start_col: u16,
    end_col: u16,
}

fn parse_visible_row(raw: &str) -> VisibleRowInfo<'_> {
    let trimmed_right = raw.trim_end_matches([' ', '\r']);
    if trimmed_right.is_empty() {
        return VisibleRowInfo {
            trimmed: "",
            start_col: 0,
            end_col: 0,
        };
    }
    let lead = trimmed_right.bytes().take_while(|&b| b == b' ').count();
    let after_lead = &trimmed_right[lead..];
    let mut start_col = u16::try_from(lead).unwrap_or(u16::MAX);
    let mut content = after_lead;
    if let Some(first) = after_lead.chars().next() {
        if matches!(first, '│' | '┃' | '▎' | '▏' | '║') {
            let rest = &after_lead[first.len_utf8()..];
            let rest = rest
                .chars()
                .next_back()
                .filter(|&ch| matches!(ch, '│' | '┃' | '▎' | '▏' | '║'))
                .map_or(rest, |bar| {
                    &rest[..rest.len().saturating_sub(bar.len_utf8())]
                });
            let rest_trimmed_right = rest.trim_end_matches(' ');
            let inner_lead = rest_trimmed_right
                .bytes()
                .take_while(|&b| b == b' ')
                .count();
            start_col = start_col
                .saturating_add(1)
                .saturating_add(u16::try_from(inner_lead).unwrap_or(0));
            content = &rest_trimmed_right[inner_lead..];
        }
    }
    let end_col = start_col.saturating_add(u16::try_from(content.width()).unwrap_or(u16::MAX));
    VisibleRowInfo {
        trimmed: content,
        start_col,
        end_col,
    }
}

fn line_matches_prefix(row_text: &str, block_line: &str) -> bool {
    if row_text.is_empty() || block_line.is_empty() {
        return false;
    }
    if row_text == block_line {
        return true;
    }
    row_text.len() >= 12 && block_line.starts_with(row_text)
}

fn row_is_blank_in_range(raw: &str, col_start: u16, width: u16) -> bool {
    let mut col = 0u16;
    let col_end = col_start.saturating_add(width);
    for ch in raw.chars() {
        let ch_width =
            u16::try_from(unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)).unwrap_or(0);
        if col >= col_end {
            break;
        }
        if col.saturating_add(ch_width) > col_start && !ch.is_whitespace() {
            return false;
        }
        col = col.saturating_add(ch_width);
    }
    true
}

fn anchor_visible_code_blocks(
    raw_rows: &[String],
    blocks: &[CachedCodeBlock],
    pane_width: u16,
) -> Vec<AnchoredBlock> {
    if raw_rows.is_empty() || blocks.is_empty() || pane_width < COPY_PILL_WIDTH + 4 {
        return Vec::new();
    }
    let parsed: Vec<VisibleRowInfo<'_>> = raw_rows.iter().map(|r| parse_visible_row(r)).collect();
    let mut used_rows = vec![false; raw_rows.len()];
    let mut claimed_pill_rows = vec![false; raw_rows.len()];
    let mut anchored = Vec::new();

    for block in blocks.iter().rev() {
        let non_empty = &block.non_empty_lines;
        let Some(first_line) = non_empty.first().map(String::as_str) else {
            continue;
        };
        let second_line = non_empty.get(1).map(String::as_str);

        let mut matched_row: Option<usize> = None;
        for row_idx in (0..parsed.len()).rev() {
            if used_rows[row_idx] {
                continue;
            }
            let row = &parsed[row_idx];
            if row.start_col < 2 || !line_matches_prefix(row.trimmed, first_line) {
                continue;
            }
            if row.trimmed.len() < first_line.len() {
                let remainder = first_line[row.trimmed.len()..].trim_start();
                if !remainder.is_empty() {
                    let next_ok = parsed.get(row_idx + 1).is_some_and(|next| {
                        next.start_col >= 2
                            && !next.trimmed.is_empty()
                            && (remainder.starts_with(next.trimmed)
                                || next
                                    .trimmed
                                    .starts_with(remainder.split_whitespace().next().unwrap_or("")))
                    });
                    if !next_ok {
                        continue;
                    }
                }
            } else if let Some(second) = second_line {
                let next_ok = parsed
                    .iter()
                    .skip(row_idx + 1)
                    .take(3)
                    .find(|next| !next.trimmed.is_empty())
                    .is_some_and(|next| {
                        next.start_col >= 2 && line_matches_prefix(next.trimmed, second)
                    });
                if !next_ok {
                    continue;
                }
            }
            matched_row = Some(row_idx);
            break;
        }

        if matched_row.is_none()
            && non_empty.len() >= 2
            && !used_rows[0]
            && parsed[0].start_col >= 2
        {
            for idx in 1..non_empty.len() {
                if line_matches_prefix(parsed[0].trimmed, non_empty[idx].as_str()) {
                    let confirms_next = non_empty.get(idx + 1).is_none_or(|next_line| {
                        parsed
                            .iter()
                            .skip(1)
                            .take(3)
                            .find(|r| !r.trimmed.is_empty())
                            .is_some_and(|r| {
                                r.start_col >= 2
                                    && line_matches_prefix(r.trimmed, next_line.as_str())
                            })
                    });
                    if confirms_next {
                        matched_row = Some(0);
                        break;
                    }
                }
            }
        }

        let Some(anchor_row) = matched_row else {
            continue;
        };
        let block_start_col = parsed[anchor_row].start_col;
        let mut block_end_row = anchor_row;
        let mut block_max_end = parsed[anchor_row].end_col;
        let mut cursor = anchor_row + 1;
        while cursor < parsed.len() && cursor < anchor_row + 16 {
            let row = &parsed[cursor];
            if row.trimmed.is_empty() || row.start_col < block_start_col {
                break;
            }
            block_end_row = cursor;
            block_max_end = block_max_end.max(row.end_col);
            cursor += 1;
        }

        let desired_right = block_max_end
            .max(block_start_col.saturating_add(24))
            .min(pane_width.saturating_sub(1));
        let preferred_col = desired_right
            .saturating_sub(COPY_PILL_WIDTH)
            .max(block_start_col)
            .min(pane_width.saturating_sub(COPY_PILL_WIDTH));

        let placement = if anchor_row > 0
            && !claimed_pill_rows[anchor_row - 1]
            && row_is_blank_in_range(&raw_rows[anchor_row - 1], preferred_col, COPY_PILL_WIDTH)
        {
            Some((anchor_row - 1, preferred_col))
        } else if !claimed_pill_rows[anchor_row] {
            let right_col = pane_width.saturating_sub(COPY_PILL_WIDTH + 1);
            let min_safe = parsed[anchor_row].end_col.saturating_add(2);
            if right_col >= min_safe
                && row_is_blank_in_range(&raw_rows[anchor_row], right_col, COPY_PILL_WIDTH)
            {
                Some((anchor_row, right_col))
            } else {
                None
            }
        } else {
            None
        };

        if let Some((pill_row, pill_col)) = placement {
            for slot in used_rows
                .iter_mut()
                .take(block_end_row + 1)
                .skip(anchor_row)
            {
                *slot = true;
            }
            claimed_pill_rows[pill_row] = true;
            anchored.push(AnchoredBlock {
                pill_col,
                pill_row: pill_row as u16,
                text: std::sync::Arc::clone(&block.text),
            });
        }
    }

    anchored.sort_by_key(|item| (item.pill_row, item.pill_col));
    anchored
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_copy_pill_on_blank_row_above_wrapped_claude_and_agy_commands() {
        let rows = vec![
            "  Run this locally on the Mac:                              ".to_owned(),
            "                                                            ".to_owned(),
            "  security add-generic-password -U -a \"$USER\" -s            ".to_owned(),
            "  codex-tfy-api-key -w \"$(jq -r                             ".to_owned(),
            "  '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json | ".to_owned(),
            "  sed 's/^x-tfy-api-key: //')\"                              ".to_owned(),
            "                                                            ".to_owned(),
            "  Secrets I exposed in this session                         ".to_owned(),
        ];
        let raw_block = "security add-generic-password -U -a \"$USER\" -s codex-tfy-api-key -w \"$(jq -r '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json | sed 's/^x-tfy-api-key: //')\"".to_owned();
        let cached = [CachedCodeBlock::from_text(raw_block.clone())];
        let anchored = anchor_visible_code_blocks(&rows, &cached, 60);
        assert_eq!(anchored.len(), 1);
        assert_eq!(anchored[0].pill_row, 1);
        assert_eq!(anchored[0].text.as_ref(), raw_block);
        assert!(row_is_blank_in_range(
            &rows[1],
            anchored[0].pill_col,
            COPY_PILL_WIDTH
        ));
    }

    #[test]
    fn never_anchors_on_prose_and_falls_back_to_right_whitespace_at_row_zero() {
        let rows = vec![
            "    sudo apt update                                         ".to_owned(),
            "    sudo apt install -y git                                 ".to_owned(),
            "                                                            ".to_owned(),
            "  Run sudo apt update in your terminal                      ".to_owned(),
        ];
        let blocks = vec![CachedCodeBlock::from_text(
            "sudo apt update\nsudo apt install -y git".to_owned(),
        )];
        let anchored = anchor_visible_code_blocks(&rows, &blocks, 60);
        assert_eq!(anchored.len(), 1);
        assert_eq!(anchored[0].pill_row, 0);
        assert!(anchored[0].pill_col >= 21);
    }
}
