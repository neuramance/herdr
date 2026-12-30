use super::*;
use crate::selection::smart::{
    resolve_logical_line_window, CopyNormalizationMode, LogicalLineSpan,
};

const LINE_SELECTION_WINDOW_RADIUS: u32 = 24;
const PANE_CLIPBOARD_SUPPRESS_DURATION: std::time::Duration = std::time::Duration::from_millis(300);

#[derive(Debug)]
struct CachedLineWindow {
    win_start: u32,
    win_end: u32,
    spans: Vec<LogicalLineSpan>,
}

impl CachedLineWindow {
    fn contains_row(&self, row: u32) -> bool {
        row >= self.win_start && row <= self.win_end
    }

    fn span_for_row(&self, row: u32) -> Option<&LogicalLineSpan> {
        self.spans
            .iter()
            .find(|span| row >= span.start_row && row <= span.end_row)
    }
}

#[derive(Debug)]
pub(super) struct ClientLineSelection {
    pub(super) pane_id: String,
    pub(super) focus_confirmed: bool,
    anchor_row: u32,
    anchor_span: Option<LogicalLineSpan>,
    cursor_row: u32,
    pane_width: u16,
    max_row: u32,
    cached_window: Option<CachedLineWindow>,
    pending_window: Option<(u32, u32)>,
    visible_snapshot: Option<(u32, Vec<String>)>,
    pub(super) dragged: bool,
    pub(super) released: bool,
    suppress_pane_clipboard: bool,
}

impl ClientShellState {
    pub(super) fn visible_pane_rows(&self, pane_id: &str) -> Option<(u32, Vec<String>)> {
        let surface = self.pane_surface.as_ref()?;
        let pane = surface.panes.iter().find(|pane| pane.pane_id == pane_id)?;
        let width = usize::from(pane.inner_rect.width);
        let height = usize::from(pane.inner_rect.height);
        let frame_width = usize::from(surface.frame.width);
        if width == 0 || height == 0 || frame_width == 0 {
            return None;
        }
        let metrics = pane.scroll.map(|scroll| crate::pane::ScrollMetrics {
            offset_from_bottom: usize::try_from(scroll.offset_from_bottom).unwrap_or(usize::MAX),
            max_offset_from_bottom: usize::try_from(scroll.max_offset_from_bottom)
                .unwrap_or(usize::MAX),
            viewport_rows: usize::try_from(scroll.viewport_rows).unwrap_or(usize::MAX),
        });
        let vis_start = crate::selection::absolute_row_for_viewport(0, metrics);
        let mut rows = Vec::with_capacity(height);
        for vrow in 0..height {
            let y = usize::from(pane.inner_rect.y).saturating_add(vrow);
            let row_offset = y.saturating_mul(frame_width);
            let start_col = usize::from(pane.inner_rect.x);
            let mut line = String::with_capacity(width);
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
            rows.push(line);
        }
        Some((vis_start, rows))
    }

    pub(super) fn anchor_prefix_is_blank_or_gutter(
        &self,
        pane_id: &str,
        row: u32,
        col: u16,
    ) -> bool {
        if col == 0 {
            return false;
        }
        let Some(surface) = self.pane_surface.as_ref() else {
            return false;
        };
        let Some(pane) = surface.panes.iter().find(|pane| pane.pane_id == pane_id) else {
            return false;
        };
        let metrics = pane.scroll.map(|scroll| crate::pane::ScrollMetrics {
            offset_from_bottom: usize::try_from(scroll.offset_from_bottom).unwrap_or(usize::MAX),
            max_offset_from_bottom: usize::try_from(scroll.max_offset_from_bottom)
                .unwrap_or(usize::MAX),
            viewport_rows: usize::try_from(scroll.viewport_rows).unwrap_or(usize::MAX),
        });
        let vis_start = crate::selection::absolute_row_for_viewport(0, metrics);
        if row < vis_start {
            return false;
        }
        let vrow = (row - vis_start) as usize;
        if vrow >= usize::from(pane.inner_rect.height) {
            return false;
        }
        let frame_width = usize::from(surface.frame.width);
        let y = usize::from(pane.inner_rect.y).saturating_add(vrow);
        let row_offset = y.saturating_mul(frame_width);
        let start_x = usize::from(pane.inner_rect.x);
        let check_cols = usize::from(col.min(pane.inner_rect.width));
        let mut bar_count = 0usize;
        for c in 0..check_cols {
            let Some(cell) = surface
                .frame
                .cells
                .get(row_offset.saturating_add(start_x).saturating_add(c))
            else {
                return false;
            };
            if cell.skip || cell.symbol.is_empty() || cell.symbol == " " {
                continue;
            }
            let mut chars = cell.symbol.chars();
            let is_single_bar = chars.next().is_some_and(|ch| {
                matches!(ch, '│' | '┃' | '▎' | '▏' | '║' | '┆' | '┇' | '┊' | '┋')
            }) && chars.next().is_none();
            if is_single_bar && bar_count == 0 {
                bar_count += 1;
                continue;
            }
            return false;
        }
        true
    }

