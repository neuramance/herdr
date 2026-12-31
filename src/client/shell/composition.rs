use super::*;

fn covered_pane_surface_rect(chrome_area: Rect, surface: &FrameData, area: Rect) -> Rect {
    let copy_width = surface.width.min(area.width);
    let copy_height = surface.height.min(area.height);
    let pane_x0 = area.x.min(chrome_area.width);
    let pane_x1 = area.x.saturating_add(copy_width).min(chrome_area.width);
    let pane_y0 = area.y.min(chrome_area.height);
    let pane_y1 = area.y.saturating_add(copy_height).min(chrome_area.height);
    let width = pane_x1.saturating_sub(pane_x0);
    let height = pane_y1.saturating_sub(pane_y0);
    if width == 0 || height == 0 {
        return Rect::default();
    }
    let needed_cells = usize::from(height - 1)
        .saturating_mul(usize::from(surface.width))
        .saturating_add(usize::from(width));
    if surface.cells.len() < needed_cells {
        Rect::default()
    } else {
        Rect::new(pane_x0, pane_y0, width, height)
    }
}

fn reset_buffer_outside_rect(buffer: &mut Buffer, skip: Rect) {
    let width = usize::from(buffer.area.width);
    let height = usize::from(buffer.area.height);
    if width == 0 || height == 0 {
        return;
    }
    let skip_x0 = usize::from(skip.x).min(width);
    let skip_x1 = usize::from(skip.x.saturating_add(skip.width)).min(width);
    let skip_y0 = usize::from(skip.y).min(height);
    let skip_y1 = usize::from(skip.y.saturating_add(skip.height)).min(height);
    for y in 0..height {
        let row_start = y * width;
        if y < skip_y0 || y >= skip_y1 || skip_x0 >= skip_x1 {
            for cell in &mut buffer.content[row_start..row_start + width] {
                cell.reset();
            }
        } else {
            for cell in &mut buffer.content[row_start..row_start + skip_x0] {
                cell.reset();
            }
            for cell in &mut buffer.content[row_start + skip_x1..row_start + width] {
                cell.reset();
            }
        }
    }
}

fn compose_frame_with_pane_surface(chrome: &Buffer, surface: &FrameData, area: Rect) -> FrameData {
    let width = chrome.area.width;
    let height = chrome.area.height;
    let width_usize = usize::from(width);
    let height_usize = usize::from(height);
    let copy_width = surface.width.min(area.width);
    let copy_height = surface.height.min(area.height);
    let pane_x0 = usize::from(area.x).min(width_usize);
    let pane_x1 = usize::from(area.x.saturating_add(copy_width)).min(width_usize);
    let pane_y0 = usize::from(area.y).min(height_usize);
    let pane_y1 = usize::from(area.y.saturating_add(copy_height)).min(height_usize);
    let src_width = usize::from(surface.width);
    let hyperlink_count = surface.hyperlinks.len();

    let mut cells = Vec::with_capacity(width_usize * height_usize);
    for y in 0..height_usize {
        let row_start = y * width_usize;
        if y >= pane_y0 && y < pane_y1 && pane_x0 < pane_x1 {
            for cell in &chrome.content[row_start..row_start + pane_x0] {
                cells.push(crate::protocol::CellData::from_ratatui_cell(cell));
            }
            let src_y = y - pane_y0;
            let src_row_start = src_y * src_width;
            let span_len = pane_x1 - pane_x0;
            if let Some(src_slice) = surface.cells.get(src_row_start..src_row_start + span_len) {
                let dst_start = cells.len();
                cells.extend_from_slice(src_slice);
                if hyperlink_count == 0 {
                    for cell in &mut cells[dst_start..] {
                        cell.hyperlink = None;
                    }
                } else {
                    for cell in &mut cells[dst_start..] {
                        cell.hyperlink = cell
                            .hyperlink
                            .filter(|&index| (index as usize) < hyperlink_count);
                    }
                }
            } else {
                for cell in &chrome.content[row_start + pane_x0..row_start + pane_x1] {
                    cells.push(crate::protocol::CellData::from_ratatui_cell(cell));
                }
            }
            for cell in &chrome.content[row_start + pane_x1..row_start + width_usize] {
                cells.push(crate::protocol::CellData::from_ratatui_cell(cell));
            }
        } else {
            for cell in &chrome.content[row_start..row_start + width_usize] {
                cells.push(crate::protocol::CellData::from_ratatui_cell(cell));
            }
        }
    }

    let cursor = surface.cursor.as_ref().and_then(|cursor| {
        (cursor.x < copy_width && cursor.y < copy_height).then(|| crate::protocol::CursorState {
            x: area.x + cursor.x,
            y: area.y + cursor.y,
            visible: cursor.visible,
            shape: cursor.shape,
        })
    });

    FrameData {
        cells,
        width,
        height,
        cursor,
        hyperlinks: surface.hyperlinks.clone(),
        graphics: Vec::new(),
    }
}

