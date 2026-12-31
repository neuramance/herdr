use super::render::{display_width, put_right_text, put_text, ShellRenderState};
use super::*;

fn collapsed_groups_for_endpoint<'a>(
    state: &'a ShellRenderState<'_>,
    endpoint_id: &ClientEndpointId,
) -> Option<&'a HashSet<String>> {
    if endpoint_id.is_local() {
        Some(state.collapsed_groups)
    } else {
        state.remote_collapsed_groups.get(endpoint_id)
    }
}

pub(super) fn render_collapsed(
    buffer: &mut Buffer,
    area: Rect,
    config: &ClientShellConfig,
    state: &mut ShellRenderState<'_>,
    hits: &mut ShellHitMap,
) {
    let palette = &config.palette;
    super::render::render_sidebar_background(buffer, area, palette);
    let (workspace_area, divider_y, detail_area) =
        super::sidebar::collapsed_sidebar_sections(area, state.agents_section_collapsed);
    let mut total_rows = 0usize;
    let mut selected_row = None;
    let reveal = std::mem::take(state.reveal_navigation_workspace);
    for endpoint in state.endpoints {
        total_rows += 1;
        if state.collapsed_endpoints.contains(&endpoint.endpoint_id) {
            continue;
        }
        if let Some(snapshot) = endpoint.snapshot.as_deref() {
            if reveal {
                if let Some(target) = state
                    .selected_workspace_id
                    .filter(|target| target.endpoint_id == endpoint.endpoint_id)
                {
                    selected_row = snapshot
                        .workspaces
                        .iter()
                        .position(|workspace| workspace.workspace_id == target.workspace_id)
                        .map(|index| total_rows + index);
                }
            }
            total_rows += snapshot.workspaces.len();
        }
    }
    let height = usize::from(workspace_area.height);
    let max_scroll = total_rows.saturating_sub(height);
    *state.workspace_scroll = (*state.workspace_scroll).min(max_scroll);
    if let Some(row) = selected_row {
        if row < *state.workspace_scroll {
            *state.workspace_scroll = row;
        } else if row >= state.workspace_scroll.saturating_add(height) {
            *state.workspace_scroll = row.saturating_add(1).saturating_sub(height).min(max_scroll);
        }
    }
    hits.workspace_max_scroll = max_scroll;
    let mut skip = *state.workspace_scroll;
    let mut y = workspace_area.y;
    for (index, endpoint) in state.endpoints.iter().enumerate() {
        if y >= workspace_area.bottom() {
            break;
        }
        let rect = Rect::new(workspace_area.x, y, workspace_area.width, 1);
        let active = &endpoint.endpoint_id == state.active_endpoint_id;
        let collapsed = state.collapsed_endpoints.contains(&endpoint.endpoint_id);
        if skip > 0 {
            skip -= 1;
        } else {
            if active && collapsed {
                buffer.set_style(rect, Style::default().bg(palette.active_row_bg));
            }
            let label = if endpoint.endpoint_id.is_local() {
                "L".to_owned()
            } else {
                (index + 1).to_string()
            };
            let marker = if collapsed { "▸" } else { "▾" };
            put_text(
                buffer,
                rect.x,
                rect.y,
                rect.width.saturating_sub(1),
                &format!("{marker}{label}"),
                Style::default().fg(if endpoint.status == ClientEndpointStatus::Online {
                    palette.text
                } else {
                    palette.overlay0
                }),
            );
            let mut status_badge = Rect::default();
            if !endpoint.endpoint_id.is_local() {
                let (glyph, _, color) = endpoint_status_presentation(endpoint.status, palette);
                let width = display_width(glyph).min(rect.width);
                status_badge = Rect::new(rect.right().saturating_sub(width), rect.y, width, 1);
                put_right_text(
                    buffer,
                    rect,
                    rect.y,
                    glyph,
                    state.machine_diagnostics.badge_style(
                        endpoint,
                        palette,
                        Style::default().fg(color),
                    ),
                );
            }
            hits.machines.push(MachineHit {
                rect,
                status_badge,
                collapse_toggle: Rect::new(rect.x, rect.y, u16::from(rect.width > 1), 1),
                endpoint_id: endpoint.endpoint_id.clone(),
            });
            y = y.saturating_add(1);
        }
        if collapsed {
            continue;
        }
        let Some(snapshot) = endpoint.snapshot.as_deref() else {
            continue;
        };
        for workspace in &snapshot.workspaces {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            if y >= workspace_area.bottom() {
                break;
            }
            let rect = Rect::new(workspace_area.x, y, workspace_area.width, 1);
            let focused = active && workspace.focused;
            let selected = state.selected_workspace_id.is_some_and(|target| {
                target.matches(&endpoint.endpoint_id, &workspace.workspace_id)
            });
            let selection_background = if palette.selection_bg == ratatui::style::Color::Reset {
                palette.active_row_bg
            } else {
                palette.selection_bg
            };
            if selected {
                buffer.set_style(rect, Style::default().bg(selection_background));
            } else if focused {
                buffer.set_style(
                    rect,
                    Style::default().bg(super::sidebar::workspace_active_background(
                        palette,
                        state.selected_workspace_id.is_some(),
                    )),
                );
            }
            let stale = endpoint.status != ClientEndpointStatus::Online;
            let number = format!(" {}", workspace.number);
            let number_width = super::render::display_width(&number).min(rect.width);
            let dim = if stale {
                Modifier::DIM
            } else {
                Modifier::empty()
            };
            put_text(
                buffer,
                rect.x,
                rect.y,
                number_width,
                &number,
                Style::default()
                    .fg(if focused && !stale {
                        palette.text
                    } else {
                        palette.overlay0
                    })
                    .add_modifier(dim),
            );
            let bg_activity = !stale
                && workspace_has_background_activity(
                    snapshot,
                    &workspace.workspace_id,
                    workspace.agent_status,
                );
            put_text(
                buffer,
                rect.x.saturating_add(number_width),
                rect.y,
                rect.width.saturating_sub(number_width),
                if bg_activity {
                    crate::terminal::BACKGROUND_ACTIVITY_ICON
                } else {
                    config.status_icon(workspace.agent_status)
                },
                Style::default()
                    .fg(if stale {
                        palette.overlay0
                    } else if bg_activity {
                        background_status_color(palette)
                    } else {
                        status_color(workspace.agent_status, palette)
                    })
                    .add_modifier(dim),
            );
            hits.workspaces.push(WorkspaceHit {
                rect,
                endpoint_id: endpoint.endpoint_id.clone(),
                workspace_id: workspace.workspace_id.clone(),
                indented: false,
                group_toggle: None,
            });
            y = y.saturating_add(1);
        }
    }
    if let Some(divider_y) = divider_y {
        put_text(
            buffer,
            workspace_area.x,
            divider_y,
            workspace_area.width,
            &"─".repeat(workspace_area.width as usize),
            Style::default().fg(palette.surface_dim),
        );
    }
    super::endpoint_agents::render_collapsed(
        buffer,
        detail_area,
        state.endpoints,
        state.active_endpoint_id,
        config,
        hits,
    );
    hits.sidebar_toggle = if area.is_empty() || workspace_area.width == 0 {
        Rect::default()
    } else {
        Rect::new(
            workspace_area.x + workspace_area.width / 2,
            area.bottom().saturating_sub(1),
            1,
            1,
        )
    };
    put_text(
        buffer,
        hits.sidebar_toggle.x,
        hits.sidebar_toggle.y,
        hits.sidebar_toggle.width,
        "»",
        Style::default().fg(palette.overlay0),
    );
}