    pub(super) fn request_line_selection(
        &mut self,
        hit: &PaneHit,
        viewport_row: u16,
        suppress_pane_clipboard: bool,
        outcome: &mut ClientShellInput,
    ) {
        let row = crate::selection::absolute_row_for_viewport(viewport_row, hit.scroll);
        let max_row = hit.scroll.map_or_else(
            || u32::from(hit.inner_rect.height.saturating_sub(1)),
            |metrics| {
                metrics
                    .max_offset_from_bottom
                    .saturating_add(metrics.viewport_rows)
                    .saturating_sub(1)
                    .min(u32::MAX as usize) as u32
            },
        );
        self.line_selection_generation = self.line_selection_generation.saturating_add(1);
        if suppress_pane_clipboard {
            self.suppress_pane_clipboard_until =
                Some(std::time::Instant::now() + PANE_CLIPBOARD_SUPPRESS_DURATION);
        }
        let visible_snapshot = self.visible_pane_rows(&hit.pane_id);
        self.line_selection_gesture = Some(ClientLineSelection {
            pane_id: hit.pane_id.clone(),
            focus_confirmed: self
                .snapshot
                .as_deref()
                .and_then(|snapshot| snapshot.focused_pane_id.as_deref())
                == Some(hit.pane_id.as_str()),
            anchor_row: row,
            anchor_span: None,
            cursor_row: row,
            pane_width: hit.inner_rect.width,
            max_row,
            cached_window: None,
            pending_window: None,
            visible_snapshot,
            dragged: false,
            released: false,
            suppress_pane_clipboard,
        });
        self.request_line_selection_window(row, outcome);
    }

    fn cancel_line_selection(&mut self) {
        self.line_selection_gesture = None;
        self.selection = None;
        self.stop_selection_autoscroll();
    }

    fn request_line_selection_window(&mut self, center_row: u32, outcome: &mut ClientShellInput) {
        let Some(gesture) = self.line_selection_gesture.as_mut() else {
            return;
        };
        if gesture.pending_window.is_some() {
            return;
        }
        let win_start = center_row.saturating_sub(LINE_SELECTION_WINDOW_RADIUS);
        let win_end = center_row
            .saturating_add(LINE_SELECTION_WINDOW_RADIUS)
            .min(gesture.max_row.max(center_row));
        gesture.pending_window = Some((win_start, win_end));
        let pane_id = gesture.pane_id.clone();
        let end_col = gesture.pane_width.saturating_sub(1);
        let params = crate::api::schema::PaneSelectionReadParams {
            pane_id: pane_id.clone(),
            anchor: crate::api::schema::PaneTextPoint {
                row: win_start,
                col: 0,
            },
            cursor: crate::api::schema::PaneTextPoint {
                row: win_end,
                col: end_col,
            },
            content_revision: None,
        };
        if !self.push_endpoint_method_with_kind(
            crate::api::schema::Method::PaneSelectionRead(params),
            PendingEndpointKind::LineSelection {
                pane_id,
                win_start,
                win_end,
                generation: self.line_selection_generation,
            },
            outcome,
        ) {
            self.cancel_line_selection();
        }
    }

    pub(super) fn drag_line_selection(&mut self, cursor_row: u32, outcome: &mut ClientShellInput) {
        let Some(gesture) = self.line_selection_gesture.as_mut() else {
            return;
        };
        if gesture.released || gesture.cursor_row == cursor_row {
            return;
        }
        gesture.cursor_row = cursor_row;
        gesture.dragged = true;
        self.update_line_selection(outcome);
    }

    pub(super) fn finish_line_selection(&mut self, outcome: &mut ClientShellInput) {
        self.stop_selection_autoscroll();
        if let Some(gesture) = self.line_selection_gesture.as_mut() {
            gesture.released = true;
        }
        self.update_line_selection(outcome);
    }