fn blit_buffer_rect_into_frame(frame: &mut FrameData, buffer: &Buffer, rect: Rect) {
    let frame_w = usize::from(frame.width);
    let frame_h = usize::from(frame.height);
    let x0 = usize::from(rect.x).min(frame_w);
    let x1 = usize::from(rect.x.saturating_add(rect.width)).min(frame_w);
    let y0 = usize::from(rect.y).min(frame_h);
    let y1 = usize::from(rect.y.saturating_add(rect.height)).min(frame_h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let buf_x0 = usize::from(buffer.area.x);
    let buf_y0 = usize::from(buffer.area.y);
    let buf_w = usize::from(buffer.area.width);
    for y in y0..y1 {
        let Some(by) = y.checked_sub(buf_y0) else {
            continue;
        };
        if by >= usize::from(buffer.area.height) {
            break;
        }
        let dst_row = y * frame_w;
        let src_row = by * buf_w;
        for x in x0..x1 {
            let Some(bx) = x.checked_sub(buf_x0) else {
                continue;
            };
            if bx >= buf_w {
                break;
            }
            frame.cells[dst_row + x] =
                crate::protocol::CellData::from_ratatui_cell(&buffer.content[src_row + bx]);
        }
    }
}

fn restore_mode_bar(
    frame: &mut FrameData,
    bar: Option<Rect>,
    cells: Option<&[crate::protocol::CellData]>,
) {
    let (Some(bar), Some(cells)) = (bar, cells) else {
        return;
    };
    let start = usize::from(bar.y) * usize::from(frame.width) + usize::from(bar.x);
    frame.cells[start..start + usize::from(bar.width)].clone_from_slice(cells);
    if frame
        .cursor
        .as_ref()
        .is_some_and(|cursor| cursor.y == bar.y)
    {
        frame.cursor = None;
    }
}

impl ClientShellState {
    fn compose_unavailable(
        &mut self,
        cols: u16,
        rows: u16,
    ) -> crate::client::frame_output::ComposedFrame {
        let layout = self.layout(cols, rows);
        let mut buffer = Buffer::empty(Rect::new(0, 0, cols, rows));
        buffer.set_style(
            buffer.area,
            Style::default()
                .fg(self.config.palette.text)
                .bg(self.config.palette.panel_bg),
        );
        self.hits = ShellHitMap::default();
        let sidebar = if layout.sidebar.width > 0 {
            layout.sidebar
        } else {
            Rect::new(0, 1, cols, rows.saturating_sub(2))
        };
        let valid_navigation_target = self.mode == ClientShellMode::Navigate
            && self
                .navigate_workspace_id
                .as_ref()
                .is_some_and(|target| self.navigation_target_valid(target));
        let pending_workspace_highlight =
            self.pending_workspace_highlight.as_ref().filter(|pending| {
                self.mode != ClientShellMode::Navigate
                    && pending.target.endpoint_id == self.active_endpoint_id
                    && self.navigation_target_valid(&pending.target)
            });
        // A resize invalidates pane geometry, not the healthy Local workspace chrome.
        let local_snapshot = self.snapshot.as_deref().filter(|_| {
            self.endpoints.len() == 1
                && !self.sidebar_collapsed
                && layout.sidebar.width > 0
                && self.endpoint_status(&self.active_endpoint_id)
                    == Some(ClientEndpointStatus::Online)
        });
        let use_kitty_pulse_canvas = self.uses_kitty_pulse_canvas();
        let mut render_state = render::ShellRenderState {
            machine_diagnostics: &self.machine_diagnostics,
            endpoints: &self.endpoints,
            active_endpoint_id: &self.active_endpoint_id,
            remote_client: self.remote_client,
            tab_bar_all_machines: self.tab_bar_all_machines,
            tab_bar_scope_toggle_hovered: self.tab_bar_scope_toggle_hovered,
            agents_section_collapsed: self.agents_section_collapsed,
            agents_section_toggle_hovered: self.agents_section_toggle_hovered,
            i9_metrics: &self.i9_metrics,
            i9_metrics_collapsed: self.i9_metrics_collapsed,
            i9_metrics_toggle_hovered: self.i9_metrics_toggle_hovered,
            m4_metrics: &self.m4_metrics,
            m4_metrics_collapsed: self.m4_metrics_collapsed,
            m4_metrics_toggle_hovered: self.m4_metrics_toggle_hovered,
            pulse_metrics: &self.pulse_metrics,
            pulse_collapsed: self.pulse_collapsed,
            pulse_toggle_hovered: self.pulse_toggle_hovered,
            hovered_pulse_range: self.hovered_pulse_range,
            use_kitty_pulse_canvas,
            soundboard_collapsed: self.soundboard_collapsed,
            soundboard_toggle_hovered: self.soundboard_toggle_hovered,
            hovered_soundboard_button: self.hovered_soundboard_button,
            soundboard_pressed: std::array::from_fn(|i| self.soundboard_pressed_until[i].is_some()),
            collapsed_endpoints: &self.collapsed_endpoints,
            collapsed_groups: &self.collapsed_groups,
            remote_collapsed_groups: &self.remote_collapsed_groups,
            workspace_scroll: &mut self.workspace_scroll,
            agent_scroll: &mut self.agent_scroll,
            tab_scroll: &mut self.tab_scroll,
            reveal_focused_workspace: &mut self.reveal_focused_workspace,
            reveal_focused_tab: &mut self.reveal_focused_tab,
            sidebar_collapsed: false,
            sidebar_section_split: self.sidebar_section_split,
            tab_drag_insert_index: None,
            selected_workspace_id: self
                .navigate_workspace_id
                .as_ref()
                .filter(|_| valid_navigation_target)
                .or_else(|| pending_workspace_highlight.map(|pending| &pending.target)),
            reveal_navigation_workspace: &mut self.reveal_navigation_workspace,
            dragged_workspace_id: None,
            workspace_drop_indicator_row: None,
        };
        if let Some(snapshot) = local_snapshot {
            render::render_sidebar(
                &mut buffer,
                sidebar,
                snapshot,
                &self.config,
                &mut render_state,
                &mut self.hits,
            );
        } else {
            super::endpoint_sidebar::render_expanded(
                &mut buffer,
                sidebar,
                self.snapshot.as_deref(),
                &self.config,
                &mut render_state,
                &mut self.hits,
            );
        }
        if !self.config.mouse_capture {
            self.hits = ShellHitMap::default();
        }
        let message = self.endpoint_error.clone().unwrap_or_else(|| {
            let status = self
                .endpoint_status(&self.active_endpoint_id)
                .unwrap_or(ClientEndpointStatus::Connecting);
            let (_, label, _) = endpoint_status_presentation(status, &self.config.palette);
            format!(
                "{}: {label}. Select a connected machine.",
                self.active_endpoint_label()
            )
        });
        let message_area = if layout.sidebar.width > 0 {
            layout.pane_surface
        } else {
            Rect::new(0, 0, cols, 1)
        };
        if local_snapshot.is_none() || self.endpoint_error.is_some() {
            render::put_text(
                &mut buffer,
                message_area.x,
                message_area.y,
                message_area.width,
                &message,
                Style::default().fg(self.config.palette.overlay0),
            );
        }
        render::render_mode_bar(
            &mut buffer,
            Rect::new(0, 0, cols, rows),
            self.mode,
            None,
            self.endpoint_error.as_deref(),
            false,
            &self.config.keybinds,
            &self.config.palette,
        );
        if let Some(notice) = &self.visible_endpoint_notice {
            self.hits.notification_toast = endpoint_notices::render_notice(
                &mut buffer,
                Rect::new(0, 0, cols, rows),
                notice,
                1,
                &self.config.palette,
            );
        }
        let frame = FrameData::from_ratatui_buffer_with_hyperlinks(&buffer, None, &[]);
        let graphics = self.pulse_metrics.encode_hide();
        crate::client::frame_output::ComposedFrame { frame, graphics }
    }

    pub(crate) fn compose_pulse_patch(
        &mut self,
        cols: u16,
        rows: u16,
    ) -> Option<(
        ClientComposedSurfacePatch,
        crate::kitty_graphics::GraphicsOutput,
    )> {
        if self.last_composed_size != Some((cols, rows))
            || self.mode != ClientShellMode::Terminal
            || self.overlay.is_some()
            || self.sidebar_collapsed
            || self.pulse_collapsed
            || self.mobile_layout_active()
            || self.config_diagnostic.is_some()
            || self.visible_endpoint_notice.is_some()
            || self.visible_notification.is_some()
            || self.copy_feedback.is_some()
            || self.endpoint_error.is_some()
            || self.snapshot.is_none()
            || self.pending_pane_surface.is_some()
            || self.compose_buffer.area != Rect::new(0, 0, cols, rows)
            || self.endpoint_status(&self.active_endpoint_id) != Some(ClientEndpointStatus::Online)
        {
            return None;
        }
        let surface = self.pane_surface.as_ref()?;
        if surface.popup.is_some() {
            return None;
        }
        let layout = self.layout(cols, rows);
        if layout.sidebar.is_empty() {
            return None;
        }
        let sections = crate::ui::expanded_sidebar_sections_with_metrics(
            layout.sidebar,
            self.sidebar_section_split,
            self.agents_section_collapsed,
            self.soundboard_collapsed,
            self.pulse_metrics.is_enabled(),
            self.pulse_collapsed,
            self.i9_metrics.enabled,
            self.i9_metrics_collapsed,
            self.m4_metrics.enabled,
            self.m4_metrics_collapsed,
        );
        let pulse_area = sections.pulse_metrics;
        let canvas_rect = super::pulse_metrics::pulse_canvas_rect(pulse_area, self.pulse_collapsed);
        if canvas_rect.is_empty() {
            return None;
        }
        let cursor = surface.frame.cursor.as_ref().and_then(|cursor| {
            let copy_w = surface.frame.width.min(layout.pane_surface.width);
            let copy_h = surface.frame.height.min(layout.pane_surface.height);
            (cursor.x < copy_w && cursor.y < copy_h).then(|| crate::protocol::CursorState {
                x: layout.pane_surface.x + cursor.x,
                y: layout.pane_surface.y + cursor.y,
                visible: cursor.visible,
                shape: cursor.shape,
            })
        });
        let width_usize = usize::from(cols);
        let use_kitty = self.uses_kitty_pulse_canvas();
        let mut patch_rows = Vec::new();
        let pulse_shares_bottom = sections.i9_metrics.is_empty() && sections.m4_metrics.is_empty();
        if use_kitty {
            let text_rows = super::pulse_metrics::render_pulse_text_rows(
                &mut self.compose_buffer,
                pulse_area,
                &self.pulse_metrics,
                &self.config,
                self.hovered_pulse_range,
                pulse_shares_bottom,
                &mut self.hits,
            );
            for y in text_rows.into_iter().flatten() {
                if self.hits.sidebar_toggle.width > 0
                    && self.hits.sidebar_toggle.height > 0
                    && self.hits.sidebar_toggle.y == y
                    && self.hits.sidebar_toggle.intersects(pulse_area)
                {
                    render::put_text(
                        &mut self.compose_buffer,
                        self.hits.sidebar_toggle.x,
                        self.hits.sidebar_toggle.y,
                        self.hits.sidebar_toggle.width,
                        "«",
                        Style::default().fg(self.config.palette.overlay0),
                    );
                }
                let start = usize::from(y) * width_usize + usize::from(pulse_area.x);
                let end = start + usize::from(pulse_area.width);
                let cells = self.compose_buffer.content[start..end]
                    .iter()
                    .map(crate::protocol::CellData::from_ratatui_cell)
                    .collect();
                patch_rows.push(crate::protocol::PaneSurfacePatchRow {
                    x: pulse_area.x,
                    y,
                    cells,
                });
            }
            let graphics = self.pulse_metrics.encode_kitty_output(
                canvas_rect,
                true,
                self.graphics_cell_size,
                &self.config.palette,
            );
            Some((
                ClientComposedSurfacePatch {
                    rows: patch_rows,
                    cursor,
                },
                graphics,
            ))
        } else {
            let bg_style = Style::default()
                .fg(self.config.palette.text)
                .bg(self.config.palette.sidebar_bg);
            for y in pulse_area.y..pulse_area.bottom() {
                let row_start = usize::from(y) * width_usize;
                for x in pulse_area.x..pulse_area.right() {
                    let cell = &mut self.compose_buffer.content[row_start + usize::from(x)];
                    cell.reset();
                    cell.set_style(bg_style);
                }
            }
            super::pulse_metrics::render_pulse_section(
                &mut self.compose_buffer,
                pulse_area,
                &self.pulse_metrics,
                &self.config,
                PulseRenderOptions {
                    collapsed: self.pulse_collapsed,
                    toggle_hovered: self.pulse_toggle_hovered,
                    hovered_range: self.hovered_pulse_range,
                    use_kitty_canvas: false,
                    shares_bottom_row: pulse_shares_bottom,
                },
                &mut self.hits,
            );
            for y in pulse_area.y..pulse_area.bottom() {
                let start = usize::from(y) * width_usize + usize::from(pulse_area.x);
                let end = start + usize::from(pulse_area.width);
                let cells = self.compose_buffer.content[start..end]
                    .iter()
                    .map(crate::protocol::CellData::from_ratatui_cell)
                    .collect();
                patch_rows.push(crate::protocol::PaneSurfacePatchRow {
                    x: pulse_area.x,
                    y,
                    cells,
                });
            }
            Some((
                ClientComposedSurfacePatch {
                    rows: patch_rows,
                    cursor,
                },
                crate::kitty_graphics::GraphicsOutput::default(),
            ))
        }
    }

    pub(crate) fn compose_i9_metrics_patch(
        &mut self,
        cols: u16,
        rows: u16,
    ) -> Option<ClientComposedSurfacePatch> {
        self.compose_metrics_section_patch(cols, rows, false)
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn compose_m4_metrics_patch(
        &mut self,
        cols: u16,
        rows: u16,
    ) -> Option<ClientComposedSurfacePatch> {
        self.compose_metrics_section_patch(cols, rows, true)
    }

    fn compose_metrics_section_patch(
        &mut self,
        cols: u16,
        rows: u16,
        m4_section: bool,
    ) -> Option<ClientComposedSurfacePatch> {
        if self.last_composed_size != Some((cols, rows))
            || self.mode != ClientShellMode::Terminal
            || self.overlay.is_some()
            || self.sidebar_collapsed
            || self.mobile_layout_active()
            || self.config_diagnostic.is_some()
            || self.visible_endpoint_notice.is_some()
            || self.visible_notification.is_some()
            || self.copy_feedback.is_some()
            || self.endpoint_error.is_some()
            || self.snapshot.is_none()
            || self.pending_pane_surface.is_some()
            || self.compose_buffer.area != Rect::new(0, 0, cols, rows)
            || self.endpoint_status(&self.active_endpoint_id) != Some(ClientEndpointStatus::Online)
        {
            return None;
        }
        let surface = self.pane_surface.as_ref()?;
        if surface.popup.is_some() {
            return None;
        }
        let layout = self.layout(cols, rows);
        if layout.sidebar.is_empty() {
            return None;
        }
        let sections = crate::ui::expanded_sidebar_sections_with_metrics(
            layout.sidebar,
            self.sidebar_section_split,
            self.agents_section_collapsed,
            self.soundboard_collapsed,
            self.pulse_metrics.is_enabled(),
            self.pulse_collapsed,
            self.i9_metrics.enabled,
            self.i9_metrics_collapsed,
            self.m4_metrics.enabled,
            self.m4_metrics_collapsed,
        );
        let section_area = if m4_section {
            sections.m4_metrics
        } else {
            sections.i9_metrics
        };
        let cursor = surface.frame.cursor.as_ref().and_then(|cursor| {
            let copy_w = surface.frame.width.min(layout.pane_surface.width);
            let copy_h = surface.frame.height.min(layout.pane_surface.height);
            (cursor.x < copy_w && cursor.y < copy_h).then(|| crate::protocol::CursorState {
                x: layout.pane_surface.x + cursor.x,
                y: layout.pane_surface.y + cursor.y,
                visible: cursor.visible,
                shape: cursor.shape,
            })
        });
        if section_area.is_empty() {
            return Some(ClientComposedSurfacePatch {
                rows: Vec::new(),
                cursor,
            });
        }
        let palette = &self.config.palette;
        let width_usize = usize::from(cols);
        let bg_style = Style::default().fg(palette.text).bg(palette.sidebar_bg);
        for y in section_area.y..section_area.bottom() {
            let row_start = usize::from(y) * width_usize;
            for x in section_area.x..section_area.right() {
                let cell = &mut self.compose_buffer.content[row_start + usize::from(x)];
                cell.reset();
                cell.set_style(bg_style);
            }
        }
        if m4_section {
            self.hits.m4_metrics_toggle = Rect::default();
            super::m4_metrics::render_m4_metrics_section(
                &mut self.compose_buffer,
                section_area,
                &self.m4_metrics,
                &self.config,
                self.m4_metrics_collapsed,
                self.m4_metrics_toggle_hovered,
                &mut self.hits,
            );
        } else {
            self.hits.i9_metrics_toggle = Rect::default();
            super::i9_metrics::render_i9_metrics_section(
                &mut self.compose_buffer,
                section_area,
                &self.i9_metrics,
                &self.config,
                self.i9_metrics_collapsed,
                self.i9_metrics_toggle_hovered,
                sections.m4_metrics.is_empty(),
                &mut self.hits,
            );
        }
        if self.hits.sidebar_toggle.width > 0
            && self.hits.sidebar_toggle.height > 0
            && self.hits.sidebar_toggle.intersects(section_area)
        {
            render::put_text(
                &mut self.compose_buffer,
                self.hits.sidebar_toggle.x,
                self.hits.sidebar_toggle.y,
                self.hits.sidebar_toggle.width,
                "«",
                Style::default().fg(palette.overlay0),
            );
        }
        let mut patch_rows = Vec::with_capacity(usize::from(section_area.height));
        for y in section_area.y..section_area.bottom() {
            let start = usize::from(y) * width_usize + usize::from(section_area.x);
            let end = start + usize::from(section_area.width);
            let cells = self.compose_buffer.content[start..end]
                .iter()
                .map(crate::protocol::CellData::from_ratatui_cell)
                .collect();
            patch_rows.push(crate::protocol::PaneSurfacePatchRow {
                x: section_area.x,
                y,
                cells,
            });
        }
        Some(ClientComposedSurfacePatch {
            rows: patch_rows,
            cursor,
        })
    }

    pub(crate) fn compose(
        &mut self,
        cols: u16,
        rows: u16,
    ) -> Option<crate::client::frame_output::ComposedFrame> {
        self.last_composed_at = Some(std::time::Instant::now());
        self.selection_repaint_deadline = None;
        if self.last_composed_size != Some((cols, rows)) && self.mode == ClientShellMode::Navigate {
            self.reveal_navigation_workspace = true;
            self.reveal_mobile_workspace = true;
        }
        self.last_composed_size = Some((cols, rows));
        let valid_navigation_target = self.mode == ClientShellMode::Navigate
            && self
                .navigate_workspace_id
                .as_ref()
                .is_some_and(|target| self.navigation_target_valid(target));
        if self.snapshot.is_none() || self.pane_surface.is_none() {
            return Some(self.compose_unavailable(cols, rows));
        }
        // Do not compose a retained surface while waiting for its matching snapshot or
        // connection generation.
        if self.pending_pane_surface.is_some()
            || self.pane_surface_generation != self.active_snapshot_generation
        {
            return None;
        }
        if self.snapshot.as_deref()?.revision != self.pane_surface.as_ref()?.projection_revision {
            return None;
        }
        let layout = self.layout(cols, rows);
        self.prepare_code_block_anchors((layout.pane_surface.x, layout.pane_surface.y));
        let pending_workspace_highlight =
            self.pending_workspace_highlight.as_ref().filter(|pending| {
                self.mode != ClientShellMode::Navigate
                    && pending.target.endpoint_id == self.active_endpoint_id
                    && self.navigation_target_valid(&pending.target)
            });
        let snapshot = self.snapshot.as_deref()?;
        let surface = self.pane_surface.as_ref()?;
        if self.last_tab_bar_width != Some(layout.tab_bar.width) {
            self.last_tab_bar_width = Some(layout.tab_bar.width);
            self.reveal_focused_tab = true;
        }
        let tab_drag_insert_index = match &self.chrome_drag {
            Some(ClientChromeDrag::Tab { insert_index, .. }) => *insert_index,
            _ => None,
        };
        let (dragged_workspace_id, workspace_drop_indicator_row) = match &self.chrome_drag {
            Some(ClientChromeDrag::Workspace {
                source_workspace_id,
                target,
            }) => (
                Some(source_workspace_id.as_str()),
                target.as_ref().map(|(_, row)| *row),
            ),
            _ => (None, None),
        };
        let target_area = Rect::new(0, 0, cols, rows);
        if self.compose_buffer.area != target_area {
            self.compose_buffer = Buffer::empty(target_area);
        } else {
            let skip = covered_pane_surface_rect(target_area, &surface.frame, layout.pane_surface);
            reset_buffer_outside_rect(&mut self.compose_buffer, skip);
        }
        let use_kitty_pulse_canvas = self.uses_kitty_pulse_canvas();
        let buffer = &mut self.compose_buffer;
        self.hits = render::render_shell(
            buffer,
            layout,
            snapshot,
            &self.config,
            render::ShellRenderState {
                machine_diagnostics: &self.machine_diagnostics,
                endpoints: &self.endpoints,
                active_endpoint_id: &self.active_endpoint_id,
                remote_client: self.remote_client,
                tab_bar_all_machines: self.tab_bar_all_machines,
                tab_bar_scope_toggle_hovered: self.tab_bar_scope_toggle_hovered,
                agents_section_collapsed: self.agents_section_collapsed,
                agents_section_toggle_hovered: self.agents_section_toggle_hovered,
                i9_metrics: &self.i9_metrics,
                i9_metrics_collapsed: self.i9_metrics_collapsed,
                i9_metrics_toggle_hovered: self.i9_metrics_toggle_hovered,
                m4_metrics: &self.m4_metrics,
                m4_metrics_collapsed: self.m4_metrics_collapsed,
                m4_metrics_toggle_hovered: self.m4_metrics_toggle_hovered,
                pulse_metrics: &self.pulse_metrics,
                pulse_collapsed: self.pulse_collapsed,
                pulse_toggle_hovered: self.pulse_toggle_hovered,
                hovered_pulse_range: self.hovered_pulse_range,
                use_kitty_pulse_canvas,
                soundboard_collapsed: self.soundboard_collapsed,
                soundboard_toggle_hovered: self.soundboard_toggle_hovered,
                hovered_soundboard_button: self.hovered_soundboard_button,
                soundboard_pressed: std::array::from_fn(|i| {
                    self.soundboard_pressed_until[i].is_some()
                }),
                collapsed_endpoints: &self.collapsed_endpoints,
                collapsed_groups: &self.collapsed_groups,
                remote_collapsed_groups: &self.remote_collapsed_groups,
                workspace_scroll: &mut self.workspace_scroll,
                agent_scroll: &mut self.agent_scroll,
                tab_scroll: &mut self.tab_scroll,
                reveal_focused_workspace: &mut self.reveal_focused_workspace,
                reveal_focused_tab: &mut self.reveal_focused_tab,
                sidebar_collapsed: self.sidebar_collapsed,
                sidebar_section_split: self.sidebar_section_split,
                tab_drag_insert_index,
                selected_workspace_id: self
                    .navigate_workspace_id
                    .as_ref()
                    .filter(|_| valid_navigation_target)
                    .or_else(|| pending_workspace_highlight.map(|pending| &pending.target)),
                reveal_navigation_workspace: &mut self.reveal_navigation_workspace,
                dragged_workspace_id,
                workspace_drop_indicator_row,
            },
        );
        self.hits.panes = surface
            .panes
            .iter()
            .map(|pane| PaneHit {
                rect: Rect::new(
                    layout.pane_surface.x.saturating_add(pane.rect.x),
                    layout.pane_surface.y.saturating_add(pane.rect.y),
                    pane.rect.width,
                    pane.rect.height,
                ),
                inner_rect: Rect::new(
                    layout.pane_surface.x.saturating_add(pane.inner_rect.x),
                    layout.pane_surface.y.saturating_add(pane.inner_rect.y),
                    pane.inner_rect.width,
                    pane.inner_rect.height,
                ),
                scrollbar_rect: pane.scrollbar_rect.map(|rect| {
                    Rect::new(
                        layout.pane_surface.x.saturating_add(rect.x),
                        layout.pane_surface.y.saturating_add(rect.y),
                        rect.width,
                        rect.height,
                    )
                }),
                scroll: pane.scroll.map(|metrics| crate::pane::ScrollMetrics {
                    offset_from_bottom: usize::try_from(metrics.offset_from_bottom)
                        .unwrap_or(usize::MAX),
                    max_offset_from_bottom: usize::try_from(metrics.max_offset_from_bottom)
                        .unwrap_or(usize::MAX),
                    viewport_rows: usize::try_from(metrics.viewport_rows).unwrap_or(usize::MAX),
                }),
                pane_id: pane.pane_id.clone(),
                popup: false,
                mouse_reporting: pane.mouse_reporting,
                sgr_pixel_mouse: pane.sgr_pixel_mouse,
                pixel_width: pane.pixel_width,
                pixel_height: pane.pixel_height,
            })
            .collect();
        let topology_signature = pane_surface_topology_signature(surface);
        self.hits.pane_splits = surface
            .splits
            .iter()
            .map(|split| PaneSplitHit {
                direction: split.direction,
                pos: match split.direction {
                    crate::protocol::PaneSurfaceSplitDirection::Horizontal => {
                        layout.pane_surface.x.saturating_add(split.pos)
                    }
                    crate::protocol::PaneSurfaceSplitDirection::Vertical => {
                        layout.pane_surface.y.saturating_add(split.pos)
                    }
                },
                area: Rect::new(
                    layout.pane_surface.x.saturating_add(split.area.x),
                    layout.pane_surface.y.saturating_add(split.area.y),
                    split.area.width,
                    split.area.height,
                ),
                hit_rect: Rect::new(
                    layout.pane_surface.x.saturating_add(split.hit_rect.x),
                    layout.pane_surface.y.saturating_add(split.hit_rect.y),
                    split.hit_rect.width,
                    split.hit_rect.height,
                ),
                path: split.path.clone(),
                topology_signature,
            })
            .collect();
        if !self.config.mouse_capture {
            self.hits.pane_splits.clear();
        }
        let mode_bar_area = if layout.mobile_header.is_empty()
            && self.config.tab_bar_position == TabBarPositionConfig::Bottom
            && !layout.tab_bar.is_empty()
        {
            layout.tab_bar
        } else {
            layout.pane_surface
        };
        let mobile_navigate_panel = !layout.mobile_header.is_empty()
            && self.mode == ClientShellMode::Navigate
            && self.endpoint_error.is_none();
        let mode_bar = if mobile_navigate_panel || self.overlay.is_some() {
            None
        } else {
            render::render_mode_bar(
                buffer,
                mode_bar_area,
                self.mode,
                self.copy_mode.as_ref(),
                self.endpoint_error.as_deref(),
                snapshot.update_available.is_some(),
                &self.config.keybinds,
                &self.config.palette,
            )
        };
        if mode_bar.is_some_and(|bar| bar.intersects(layout.tab_bar)) {
            self.hits.tabs.clear();
            self.hits.new_tab = Rect::default();
            self.hits.tab_scroll_left = Rect::default();
            self.hits.tab_scroll_right = Rect::default();
        }
        let mode_bar_cells = mode_bar.map(|bar| {
            let start = usize::from(bar.y) * usize::from(cols) + usize::from(bar.x);
            buffer.content[start..start + usize::from(bar.width)]
                .iter()
                .map(crate::protocol::CellData::from_ratatui_cell)
                .collect::<Vec<_>>()
        });
        let mut frame =
            compose_frame_with_pane_surface(buffer, &surface.frame, layout.pane_surface);
        restore_mode_bar(&mut frame, mode_bar, mode_bar_cells.as_deref());
        let mut occlusion = crate::kitty_graphics::surface::Occlusion::default();
        let has_selection = self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.is_visible());
        let has_search = self
            .copy_mode
            .as_ref()
            .is_some_and(|copy_mode| !copy_mode.search_matches.is_empty());
        if has_selection && !has_search {
            for hit in &self.hits.panes {
                let copy_surface_coherent =
                    client_copy_surface_coherent(self.copy_mode.as_ref(), hit);
                let selection_is_stale_copy_projection = !copy_surface_coherent
                    && self.copy_mode.as_ref().is_some_and(|copy_mode| {
                        copy_mode.pane_id == hit.pane_id
                            && self
                                .selection
                                .as_ref()
                                .is_some_and(|selection| selection.pane_id == hit.pane_id)
                    });
                if !selection_is_stale_copy_projection {
                    if let Some(selection) =
                        self.selection.as_ref().filter(|s| s.pane_id == hit.pane_id)
                    {
                        for rect in selection.visible_rects(hit.inner_rect, hit.scroll) {
                            occlusion.cover(rect);
                        }
                    }
                    crate::ui::render_selection_highlight_in_frame(
                        self.selection.as_ref(),
                        &mut frame,
                        &hit.pane_id,
                        hit.inner_rect,
                        hit.scroll,
                        &self.config.palette,
                        crate::terminal_theme::TerminalTheme {
                            background: self.host_theme.background,
                            ..Default::default()
                        },
                    );
                }
            }
        } else if has_selection || has_search {
            let cursor = frame.cursor.clone();
            let mut composed = frame.to_ratatui_buffer()?;
            for hit in &self.hits.panes {
                let copy_surface_coherent =
                    client_copy_surface_coherent(self.copy_mode.as_ref(), hit);
                if copy_surface_coherent {
                    render_client_copy_search_highlights(
                        &mut composed,
                        self.copy_mode.as_ref(),
                        hit,
                        &self.config.palette,
                        false,
                        &mut occlusion,
                    );
                }
                let selection_is_stale_copy_projection = !copy_surface_coherent
                    && self.copy_mode.as_ref().is_some_and(|copy_mode| {
                        copy_mode.pane_id == hit.pane_id
                            && self
                                .selection
                                .as_ref()
                                .is_some_and(|selection| selection.pane_id == hit.pane_id)
                    });
                if !selection_is_stale_copy_projection {
                    if let Some(selection) =
                        self.selection.as_ref().filter(|s| s.pane_id == hit.pane_id)
                    {
                        for rect in selection.visible_rects(hit.inner_rect, hit.scroll) {
                            occlusion.cover(rect);
                        }
                    }
                    crate::ui::render_selection_highlight(
                        self.selection.as_ref(),
                        &mut composed,
                        &hit.pane_id,
                        hit.inner_rect,
                        hit.scroll,
                        &self.config.palette,
                        crate::terminal_theme::TerminalTheme {
                            background: self.host_theme.background,
                            ..Default::default()
                        },
                    );
                }
                if copy_surface_coherent {
                    render_client_copy_search_highlights(
                        &mut composed,
                        self.copy_mode.as_ref(),
                        hit,
                        &self.config.palette,
                        true,
                        &mut occlusion,
                    );
                }
            }
            frame.replace_from_ratatui_buffer_preserving_effects(&composed, cursor);
        }
        self.render_link_hover(&mut frame, &mut occlusion);
        let copy_buttons = self.render_code_block_copy_buttons(&mut frame, &mut occlusion);
        self.hits.copy_buttons = copy_buttons;
        if self.mode == ClientShellMode::Copy {
            frame.cursor = None;
            if let Some(copy_mode) = self.copy_mode.as_ref() {
                if let Some(hit) = self.hits.panes.iter().find(|hit| {
                    hit.pane_id == copy_mode.pane_id
                        && client_copy_surface_coherent(Some(copy_mode), hit)
                }) {
                    let viewport_top = copy_mode
                        .max_offset_from_bottom
                        .saturating_sub(copy_mode.offset_from_bottom)
                        .min(u32::MAX as usize) as u32;
                    let viewport_row = copy_mode.cursor.row.saturating_sub(viewport_top);
                    let x = hit.inner_rect.x.saturating_add(copy_mode.cursor.col);
                    let y = hit.inner_rect.y.saturating_add(viewport_row as u16);
                    if viewport_row < u32::from(hit.inner_rect.height)
                        && copy_mode.cursor.col < hit.inner_rect.width
                        && x < frame.width
                        && y < frame.height
                    {
                        occlusion.cover(Rect::new(x, y, 1, 1));
                        let idx = usize::from(y) * usize::from(frame.width) + usize::from(x);
                        if let Some(cell) = frame.cells.get_mut(idx) {
                            let fg = match self.config.palette.panel_bg {
                                ratatui::style::Color::Reset => self.config.palette.surface_dim,
                                color => color,
                            };
                            cell.fg = crate::protocol::color_to_u32(fg);
                            cell.bg = crate::protocol::color_to_u32(self.config.palette.accent);
                            cell.modifier |= Modifier::BOLD.bits();
                        }
                    } else {
                        frame.cursor = None;
                    }
                }
            }
        }
        restore_mode_bar(&mut frame, mode_bar, mode_bar_cells.as_deref());
        self.hits.notification_toast = Rect::default();
        let has_config_diagnostic = self.config_diagnostic.is_some();
        let active_lifecycle = self
            .endpoints
            .iter()
            .find(|endpoint| endpoint.endpoint_id == self.active_endpoint_id)
            .filter(|endpoint| endpoint.status != ClientEndpointStatus::Online)
            .map(|endpoint| (endpoint.label.clone(), endpoint.status));
        if has_config_diagnostic
            || active_lifecycle.is_some()
            || self.visible_endpoint_notice.is_some()
            || self.visible_notification.is_some()
            || self.copy_feedback.is_some()
        {
            let cursor = frame.cursor.clone();
            let mut composed = frame.to_ratatui_buffer()?;
            if let Some(diagnostic) = self.config_diagnostic.as_deref() {
                let diagnostic_area = if layout.mobile_header.is_empty() {
                    Rect::new(0, 0, cols, rows)
                } else {
                    layout.pane_surface
                };
                crate::ui::render_config_diagnostic_buffer(
                    &mut composed,
                    diagnostic_area,
                    diagnostic,
                    &self.config.palette,
                    |rect| occlusion.cover(rect),
                );
            }
            let lifecycle_offset = active_lifecycle.as_ref().map_or(0, |(label, status)| {
                occlusion.cover(endpoint_notices::render_lifecycle_banner(
                    &mut composed,
                    Rect::new(0, 0, cols, rows),
                    label,
                    *status,
                    u16::from(has_config_diagnostic) + layout.mobile_header.height,
                    &self.config.palette,
                ));
                1
            });
            if let Some(notice) = self.visible_endpoint_notice.as_ref() {
                self.hits.notification_toast = if layout.mobile_header.is_empty() {
                    endpoint_notices::render_notice(
                        &mut composed,
                        Rect::new(0, 0, cols, rows),
                        notice,
                        u16::from(has_config_diagnostic) + lifecycle_offset,
                        &self.config.palette,
                    )
                } else {
                    endpoint_notices::render_mobile_banner(
                        &mut composed,
                        Rect::new(0, 0, cols, rows),
                        notice,
                        has_config_diagnostic || lifecycle_offset > 0,
                        &self.config.palette,
                    )
                };
            } else if let Some(notification) = self.visible_notification.as_ref() {
                self.hits.notification_toast = if layout.mobile_header.is_empty() {
                    notifications::render_visible_notification(
                        &mut composed,
                        Rect::new(0, 0, cols, rows),
                        notification,
                        self.config.toast_position,
                        u16::from(has_config_diagnostic) + lifecycle_offset,
                        &self.config.palette,
                    )
                } else {
                    notifications::render_mobile_notification_banner(
                        &mut composed,
                        Rect::new(0, 0, cols, rows),
                        notification,
                        has_config_diagnostic || lifecycle_offset > 0,
                        &self.config.palette,
                    )
                };
            }
            occlusion.cover(self.hits.notification_toast);
            if let Some(feedback) = self.copy_feedback.as_ref() {
                let base_offset = u16::from(has_config_diagnostic);
                let feedback_area = if layout.mobile_header.is_empty() {
                    layout.pane_surface
                } else {
                    Rect::new(0, 0, cols, rows)
                };
                let offset = crate::ui::copy_feedback_offset_for_toast(
                    feedback_area,
                    feedback,
                    base_offset,
                    self.config.clipboard_toast_position,
                    self.hits.notification_toast,
                );
                occlusion.cover(crate::ui::render_copy_feedback_buffer(
                    &mut composed,
                    feedback_area,
                    feedback,
                    offset,
                    self.config.clipboard_toast_position,
                    &self.config.palette,
                ));
            }
            frame.replace_from_ratatui_buffer_preserving_effects(&composed, cursor);
        }
        self.hits.popup = None;
        if let Some(popup) = surface.popup.as_deref() {
            let width = popup.width.map(client_popup_size);
            let height = popup.height.map(client_popup_size);
            if let Some(geometry) =
                crate::popup_size::resolve_popup_geometry(width, height, layout.pane_surface)
            {
                occlusion.start_popup(geometry.outer);
                let mut popup_buf = Buffer::empty(geometry.outer);
                let block = ratatui::widgets::Block::default()
                    .borders(ratatui::widgets::Borders::ALL)
                    .border_style(ratatui::style::Style::default().fg(self.config.palette.accent))
                    .title(popup.title.clone())
                    .style(ratatui::style::Style::default().bg(self.config.palette.panel_bg));
                ratatui::widgets::Widget::render(
                    ratatui::widgets::Clear,
                    geometry.outer,
                    &mut popup_buf,
                );
                ratatui::widgets::Widget::render(block, geometry.outer, &mut popup_buf);
                blit_buffer_rect_into_frame(&mut frame, &popup_buf, geometry.outer);
                frame.cursor = None;
                blit_pane_surface(&mut frame, &popup.frame, geometry.inner);
                self.hits.popup = Some(PaneHit {
                    rect: geometry.outer,
                    inner_rect: geometry.inner,
                    scrollbar_rect: None,
                    scroll: None,
                    pane_id: popup.terminal_id.clone(),
                    popup: true,
                    mouse_reporting: popup.mouse_reporting,
                    sgr_pixel_mouse: popup.sgr_pixel_mouse,
                    pixel_width: popup.pixel_width,
                    pixel_height: popup.pixel_height,
                });
            }
        }
        if !layout.mobile_header.is_empty()
            && self.mode == ClientShellMode::Navigate
            && self.overlay.is_none()
        {
            let mut composed = frame.to_ratatui_buffer()?;
            occlusion.cover(composed.area);
            super::mobile::render_mobile_switcher(
                &mut composed,
                Rect::new(0, 0, cols, rows),
                snapshot,
                &self.endpoints,
                &self.active_endpoint_id,
                &self.config,
                self.navigate_workspace_id
                    .as_ref()
                    .filter(|_| valid_navigation_target),
                &mut self.mobile_switcher_scroll,
                &mut self.reveal_mobile_workspace,
                &mut self.hits,
            );
            if let Some((label, status)) = active_lifecycle.as_ref() {
                let _ = endpoint_notices::render_lifecycle_banner(
                    &mut composed,
                    Rect::new(0, 0, cols, rows),
                    label,
                    *status,
                    2,
                    &self.config.palette,
                );
            }
            if let Some(notice) = self.visible_endpoint_notice.as_ref() {
                self.hits.notification_toast = endpoint_notices::render_mobile_banner(
                    &mut composed,
                    Rect::new(0, 0, cols, rows),
                    notice,
                    active_lifecycle.is_some(),
                    &self.config.palette,
                );
            }
            frame.replace_from_ratatui_buffer_preserving_effects(&composed, None);
            self.hits.panes.clear();
            self.hits.pane_splits.clear();
            self.hits.popup = None;
        }
        restore_mode_bar(&mut frame, mode_bar, mode_bar_cells.as_deref());
        if let Some(bar) = mode_bar {
            occlusion.cover(bar);
        }
        if let Some(overlay) = self.overlay.as_ref() {
            let mut composed = frame.to_ratatui_buffer()?;
            let cursor = if let ClientShellOverlay::ContextMenu(menu) = overlay {
                let rendered =
                    render::render_context_menu(&mut composed, menu, &self.config.palette)?;
                occlusion.cover(rendered.area);
                self.hits.context_menu_rows = rendered.menu_rows;
                None
            } else if let ClientShellOverlay::GlobalMenu(menu) = overlay {
                let rendered = render::render_global_menu(
                    &mut composed,
                    self.hits.global_launcher,
                    menu,
                    snapshot,
                    &self.config.palette,
                )?;
                occlusion.cover(rendered.area);
                self.hits.global_menu_rows = rendered.menu_rows;
                None
            } else {
                let rendered = render::render_client_overlay(
                    &mut composed,
                    overlay,
                    snapshot,
                    &self.endpoints,
                    &self.active_endpoint_id,
                    &self.config.keybinds,
                    &self.config.palette,
                )?;
                occlusion.cover(rendered.area);
                self.hits.overlay_primary = rendered.primary;
                self.hits.overlay_clear = rendered.clear;
                self.hits.overlay_cancel = rendered.cancel;
                self.hits.navigator_popup = rendered.navigator_popup;
                self.hits.navigator_search = rendered.navigator_search;
                self.hits.navigator_rows = rendered.navigator_rows;
                self.hits.navigator_scrollbar = rendered.navigator_scrollbar;
                self.hits.navigator_scroll_metrics = rendered.navigator_scroll_metrics;
                self.hits.worktree_search = rendered.worktree_search;
                self.hits.worktree_rows = rendered.worktree_rows;
                self.hits.help_popup = rendered.help_popup;
                self.hits.help_scrollbar = rendered.help_scrollbar;
                self.hits.help_scroll_metrics = rendered.help_scroll_metrics;
                self.hits.help_max_scroll = rendered.help_max_scroll;
                self.hits.settings_popup = rendered.settings_popup;
                self.hits.settings_tabs = rendered.settings_tabs;
                self.hits.settings_choices = rendered.settings_choices;
                self.hits.product_announcement_scrollbar = rendered.product_announcement_scrollbar;
                self.hits.product_announcement_scroll_metrics =
                    rendered.product_announcement_scroll_metrics;
                self.hits.product_announcement_max_scroll =
                    rendered.product_announcement_max_scroll;
                self.hits.release_notes_scrollbar = rendered.release_notes_scrollbar;
                self.hits.release_notes_scroll_metrics = rendered.release_notes_scroll_metrics;
                self.hits.release_notes_max_scroll = rendered.release_notes_max_scroll;
                rendered.cursor
            };
            frame.replace_from_ratatui_buffer_preserving_effects(&composed, cursor);
        }
        if let Some(ClientShellOverlay::Help(help)) = self.overlay.as_mut() {
            help.scroll = help.scroll.min(self.hits.help_max_scroll);
        }
        if let Some(ClientShellOverlay::ProductAnnouncement(announcement)) = self.overlay.as_mut() {
            announcement.scroll = announcement
                .scroll
                .min(u16::try_from(self.hits.product_announcement_max_scroll).unwrap_or(u16::MAX));
        }
        if let Some(ClientShellOverlay::ReleaseNotes(notes)) = self.overlay.as_mut() {
            notes.scroll = notes
                .scroll
                .min(u16::try_from(self.hits.release_notes_max_scroll).unwrap_or(u16::MAX));
        }
        if self.endpoint_status(&self.active_endpoint_id) != Some(ClientEndpointStatus::Online) {
            frame.cursor = None;
            self.hits.panes.clear();
            self.hits.pane_splits.clear();
            self.hits.popup = None;
        }
        let graphics = self.compose_graphics(layout, &occlusion);
        let pulse_active =
            self.pulse_animation_active() && !occlusion.intersects(self.hits.pulse_canvas);
        self.pulse_metrics
            .arm_if_needed(std::time::Instant::now(), pulse_active);
        Some(crate::client::frame_output::ComposedFrame { frame, graphics })
    }
}

fn client_copy_surface_coherent(copy_mode: Option<&ClientCopyModeState>, hit: &PaneHit) -> bool {
    copy_mode
        .filter(|copy_mode| copy_mode.pane_id == hit.pane_id)
        .is_none_or(|copy_mode| {
            copy_mode.geometry == (hit.inner_rect.width, hit.inner_rect.height)
                && hit.scroll.is_some_and(|scroll| {
                    scroll.offset_from_bottom == copy_mode.offset_from_bottom
                        && scroll.max_offset_from_bottom == copy_mode.max_offset_from_bottom
                })
        })
}

fn render_client_copy_search_highlights(
    buffer: &mut Buffer,
    copy_mode: Option<&ClientCopyModeState>,
    hit: &PaneHit,
    palette: &Palette,
    current_only: bool,
    occlusion: &mut crate::kitty_graphics::surface::Occlusion,
) {
    let Some(copy_mode) = copy_mode.filter(|copy_mode| copy_mode.pane_id == hit.pane_id) else {
        return;
    };
    if hit.inner_rect.is_empty() {
        return;
    }
    let top = copy_mode
        .max_offset_from_bottom
        .saturating_sub(copy_mode.offset_from_bottom)
        .min(u32::MAX as usize) as u32;
    let bottom = top.saturating_add(u32::from(hit.inner_rect.height.saturating_sub(1)));
    let style = if current_only {
        Style::default()
            .fg(palette.accent_foreground())
            .bg(palette.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(palette.text).bg(palette.surface1)
    };
    for (index, text_match) in copy_mode.search_matches.iter().enumerate() {
        if (copy_mode.search_current == Some(index)) != current_only
            || text_match.end.row < top
            || text_match.start.row > bottom
        {
            continue;
        }
        let start_row = text_match.start.row.max(top);
        let end_row = text_match.end.row.min(bottom);
        for absolute_row in start_row..=end_row {
            let viewport_row = absolute_row.saturating_sub(top) as u16;
            let start_col = if absolute_row == text_match.start.row {
                text_match.start.col
            } else {
                0
            };
            let end_col = if absolute_row == text_match.end.row {
                text_match.end.col
            } else {
                hit.inner_rect.width.saturating_sub(1)
            };
            let end_col = end_col.min(hit.inner_rect.width.saturating_sub(1));
            occlusion.cover(Rect::new(
                hit.inner_rect.x.saturating_add(start_col),
                hit.inner_rect.y.saturating_add(viewport_row),
                end_col.saturating_add(1).saturating_sub(start_col),
                1,
            ));
            for col in start_col..=end_col {
                buffer[(
                    hit.inner_rect.x.saturating_add(col),
                    hit.inner_rect.y.saturating_add(viewport_row),
                )]
                    .set_style(style);
            }
        }
    }
}

fn client_popup_size(size: crate::protocol::ClientShellPopupSize) -> crate::popup_size::PopupSize {
    match size {
        crate::protocol::ClientShellPopupSize::Cells(cells) => {
            crate::popup_size::PopupSize::Cells(cells)
        }
        crate::protocol::ClientShellPopupSize::Percent(percent) => {
            crate::popup_size::PopupSize::Percent(percent)
        }
    }
}