pub(super) fn render_expanded(
    buffer: &mut Buffer,
    area: Rect,
    active_snapshot: Option<&ClientShellSnapshot>,
    config: &ClientShellConfig,
    state: &mut ShellRenderState<'_>,
    hits: &mut ShellHitMap,
) {
    let palette = &config.palette;
    super::render::render_sidebar_background(buffer, area, palette);
    hits.sidebar_divider = if area.is_empty() {
        Rect::default()
    } else {
        Rect::new(area.right().saturating_sub(1), area.y, 1, area.height)
    };
    let sections = crate::ui::expanded_sidebar_sections_with_metrics(
        area,
        state.sidebar_section_split,
        state.agents_section_collapsed,
        state.soundboard_collapsed,
        state.pulse_metrics.is_enabled(),
        state.pulse_collapsed,
        state.i9_metrics.enabled,
        state.i9_metrics_collapsed,
        state.m4_metrics.enabled,
        state.m4_metrics_collapsed,
    );
    let workspace_area = sections.workspaces;
    let detail_area = sections.agents;
    let pulse_area = sections.pulse_metrics;
    let i9_area = sections.i9_metrics;
    let m4_area = sections.m4_metrics;
    let soundboard_area = sections.soundboard;
    hits.sidebar_section_divider = if state.agents_section_collapsed || detail_area.height < 3 {
        Rect::default()
    } else {
        Rect::new(detail_area.x, detail_area.y, detail_area.width, 1)
    };
    put_text(
        buffer,
        workspace_area.x,
        workspace_area.y,
        workspace_area.width,
        " machines",
        Style::default()
            .fg(palette.overlay0)
            .add_modifier(Modifier::BOLD),
    );
    if workspace_area.height > 0 && (config.mouse_capture || state.tab_bar_all_machines) {
        let toggle_label = if workspace_area.width >= 20 {
            Some("[all tabs]")
        } else if workspace_area.width >= 15 {
            Some("[all]")
        } else {
            None
        };
        if let Some(label) = toggle_label {
            let width = display_width(label).min(workspace_area.width);
            let rect = Rect::new(
                workspace_area.right().saturating_sub(width),
                workspace_area.y,
                width,
                1,
            );
            let base_style = if state.tab_bar_all_machines {
                Style::default()
                    .fg(palette.accent_foreground())
                    .bg(palette.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(palette.overlay1).bg(palette.surface0)
            };
            let style = if state.tab_bar_scope_toggle_hovered && config.mouse_capture {
                if state.tab_bar_all_machines {
                    base_style.add_modifier(Modifier::REVERSED)
                } else {
                    base_style
                        .bg(palette.active_row_bg)
                        .add_modifier(Modifier::REVERSED)
                }
            } else {
                base_style
            };
            put_text(buffer, rect.x, rect.y, rect.width, label, style);
            if config.mouse_capture {
                hits.tab_bar_scope_toggle = rect;
            }
        }
    }

    let empty_collapsed_groups = HashSet::new();

    enum Row {
        Endpoint(usize),
        Workspace {
            endpoint: usize,
            entry: WorkspaceEntry,
        },
    }
    let mut rows = Vec::new();
    for (endpoint_index, endpoint) in state.endpoints.iter().enumerate() {
        rows.push(Row::Endpoint(endpoint_index));
        if state.collapsed_endpoints.contains(&endpoint.endpoint_id) {
            continue;
        }
        if let Some(snapshot) = endpoint.snapshot.as_deref() {
            let collapsed_groups = collapsed_groups_for_endpoint(state, &endpoint.endpoint_id)
                .unwrap_or(&empty_collapsed_groups);
            rows.extend(
                super::sidebar::workspace_entries(snapshot, collapsed_groups)
                    .into_iter()
                    .map(|entry| Row::Workspace {
                        endpoint: endpoint_index,
                        entry,
                    }),
            );
        }
    }
    let body = Rect::new(
        workspace_area.x,
        workspace_area.y.saturating_add(WORKSPACE_HEADER_ROWS),
        workspace_area.width,
        workspace_area
            .height
            .saturating_sub(WORKSPACE_HEADER_ROWS + 1),
    );
    hits.workspace_body = body;
    let mut prepared_rows = rows
        .iter()
        .map(|row| match row {
            Row::Endpoint(_) => None,
            Row::Workspace { endpoint, entry } => {
                let endpoint = &state.endpoints[*endpoint];
                let collapsed_groups = collapsed_groups_for_endpoint(state, &endpoint.endpoint_id)
                    .unwrap_or(&empty_collapsed_groups);
                endpoint.snapshot.as_deref().and_then(|snapshot| {
                    let workspace = snapshot.workspaces.get(entry.index)?;
                    let status = super::sidebar::displayed_workspace_status(
                        snapshot,
                        workspace,
                        collapsed_groups,
                    );
                    let tokens = super::sidebar::workspace_rows(
                        workspace,
                        status,
                        entry.indented,
                        &config.spaces,
                    );
                    Some((status, tokens))
                })
            }
        })
        .collect::<Vec<_>>();
    let row_heights = prepared_rows
        .iter()
        .map(|prepared| {
            prepared
                .as_ref()
                .map(|(_, tokens)| tokens.len().max(1).min(u16::MAX as usize) as u16)
                .unwrap_or(1)
        })
        .collect::<Vec<_>>();
    let gaps = rows
        .iter()
        .enumerate()
        .map(|(index, row)| match (row, rows.get(index + 1)) {
            (
                Row::Workspace { endpoint, .. },
                Some(Row::Workspace {
                    endpoint: next_endpoint,
                    entry,
                }),
            ) if endpoint == next_endpoint => u16::from(!entry.indented) * config.spaces.row_gap,
            _ => 0,
        })
        .collect::<Vec<_>>();
    let reveal_navigation = !body.is_empty() && std::mem::take(state.reveal_navigation_workspace);
    let reveal_focus = !body.is_empty() && std::mem::take(state.reveal_focused_workspace);
    if reveal_navigation || reveal_focus {
        let selected_row = rows.iter().position(|row| match row {
            Row::Workspace { endpoint, entry } => {
                let endpoint = &state.endpoints[*endpoint];
                endpoint
                    .snapshot
                    .as_deref()
                    .and_then(|snapshot| snapshot.workspaces.get(entry.index))
                    .is_some_and(|workspace| {
                        if reveal_navigation {
                            state.selected_workspace_id.is_some_and(|target| {
                                target.matches(&endpoint.endpoint_id, &workspace.workspace_id)
                            })
                        } else {
                            &endpoint.endpoint_id == state.active_endpoint_id
                                && active_snapshot.is_some_and(|snapshot| {
                                    snapshot.focused_workspace_id.as_deref()
                                        == Some(workspace.workspace_id.as_str())
                                })
                        }
                    })
            }
            Row::Endpoint(_) => false,
        });
        if let Some(selected_row) = selected_row {
            *state.workspace_scroll = super::scroll::list_scroll_start_to_reveal(
                &row_heights,
                &gaps,
                body.height,
                *state.workspace_scroll,
                selected_row,
            );
        }
    }
    let metrics = super::scroll::list_scroll_metrics(
        &row_heights,
        &gaps,
        body.height,
        *state.workspace_scroll,
    );
    hits.workspace_max_scroll = metrics.max_offset_from_bottom;
    hits.workspace_scroll_metrics = Some(metrics);
    *state.workspace_scroll = metrics
        .max_offset_from_bottom
        .saturating_sub(metrics.offset_from_bottom);
    let show_scrollbar = metrics.max_offset_from_bottom > 0 && body.width > 1;
    let content_width = body.width.saturating_sub(u16::from(show_scrollbar));
    let mut y = body.y;
    for (row_index, row) in rows.iter().enumerate().skip(*state.workspace_scroll) {
        match row {
            Row::Endpoint(index) => {
                if y >= body.bottom() {
                    break;
                }
                let endpoint = &state.endpoints[*index];
                let rect = Rect::new(body.x, y, content_width, 1);
                let collapsed = state.collapsed_endpoints.contains(&endpoint.endpoint_id);
                let marker = if collapsed { "▸" } else { "▾" };
                let status_badge = render_endpoint_row(
                    buffer,
                    rect,
                    marker,
                    endpoint,
                    collapsed && &endpoint.endpoint_id == state.active_endpoint_id,
                    state.machine_diagnostics,
                    palette,
                );
                hits.machines.push(MachineHit {
                    rect,
                    status_badge,
                    collapse_toggle: Rect::new(
                        rect.x.saturating_add(1),
                        rect.y,
                        u16::from(rect.width > 1),
                        1,
                    ),
                    endpoint_id: endpoint.endpoint_id.clone(),
                });
                y = y
                    .saturating_add(1)
                    .saturating_add(gaps.get(row_index).copied().unwrap_or(0));
            }
            Row::Workspace { endpoint, entry } => {
                let endpoint = &state.endpoints[*endpoint];
                let Some(snapshot) = endpoint.snapshot.as_deref() else {
                    continue;
                };
                let Some(workspace) = snapshot.workspaces.get(entry.index) else {
                    continue;
                };
                let collapsed_groups = collapsed_groups_for_endpoint(state, &endpoint.endpoint_id)
                    .unwrap_or(&empty_collapsed_groups);
                let Some((status, tokens)) = prepared_rows[row_index].take() else {
                    continue;
                };
                let height = (tokens.len().max(1).min(u16::MAX as usize) as u16).min(body.height);
                if y.saturating_add(height) > body.bottom() {
                    break;
                }
                let rect = Rect::new(body.x, y, content_width, height);
                let nested = Rect::new(
                    rect.x.saturating_add(2),
                    rect.y,
                    rect.width.saturating_sub(2),
                    rect.height,
                );
                let endpoint_active = &endpoint.endpoint_id == state.active_endpoint_id;
                let selected = state.selected_workspace_id.is_some_and(|target| {
                    target.matches(&endpoint.endpoint_id, &workspace.workspace_id)
                });
                let bg_activity =
                    workspace_has_background_activity(snapshot, &workspace.workspace_id, status);
                let (icon, icon_color) = if bg_activity {
                    (
                        crate::terminal::BACKGROUND_ACTIVITY_ICON,
                        background_status_color(palette),
                    )
                } else {
                    (config.status_icon(status), status_color(status, palette))
                };
                super::sidebar::render_workspace_rows(
                    buffer,
                    nested,
                    icon,
                    icon_color,
                    entry,
                    tokens,
                    endpoint_active && workspace.focused,
                    selected,
                    state.selected_workspace_id.is_some(),
                    false,
                    palette,
                );
                if endpoint.status != ClientEndpointStatus::Online {
                    buffer.set_style(
                        rect,
                        Style::default()
                            .fg(palette.overlay0)
                            .add_modifier(Modifier::DIM),
                    );
                }
                let group_toggle = super::sidebar::render_parent_group_toggle(
                    buffer,
                    rect,
                    snapshot,
                    entry.index,
                    collapsed_groups,
                    palette,
                );
                hits.workspaces.push(WorkspaceHit {
                    rect,
                    endpoint_id: endpoint.endpoint_id.clone(),
                    workspace_id: workspace.workspace_id.clone(),
                    indented: entry.indented,
                    group_toggle,
                });
                y = y
                    .saturating_add(height)
                    .saturating_add(gaps.get(row_index).copied().unwrap_or(0));
            }
        }
    }
    if show_scrollbar {
        let track = Rect::new(body.right().saturating_sub(1), body.y, 1, body.height);
        hits.workspace_scrollbar = track;
        super::scroll::render_list_scrollbar(buffer, track, metrics, palette);
    }

    let footer_y = workspace_area.bottom().saturating_sub(1);
    if config.mouse_capture {
        let attention = active_snapshot.is_some_and(super::global_menu::global_menu_attention);
        let menu_width = if attention { 8 } else { 6 }.min(workspace_area.width);
        let new_max_width = workspace_area
            .width
            .saturating_sub(menu_width.saturating_add(1));
        let label = format!(" new · {}", active_endpoint_label(state));
        let new_width = display_width(&label).min(new_max_width);
        hits.new_workspace = Rect::new(
            workspace_area.x,
            footer_y,
            new_width,
            u16::from(workspace_area.height > 0 && new_width > 0),
        );
        if new_width > 0 {
            put_text(
                buffer,
                workspace_area.x,
                footer_y,
                new_width,
                &label,
                Style::default().fg(palette.overlay0),
            );
        }
        hits.global_launcher = Rect::new(
            workspace_area.right().saturating_sub(menu_width),
            footer_y,
            menu_width,
            1,
        );
        put_right_text(
            buffer,
            workspace_area,
            footer_y,
            if attention { "● menu" } else { "menu" },
            Style::default().fg(if attention {
                palette.accent
            } else {
                palette.overlay0
            }),
        );
    }
    super::endpoint_agents::render_expanded(
        buffer,
        detail_area,
        active_snapshot.and_then(|snapshot| snapshot.agent_view_label.as_deref()),
        state.endpoints,
        state.active_endpoint_id,
        config,
        state.agents_section_collapsed,
        state.agents_section_toggle_hovered,
        state.agent_scroll,
        hits,
    );
    super::sidebar::render_soundboard_section(
        buffer,
        soundboard_area,
        config,
        state.soundboard_collapsed,
        state.soundboard_toggle_hovered,
        state.hovered_soundboard_button,
        state.soundboard_pressed,
        pulse_area.is_empty() && i9_area.is_empty() && m4_area.is_empty(),
        hits,
    );
    super::pulse_metrics::render_pulse_section(
        buffer,
        pulse_area,
        state.pulse_metrics,
        config,
        PulseRenderOptions {
            collapsed: state.pulse_collapsed,
            toggle_hovered: state.pulse_toggle_hovered,
            hovered_range: state.hovered_pulse_range,
            use_kitty_canvas: state.use_kitty_pulse_canvas,
            shares_bottom_row: i9_area.is_empty() && m4_area.is_empty(),
        },
        hits,
    );
    super::i9_metrics::render_i9_metrics_section(
        buffer,
        i9_area,
        state.i9_metrics,
        config,
        state.i9_metrics_collapsed,
        state.i9_metrics_toggle_hovered,
        m4_area.is_empty(),
        hits,
    );
    super::m4_metrics::render_m4_metrics_section(
        buffer,
        m4_area,
        state.m4_metrics,
        config,
        state.m4_metrics_collapsed,
        state.m4_metrics_toggle_hovered,
        hits,
    );
    hits.sidebar_toggle = Rect::new(
        area.right().saturating_sub(2),
        area.bottom().saturating_sub(1),
        u16::from(area.width > 1),
        u16::from(area.height > 0),
    );
    put_text(
        buffer,
        hits.sidebar_toggle.x,
        hits.sidebar_toggle.y,
        hits.sidebar_toggle.width,
        "«",
        Style::default().fg(palette.overlay0),
    );
}

fn active_endpoint_label<'a>(state: &'a ShellRenderState<'_>) -> &'a str {
    match state
        .endpoints
        .iter()
        .find(|endpoint| &endpoint.endpoint_id == state.active_endpoint_id)
    {
        Some(endpoint) => endpoint.label.as_str(),
        None => super::local_endpoint_label(),
    }
}

fn render_endpoint_row(
    buffer: &mut Buffer,
    rect: Rect,
    marker: &str,
    endpoint: &ClientShellEndpoint,
    highlighted: bool,
    auth: &super::machine_diagnostics::MachineDiagnostics,
    palette: &Palette,
) -> Rect {
    if highlighted {
        buffer.set_style(rect, Style::default().bg(palette.active_row_bg));
    }
    let (glyph, state, color) = endpoint_status_presentation(endpoint.status, palette);
    let state = if endpoint.status == ClientEndpointStatus::Online {
        ""
    } else {
        state
    };
    let online_disconnect = !auth.required_for(endpoint)
        && !endpoint.endpoint_id.is_local()
        && endpoint.status == ClientEndpointStatus::Online;
    let signal = if auth.required_for(endpoint) {
        "! auth".to_owned()
    } else if endpoint.status == ClientEndpointStatus::Attention {
        "! error".to_owned()
    } else if endpoint.endpoint_id.is_local() {
        String::new()
    } else if endpoint.status == ClientEndpointStatus::Disabled {
        "[connect]".to_owned()
    } else if online_disconnect {
        if rect.width >= 20 {
            format!("[disconnect] {glyph}")
        } else {
            format!("[×] {glyph}")
        }
    } else if state.is_empty() {
        glyph.to_owned()
    } else {
        format!("{glyph} {state}")
    };
    let signal_width = display_width(&signal).min(rect.width);
    put_text(
        buffer,
        rect.x,
        rect.y,
        rect.width.saturating_sub(signal_width.saturating_add(1)),
        &format!(" {marker} {}", endpoint.label),
        Style::default()
            .fg(
                if matches!(endpoint.status, ClientEndpointStatus::Disabled) {
                    palette.overlay0
                } else {
                    palette.subtext0
                },
            )
            .add_modifier(Modifier::BOLD),
    );
    let badge_rect = Rect::new(
        rect.right().saturating_sub(signal_width),
        rect.y,
        signal_width,
        1,
    );
    if online_disconnect {
        let label_style =
            auth.badge_style(endpoint, palette, Style::default().fg(palette.subtext0));
        let glyph_style = auth.badge_style(endpoint, palette, Style::default().fg(color));
        let glyph_width = display_width(glyph).min(signal_width);
        let prefix_width = signal_width.saturating_sub(glyph_width);
        put_text(
            buffer,
            badge_rect.x,
            badge_rect.y,
            signal_width,
            &signal,
            label_style,
        );
        if glyph_width > 0 {
            put_text(
                buffer,
                badge_rect.x.saturating_add(prefix_width),
                badge_rect.y,
                glyph_width,
                glyph,
                glyph_style,
            );
        }
    } else {
        put_right_text(
            buffer,
            rect,
            rect.y,
            &signal,
            auth.badge_style(endpoint, palette, Style::default().fg(color)),
        );
    }
    badge_rect
}