    fn update_line_selection(&mut self, outcome: &mut ClientShellInput) {
        let Some(gesture) = self.line_selection_gesture.as_ref() else {
            return;
        };
        let Some(anchor_span) = gesture.anchor_span.as_ref() else {
            return;
        };
        let end_col_fallback = gesture.pane_width.saturating_sub(1);
        let cursor_bounds = if let Some(window) = gesture
            .cached_window
            .as_ref()
            .filter(|window| window.contains_row(gesture.cursor_row))
        {
            window
                .span_for_row(gesture.cursor_row)
                .map(|span| {
                    (
                        (span.start_row, span.start_col),
                        (span.end_row, span.end_col),
                    )
                })
                .unwrap_or((
                    (gesture.cursor_row, 0),
                    (gesture.cursor_row, end_col_fallback),
                ))
        } else {
            self.request_line_selection_window(gesture.cursor_row, outcome);
            return;
        };

        let anchor_start = (anchor_span.start_row, anchor_span.start_col);
        let anchor_end = (anchor_span.end_row, anchor_span.end_col);
        let start = anchor_start.min(cursor_bounds.0);
        let end = anchor_end.max(cursor_bounds.1);
        self.selection = Some(crate::selection::Selection::absolute_range(
            gesture.pane_id.clone(),
            start,
            end,
        ));

        if gesture.released {
            let dragged = gesture.dragged;
            let suppress = gesture.suppress_pane_clipboard;
            let direct_text = (!dragged && start == anchor_start && end == anchor_end)
                .then(|| anchor_span.text.clone())
                .filter(|text| !text.is_empty());
            if let Some(selection) = self.selection.as_mut() {
                selection.finish();
            }
            self.line_selection_gesture = None;
            if suppress {
                self.suppress_pane_clipboard_until =
                    Some(std::time::Instant::now() + PANE_CLIPBOARD_SUPPRESS_DURATION);
            }
            if self.config.copy_on_select {
                if let Some(text) = direct_text {
                    outcome
                        .actions
                        .push(ClientShellAction::ClipboardWrite(text.into_bytes()));
                } else {
                    self.request_selection_copy_with_mode(
                        outcome,
                        true,
                        CopyNormalizationMode::TripleClick,
                    );
                }
                if dragged {
                    self.selection = None;
                } else {
                    self.selection_highlight_clear_deadline =
                        Some(std::time::Instant::now() + std::time::Duration::from_millis(500));
                }
            }
        }
        outcome.repaint = true;
    }

    pub(super) fn complete_line_selection_window(
        &mut self,
        pane_id: String,
        win_start: u32,
        win_end: u32,
        generation: u64,
        result: Result<crate::api::schema::ResponseResult, ClientShellEndpointError>,
    ) -> (bool, Vec<ClientShellAction>) {
        if self.line_selection_generation != generation
            || self.line_selection_gesture.as_ref().is_none_or(|gesture| {
                gesture.pane_id != pane_id || gesture.pending_window != Some((win_start, win_end))
            })
        {
            return (false, Vec::new());
        }
        if self
            .snapshot
            .as_deref()
            .is_none_or(|snapshot| !snapshot.panes.iter().any(|pane| pane.pane_id == pane_id))
        {
            self.cancel_line_selection();
            return (true, Vec::new());
        }
        let text = match result {
            Ok(crate::api::schema::ResponseResult::PaneSelection {
                pane_id: returned_pane_id,
                text,
            }) if returned_pane_id == pane_id => text,
            other => {
                if matches!(other, Ok(value) if !matches!(value, crate::api::schema::ResponseResult::PaneSelection { .. }))
                {
                    self.set_endpoint_error(
                        "endpoint returned an unexpected line-selection result",
                    );
                }
                self.cancel_line_selection();
                return (true, Vec::new());
            }
        };
        let Some(gesture) = self.line_selection_gesture.as_mut() else {
            return (false, Vec::new());
        };
        gesture.pending_window = None;
        let visible_ref = gesture
            .visible_snapshot
            .as_ref()
            .map(|(start, rows)| (*start, rows.as_slice()));
        let spans = resolve_logical_line_window(win_start, &text, visible_ref, gesture.pane_width);
        let window = CachedLineWindow {
            win_start,
            win_end,
            spans,
        };
        if gesture.anchor_span.is_none() {
            let anchor_span = window.span_for_row(gesture.anchor_row).cloned();
            match anchor_span {
                Some(span) if !span.text.is_empty() => {
                    gesture.anchor_span = Some(span);
                }
                _ => {
                    self.cancel_line_selection();
                    return (true, Vec::new());
                }
            }
        }
        gesture.cached_window = Some(window);
        let mut outcome = ClientShellInput::default();
        self.update_line_selection(&mut outcome);
        (outcome.repaint, outcome.actions)
    }
}
