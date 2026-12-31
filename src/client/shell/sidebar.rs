use super::*;
use ratatui::{
    text::Line,
    widgets::{Paragraph, Widget},
};

fn workspace_selection_background(palette: &Palette) -> ratatui::style::Color {
    if palette.selection_bg == ratatui::style::Color::Reset {
        palette.active_row_bg
    } else {
        palette.selection_bg
    }
}

pub(in crate::client::shell) fn workspace_active_background(
    palette: &Palette,
    navigating: bool,
) -> ratatui::style::Color {
    // The fallback cursor shares the active-row color; only fill the cursor while navigating.
    if navigating && palette.selection_bg == ratatui::style::Color::Reset {
        palette.sidebar_bg
    } else {
        palette.active_row_bg
    }
}

pub(in crate::client::shell) fn collapsed_sidebar_sections(
    area: Rect,
    agents_collapsed: bool,
) -> (Rect, Option<u16>, Rect) {
    let content = Rect::new(area.x, area.y, area.width.saturating_sub(1), area.height);
    if content.is_empty() {
        return (Rect::default(), None, Rect::default());
    }
    if agents_collapsed || content.height < 7 {
        let workspace_height = content.height.saturating_sub(1);
        return (
            Rect::new(content.x, content.y, content.width, workspace_height),
            None,
            Rect::default(),
        );
    }
    let workspace_height = content.height.div_ceil(2);
    let divider_y = content.y + workspace_height;
    let detail_height = content.height.saturating_sub(workspace_height + 1);
    (
        Rect::new(content.x, content.y, content.width, workspace_height),
        Some(divider_y),
        Rect::new(content.x, divider_y + 1, content.width, detail_height),
    )
}

pub(crate) fn render_collapsed_sidebar(
    buffer: &mut Buffer,
    area: Rect,
    snapshot: &ClientShellSnapshot,
    config: &ClientShellConfig,
    selected_workspace_id: Option<&str>,
    agents_collapsed: bool,
    hits: &mut ShellHitMap,
) {
    let palette = &config.palette;
    let selection_background = workspace_selection_background(palette);
    let active_background = workspace_active_background(palette, selected_workspace_id.is_some());
    render_sidebar_background(buffer, area, palette);
    let (workspace_area, divider_y, detail_area) =
        collapsed_sidebar_sections(area, agents_collapsed);
    for (index, workspace) in snapshot
        .workspaces
        .iter()
        .take(workspace_area.height as usize)
        .enumerate()
    {
        let rect = Rect::new(
            workspace_area.x,
            workspace_area.y + index as u16,
            workspace_area.width,
            1,
        );
        let selected = selected_workspace_id == Some(workspace.workspace_id.as_str());
        if selected {
            buffer.set_style(rect, Style::default().bg(selection_background));
        } else if workspace.focused {
            buffer.set_style(rect, Style::default().bg(active_background));
        }
        let number_style = if selected {
            Style::default()
                .fg(palette.overlay1)
                .bg(selection_background)
        } else if workspace.focused {
            Style::default().fg(palette.text).bg(active_background)
        } else {
            Style::default().fg(palette.overlay0)
        };
        put_text(
            buffer,
            rect.x,
            rect.y,
            rect.width.min(2),
            &format!("{:<2}", index + 1),
            number_style,
        );
        let status = workspace.agent_status;
        let bg_activity =
            workspace_has_background_activity(snapshot, &workspace.workspace_id, status);
        put_text(
            buffer,
            rect.x.saturating_add(2),
            rect.y,
            rect.width.saturating_sub(2),
            if bg_activity {
                crate::terminal::BACKGROUND_ACTIVITY_ICON
            } else {
                config.status_icon(status)
            },
            Style::default().fg(if bg_activity {
                background_status_color(palette)
            } else {
                status_color(status, palette)
            }),
        );
        hits.workspaces.push(WorkspaceHit {
            rect,
            endpoint_id: ClientEndpointId::Local,
            workspace_id: workspace.workspace_id.clone(),
            indented: false,
            group_toggle: None,
        });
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

    let detail_content = Rect::new(
        detail_area.x,
        detail_area.y,
        detail_area.width,
        detail_area.height.saturating_sub(1),
    );
    for (index, pane_id) in super::ordered_agent_pane_ids(snapshot, config.agent_panel_sort)
        .into_iter()
        .take(detail_content.height as usize)
        .enumerate()
    {
        let Some(agent) = snapshot
            .agents
            .iter()
            .find(|agent| agent.pane_id == pane_id)
        else {
            continue;
        };
        let rect = Rect::new(
            detail_content.x,
            detail_content.y + index as u16,
            detail_content.width,
            1,
        );
        if agent.focused {
            buffer.set_style(rect, Style::default().bg(palette.active_row_bg));
        }
        put_text(
            buffer,
            rect.x,
            rect.y,
            rect.width.min(2),
            &format!("{:<2}", index + 1),
            Style::default().fg(if agent.focused {
                palette.text
            } else {
                palette.overlay0
            }),
        );
        let bg_activity = agent_has_background_activity(agent);
        put_text(
            buffer,
            rect.x.saturating_add(2),
            rect.y,
            rect.width.saturating_sub(2),
            if bg_activity {
                crate::terminal::BACKGROUND_ACTIVITY_ICON
            } else {
                config.status_icon(agent.agent_status)
            },
            Style::default().fg(if bg_activity {
                background_status_color(palette)
            } else {
                status_color(agent.agent_status, palette)
            }),
        );
        hits.agents.push((rect, pane_id));
    }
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
        if super::super::global_menu::global_menu_attention(snapshot) {
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(palette.overlay0)
        },
    );
}

pub(crate) fn render_sidebar(
    buffer: &mut Buffer,
    area: Rect,
    snapshot: &ClientShellSnapshot,
    config: &ClientShellConfig,
    state: &mut ShellRenderState<'_>,
    hits: &mut ShellHitMap,
) {
    let palette = &config.palette;
    render_sidebar_background(buffer, area, palette);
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
        " spaces",
        Style::default()
            .fg(palette.overlay0)
            .add_modifier(Modifier::BOLD),
    );

    let entries = workspace_entries(snapshot, state.collapsed_groups);
    let body = Rect::new(
        workspace_area.x,
        workspace_area.y.saturating_add(WORKSPACE_HEADER_ROWS),
        workspace_area.width,
        workspace_area
            .height
            .saturating_sub(WORKSPACE_HEADER_ROWS + 1),
    );
    hits.workspace_body = body;
    let mut prepared = entries
        .iter()
        .map(|entry| {
            snapshot.workspaces.get(entry.index).map(|workspace| {
                let status =
                    displayed_workspace_status(snapshot, workspace, state.collapsed_groups);
                let rows = workspace_rows(workspace, status, entry.indented, &config.spaces);
                (status, rows)
            })
        })
        .collect::<Vec<_>>();
    let row_heights = prepared
        .iter()
        .map(|item| {
            item.as_ref()
                .map(|(_, rows)| rows.len().max(1).min(u16::MAX as usize) as u16)
                .unwrap_or(1)
        })
        .collect::<Vec<_>>();
    let gaps = entries
        .iter()
        .enumerate()
        .map(|(index, _)| {
            entries
                .get(index + 1)
                .map_or(0, |next| u16::from(!next.indented) * config.spaces.row_gap)
        })
        .collect::<Vec<_>>();
    let mut metrics = super::scroll::list_scroll_metrics(
        &row_heights,
        &gaps,
        body.height,
        *state.workspace_scroll,
    );
    if !body.is_empty() && std::mem::take(state.reveal_focused_workspace) {
        if let Some(target) = entries
            .iter()
            .position(|entry| snapshot.workspaces[entry.index].focused)
        {
            *state.workspace_scroll = super::scroll::list_scroll_start_to_reveal(
                &row_heights,
                &gaps,
                body.height,
                *state.workspace_scroll,
                target,
            );
            metrics = super::scroll::list_scroll_metrics(
                &row_heights,
                &gaps,
                body.height,
                *state.workspace_scroll,
            );
        }
    }
    hits.workspace_max_scroll = metrics.max_offset_from_bottom;
    hits.workspace_scroll_metrics = Some(metrics);
    *state.workspace_scroll = metrics
        .max_offset_from_bottom
        .saturating_sub(metrics.offset_from_bottom);
    let show_scrollbar = metrics.max_offset_from_bottom > 0 && body.width > 1;
    let content_width = body.width.saturating_sub(u16::from(show_scrollbar));
    let mut y = body.y;
    for (entry_position, entry) in entries.iter().enumerate().skip(*state.workspace_scroll) {
        let Some(workspace) = snapshot.workspaces.get(entry.index) else {
            continue;
        };
        let Some((status, rows)) = prepared[entry_position].take() else {
            continue;
        };
        let row_height = (rows.len().max(1).min(u16::MAX as usize) as u16).min(body.height);
        if y.saturating_add(row_height) > body.bottom() {
            break;
        }
        let rect = Rect::new(body.x, y, content_width, row_height);
        let selected = state.selected_workspace_id.is_some_and(|target| {
            target.matches(state.active_endpoint_id, &workspace.workspace_id)
        });
        let dragged = state.dragged_workspace_id == Some(workspace.workspace_id.as_str());
        if selected {
            buffer.set_style(rect, Style::default().bg(palette.selection_bg));
        } else if dragged {
            buffer.set_style(rect, Style::default().bg(palette.surface1));
        } else if workspace.focused {
            buffer.set_style(rect, Style::default().bg(palette.active_row_bg));
        }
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
        render_workspace_rows(
            buffer,
            rect,
            icon,
            icon_color,
            entry,
            rows,
            workspace.focused,
            selected,
            state.selected_workspace_id.is_some(),
            dragged,
            palette,
        );
        let group_toggle = render_parent_group_toggle(
            buffer,
            rect,
            snapshot,
            entry.index,
            state.collapsed_groups,
            palette,
        );
        hits.workspaces.push(WorkspaceHit {
            rect,
            endpoint_id: ClientEndpointId::Local,
            workspace_id: workspace.workspace_id.clone(),
            indented: entry.indented,
            group_toggle,
        });
        let gap = entries
            .get(entry_position + 1)
            .map_or(0, |next| u16::from(!next.indented) * config.spaces.row_gap);
        y = y.saturating_add(row_height + gap);
    }

    if show_scrollbar {
        let track = Rect::new(body.right().saturating_sub(1), body.y, 1, body.height);
        hits.workspace_scrollbar = track;
        super::scroll::render_list_scrollbar(buffer, track, metrics, palette);
    }

    if let Some(row) = state.workspace_drop_indicator_row.filter(|row| {
        *row >= workspace_area.y.saturating_add(1)
            && *row < workspace_area.bottom().saturating_sub(1)
    }) {
        put_text(
            buffer,
            body.x,
            row,
            body.width,
            &"─".repeat(body.width as usize),
            Style::default().fg(palette.accent),
        );
    }

    let footer_y = workspace_area.bottom().saturating_sub(1);
    if config.mouse_capture {
        hits.new_workspace = Rect::new(
            workspace_area.x,
            footer_y,
            5.min(workspace_area.width),
            u16::from(workspace_area.height > 0),
        );
        put_text(
            buffer,
            workspace_area.x,
            footer_y,
            workspace_area.width,
            " new",
            Style::default().fg(palette.overlay0),
        );
        let attention = super::super::global_menu::global_menu_attention(snapshot);
        let launcher_width = if attention { 8 } else { 6 }.min(workspace_area.width);
        hits.global_launcher = Rect::new(
            workspace_area.right().saturating_sub(launcher_width),
            footer_y,
            launcher_width,
            1,
        );
        if attention {
            let start_x = workspace_area.right().saturating_sub(6);
            put_text(
                buffer,
                start_x,
                footer_y,
                2,
                "● ",
                Style::default()
                    .fg(palette.accent)
                    .add_modifier(Modifier::BOLD),
            );
            put_text(
                buffer,
                start_x.saturating_add(2),
                footer_y,
                4,
                "menu",
                Style::default().fg(palette.overlay0),
            );
        } else {
            put_right_text(
                buffer,
                workspace_area,
                footer_y,
                "menu",
                Style::default().fg(palette.overlay0),
            );
        }
    }

    super::render_agent_panel(
        buffer,
        detail_area,
        snapshot,
        config,
        state.agents_section_collapsed,
        state.agents_section_toggle_hovered,
        state.agent_scroll,
        hits,
    );
    render_soundboard_section(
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
    super::super::pulse_metrics::render_pulse_section(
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
    super::super::i9_metrics::render_i9_metrics_section(
        buffer,
        i9_area,
        state.i9_metrics,
        config,
        state.i9_metrics_collapsed,
        state.i9_metrics_toggle_hovered,
        m4_area.is_empty(),
        hits,
    );
    super::super::m4_metrics::render_m4_metrics_section(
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

fn soundboard_pad_parts(
    sound: crate::sound::SoundboardSound,
    width: u16,
) -> (&'static str, &'static str) {
    match sound {
        crate::sound::SoundboardSound::DivineOrb => {
            if width >= 10 {
                ("✦", " divine")
            } else if width >= 6 {
                ("✦", " orb")
            } else if width >= 4 {
                ("✦", "orb")
            } else {
                ("✦", "")
            }
        }
        crate::sound::SoundboardSound::CrystalTap => {
            if width >= 10 {
                ("◇", " crystal")
            } else if width >= 6 {
                ("◇", " tap")
            } else if width >= 4 {
                ("◇", "tap")
            } else {
                ("◇", "")
            }
        }
        crate::sound::SoundboardSound::TradeWoop => {
            if width >= 10 {
                ("◈", " trade")
            } else if width >= 7 {
                ("◈", " woop")
            } else if width >= 5 {
                ("◈", "woop")
            } else if width >= 4 {
                ("◈", "wop")
            } else {
                ("◈", "")
            }
        }
        crate::sound::SoundboardSound::DivineTink => {
            if width >= 10 {
                ("★", " mirror")
            } else if width >= 6 {
                ("★", " tink")
            } else if width >= 5 {
                ("★", "tink")
            } else if width >= 4 {
                ("★", "tnk")
            } else {
                ("★", "")
            }
        }
        crate::sound::SoundboardSound::CurrencyBell => {
            if width >= 11 {
                ("◆", " currency")
            } else if width >= 6 {
                ("◆", " bell")
            } else if width >= 5 {
                ("◆", "bell")
            } else if width >= 4 {
                ("◆", "bel")
            } else {
                ("◆", "")
            }
        }
        crate::sound::SoundboardSound::CrispChime => {
            if width >= 10 {
                ("❖", " crisp")
            } else if width >= 7 {
                ("❖", " chime")
            } else if width >= 6 {
                ("❖", "chime")
            } else if width >= 4 {
                ("❖", "chm")
            } else {
                ("❖", "")
            }
        }
        crate::sound::SoundboardSound::CrystalResonance => {
            if width >= 12 {
                ("✧", " resonance")
            } else if width >= 9 {
                ("✧", " crystal")
            } else if width >= 6 {
                ("✧", " res")
            } else {
                ("✧", "")
            }
        }
        crate::sound::SoundboardSound::CrystalChord => {
            if width >= 8 {
                ("♪", " chord")
            } else if width >= 6 {
                ("♪", " chd")
            } else {
                ("♪", "")
            }
        }
    }
}

fn render_soundboard_pad(
    buffer: &mut Buffer,
    rect: Rect,
    sound: crate::sound::SoundboardSound,
    hovered: bool,
    pressed: bool,
    palette: &Palette,
) {
    const UPPER_HALF: &str = "▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀";
    const LOWER_HALF: &str = "▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄";

    let accent = match sound {
        crate::sound::SoundboardSound::DivineOrb => palette.yellow,
        crate::sound::SoundboardSound::CrystalTap => palette.blue,
        crate::sound::SoundboardSound::TradeWoop => palette.green,
        crate::sound::SoundboardSound::DivineTink => palette.red,
        crate::sound::SoundboardSound::CurrencyBell => palette.peach,
        crate::sound::SoundboardSound::CrispChime => palette.teal,
        crate::sound::SoundboardSound::CrystalResonance => palette.text,
        crate::sound::SoundboardSound::CrystalChord => palette.accent,
    };
    let (icon, label) = soundboard_pad_parts(sound, rect.width);
    let icon_w = display_width(icon);
    let label_w = display_width(label);
    let content_w = icon_w.saturating_add(label_w).min(rect.width);
    let left_pad = rect.width.saturating_sub(content_w) / 2;

    let fill_row = |buf: &mut Buffer, y: u16, chunk: &str, style: Style| {
        let mut cx = rect.x;
        let mut rem = rect.width;
        while rem > 0 {
            let step = rem.min(64);
            put_text(buf, cx, y, step, chunk, style);
            cx = cx.saturating_add(step);
            rem = rem.saturating_sub(step);
        }
    };

    if pressed {
        fill_row(
            buffer,
            rect.y,
            LOWER_HALF,
            Style::default().fg(accent).bg(palette.sidebar_bg),
        );
        let face_y = rect.y + 1;
        let face_rect = Rect::new(rect.x, face_y, rect.width, 1);
        let face_style = Style::default()
            .fg(palette.fill_foreground())
            .bg(accent)
            .add_modifier(Modifier::BOLD);
        buffer.set_style(face_rect, face_style);
        let text_x = rect.x.saturating_add(left_pad);
        put_text(buffer, text_x, face_y, icon_w, icon, face_style);
        if label_w > 0 {
            put_text(
                buffer,
                text_x.saturating_add(icon_w),
                face_y,
                rect.right().saturating_sub(text_x.saturating_add(icon_w)),
                label,
                face_style,
            );
        }
    } else {
        let face_bg = if hovered {
            palette.surface1
        } else {
            palette.surface0
        };
        let face_rect = Rect::new(rect.x, rect.y, rect.width, 1);
        buffer.set_style(face_rect, Style::default().fg(palette.text).bg(face_bg));
        let text_x = rect.x.saturating_add(left_pad);
        let icon_style = Style::default()
            .fg(accent)
            .bg(face_bg)
            .add_modifier(Modifier::BOLD);
        let label_style = if hovered {
            Style::default()
                .fg(palette.text)
                .bg(face_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(palette.subtext0).bg(face_bg)
        };
        put_text(buffer, text_x, rect.y, icon_w, icon, icon_style);
        if label_w > 0 {
            put_text(
                buffer,
                text_x.saturating_add(icon_w),
                rect.y,
                rect.right().saturating_sub(text_x.saturating_add(icon_w)),
                label,
                label_style,
            );
        }
        let lip_fg = if hovered { accent } else { palette.surface1 };
        fill_row(
            buffer,
            rect.y + 1,
            UPPER_HALF,
            Style::default().fg(lip_fg).bg(palette.sidebar_bg),
        );
    }
}

pub(in crate::client::shell) fn render_soundboard_section(
    buffer: &mut Buffer,
    area: Rect,
    config: &ClientShellConfig,
    collapsed: bool,
    toggle_hovered: bool,
    hovered_button: Option<usize>,
    pressed: [bool; crate::sound::SoundboardSound::COUNT],
    shares_bottom_row: bool,
    hits: &mut ShellHitMap,
) {
    hits.soundboard_section_toggle = Rect::default();
    hits.soundboard_buttons = [None; crate::sound::SoundboardSound::COUNT];
    if area.height < 2 || area.width < 12 {
        return;
    }
    let palette = &config.palette;
    const RULE_CHUNK: &str = "────────────────────────────────────────────────────────────────";
    let mut rx = area.x;
    let mut remaining = area.width;
    let rule_style = Style::default().fg(palette.surface_dim);
    while remaining > 0 {
        let step = remaining.min(64);
        put_text(buffer, rx, area.y, step, RULE_CHUNK, rule_style);
        rx = rx.saturating_add(step);
        remaining = remaining.saturating_sub(step);
    }

    let header_y = area.y + 1;
    let right_limit = if area.height == 2 && shares_bottom_row {
        area.width.saturating_sub(2)
    } else {
        area.width
    };
    if config.mouse_capture || collapsed {
        let hovered = toggle_hovered && config.mouse_capture;
        if hovered {
            let label = if collapsed {
                " ▸ chimes "
            } else {
                " ▾ chimes "
            };
            let width = 10u16.min(right_limit);
            put_text(
                buffer,
                area.x,
                header_y,
                width,
                label,
                Style::default()
                    .fg(palette.text)
                    .bg(palette.surface0)
                    .add_modifier(Modifier::BOLD),
            );
            hits.soundboard_section_toggle = Rect::new(area.x, header_y, width, 1);
        } else {
            let marker = if collapsed { " ▸" } else { " ▾" };
            let width = 9u16.min(right_limit);
            if width >= 2 {
                put_text(
                    buffer,
                    area.x,
                    header_y,
                    2,
                    marker,
                    Style::default()
                        .fg(palette.overlay1)
                        .add_modifier(Modifier::BOLD),
                );
                put_text(
                    buffer,
                    area.x.saturating_add(2),
                    header_y,
                    width.saturating_sub(2),
                    " chimes",
                    Style::default()
                        .fg(palette.overlay0)
                        .add_modifier(Modifier::BOLD),
                );
            } else {
                put_text(
                    buffer,
                    area.x,
                    header_y,
                    width,
                    if collapsed {
                        " ▸ chimes"
                    } else {
                        " ▾ chimes"
                    },
                    Style::default()
                        .fg(palette.overlay0)
                        .add_modifier(Modifier::BOLD),
                );
            }
            if config.mouse_capture {
                hits.soundboard_section_toggle = Rect::new(area.x, header_y, width, 1);
            }
        }
    } else {
        put_text(
            buffer,
            area.x,
            header_y,
            right_limit,
            " chimes",
            Style::default()
                .fg(palette.overlay0)
                .add_modifier(Modifier::BOLD),
        );
    }

    if collapsed || area.height < 8 {
        return;
    }

    let start_x = area.x.saturating_add(1);
    let top_total = area.width.saturating_sub(1);
    if top_total < 9 {
        return;
    }
    let top_avail = top_total.saturating_sub(2);
    let w0 = top_avail / 3;
    let w1 = (top_avail - w0) / 2;
    let w2 = top_avail - w0 - w1;

    let bottom_total = if shares_bottom_row {
        area.width.saturating_sub(3)
    } else {
        top_total
    };
    if bottom_total < 7 {
        return;
    }
    let bottom_avail = bottom_total.saturating_sub(1);
    let w3 = bottom_avail / 2;
    let w4 = bottom_avail - w3;

    let row0_y = area.y + 2;
    let row1_y = area.y + 4;
    let row2_y = area.y + 6;
    let rects = [
        Rect::new(start_x, row0_y, w0, 2),
        Rect::new(start_x + w0 + 1, row0_y, w1, 2),
        Rect::new(start_x + w0 + 1 + w1 + 1, row0_y, w2, 2),
        Rect::new(start_x, row1_y, w0, 2),
        Rect::new(start_x + w0 + 1, row1_y, w1, 2),
        Rect::new(start_x + w0 + 1 + w1 + 1, row1_y, w2, 2),
        Rect::new(start_x, row2_y, w3, 2),
        Rect::new(start_x + w3 + 1, row2_y, w4, 2),
    ];

    for (index, (&sound, rect)) in crate::sound::SoundboardSound::ALL
        .iter()
        .zip(rects)
        .enumerate()
    {
        if rect.width == 0 {
            continue;
        }
        render_soundboard_pad(
            buffer,
            rect,
            sound,
            hovered_button == Some(index) && config.mouse_capture,
            pressed[index],
            palette,
        );
        if config.mouse_capture {
            hits.soundboard_buttons[index] = Some((rect, sound));
        }
    }
}

pub(crate) fn workspace_entries(
    snapshot: &ClientShellSnapshot,
    collapsed_groups: &HashSet<String>,
) -> Vec<WorkspaceEntry> {
    let mut members = HashMap::<&str, Vec<usize>>::new();
    for (index, workspace) in snapshot.workspaces.iter().enumerate() {
        if let Some(worktree) = &workspace.worktree {
            members.entry(&worktree.key).or_default().push(index);
        }
    }
    let grouped = members
        .iter()
        .filter(|(_, indices)| {
            indices.iter().any(|index| {
                snapshot.workspaces[*index]
                    .worktree
                    .as_ref()
                    .is_some_and(|worktree| worktree.is_linked_worktree)
            }) && indices.iter().any(|index| {
                snapshot.workspaces[*index]
                    .worktree
                    .as_ref()
                    .is_some_and(|worktree| !worktree.is_linked_worktree)
            })
        })
        .map(|(key, _)| *key)
        .collect::<HashSet<_>>();
    let mut emitted = HashSet::<&str>::new();
    let mut entries = Vec::new();
    for (index, workspace) in snapshot.workspaces.iter().enumerate() {
        let Some(worktree) = workspace
            .worktree
            .as_ref()
            .filter(|worktree| grouped.contains(worktree.key.as_str()))
        else {
            entries.push(WorkspaceEntry {
                index,
                indented: false,
                last_child: false,
            });
            continue;
        };
        if !emitted.insert(&worktree.key) {
            continue;
        }
        let Some(group_members) = members.get(worktree.key.as_str()) else {
            continue;
        };
        for parent in group_members.iter().copied().filter(|member| {
            snapshot.workspaces[*member]
                .worktree
                .as_ref()
                .is_some_and(|worktree| !worktree.is_linked_worktree)
        }) {
            entries.push(WorkspaceEntry {
                index: parent,
                indented: false,
                last_child: false,
            });
        }
        if collapsed_groups.contains(&worktree.key) {
            if let Some(active) = group_members.iter().copied().find(|member| {
                let workspace = &snapshot.workspaces[*member];
                workspace.focused
                    && workspace
                        .worktree
                        .as_ref()
                        .is_some_and(|worktree| worktree.is_linked_worktree)
            }) {
                entries.push(WorkspaceEntry {
                    index: active,
                    indented: true,
                    last_child: true,
                });
            }
            continue;
        }
        let children = group_members
            .iter()
            .copied()
            .filter(|member| {
                snapshot.workspaces[*member]
                    .worktree
                    .as_ref()
                    .is_some_and(|worktree| worktree.is_linked_worktree)
            })
            .collect::<Vec<_>>();
        for (child_index, child) in children.iter().enumerate() {
            entries.push(WorkspaceEntry {
                index: *child,
                indented: true,
                last_child: child_index + 1 == children.len(),
            });
        }
    }
    entries
}

fn parent_group_key(snapshot: &ClientShellSnapshot, index: usize) -> Option<String> {
    let workspace = snapshot.workspaces.get(index)?;
    let worktree = workspace.worktree.as_ref()?;
    if worktree.is_linked_worktree {
        return None;
    }
    snapshot
        .workspaces
        .iter()
        .any(|candidate| {
            candidate.worktree.as_ref().is_some_and(|candidate| {
                candidate.key == worktree.key && candidate.is_linked_worktree
            })
        })
        .then(|| worktree.key.clone())
}

pub(in crate::client::shell) fn workspace_close_is_group(
    snapshot: &ClientShellSnapshot,
    workspace: &ClientShellWorkspace,
) -> bool {
    let Some(worktree) = workspace
        .worktree
        .as_ref()
        .filter(|worktree| !worktree.is_linked_worktree)
    else {
        return false;
    };
    let mut has_child = false;
    for member in &snapshot.workspaces {
        if member.workspace_id == workspace.workspace_id {
            continue;
        }
        if let Some(candidate) = member
            .worktree
            .as_ref()
            .filter(|candidate| candidate.key == worktree.key)
        {
            if !candidate.is_linked_worktree {
                return false;
            }
            has_child = true;
        }
    }
    has_child
}

pub(in crate::client::shell) fn render_parent_group_toggle(
    buffer: &mut Buffer,
    workspace_rect: Rect,
    snapshot: &ClientShellSnapshot,
    workspace_index: usize,
    collapsed_groups: &HashSet<String>,
    palette: &Palette,
) -> Option<(Rect, String)> {
    let key = parent_group_key(snapshot, workspace_index)?;
    let toggle = Rect::new(
        workspace_rect.right().saturating_sub(1),
        workspace_rect.y,
        1,
        1,
    );
    put_text(
        buffer,
        toggle.x,
        toggle.y,
        toggle.width,
        if collapsed_groups.contains(&key) {
            "▸"
        } else {
            "▾"
        },
        Style::default().fg(palette.accent),
    );
    Some((toggle, key))
}

pub(in crate::client::shell) fn displayed_workspace_status(
    snapshot: &ClientShellSnapshot,
    workspace: &ClientShellWorkspace,
    collapsed_groups: &HashSet<String>,
) -> crate::api::schema::AgentStatus {
    let Some(worktree) = workspace
        .worktree
        .as_ref()
        .filter(|worktree| !worktree.is_linked_worktree)
    else {
        return workspace.agent_status;
    };
    if !collapsed_groups.contains(&worktree.key) {
        return workspace.agent_status;
    }
    snapshot
        .workspaces
        .iter()
        .filter(|candidate| {
            candidate.worktree.as_ref().is_some_and(|member| {
                member.key == worktree.key
                    && (member.is_linked_worktree
                        || candidate.workspace_id == workspace.workspace_id)
            })
        })
        .map(|candidate| candidate.agent_status)
        .max_by_key(|status| status_priority(*status))
        .unwrap_or(workspace.agent_status)
}

pub(in crate::client::shell) fn workspace_rows(
    workspace: &ClientShellWorkspace,
    status: crate::api::schema::AgentStatus,
    indented: bool,
    config: &SpacesSidebarConfig,
) -> Vec<Vec<crate::ui::ResolvedToken>> {
    let label = if indented && !workspace.custom_label {
        workspace
            .branch
            .as_deref()
            .and_then(|branch| branch.strip_prefix("worktree/").or(Some(branch)))
            .unwrap_or(&workspace.label)
    } else {
        &workspace.label
    };
    crate::ui::sidebar_space_rows(
        config,
        crate::ui::SpaceTokenContext {
            workspace: label,
            branch: workspace.branch.as_deref(),
            state_text: status_text(status),
            ahead_behind: workspace.git_ahead_behind,
            tokens: &workspace.tokens,
            suppress_git_details: indented,
        },
    )
}

pub(in crate::client::shell) fn render_workspace_rows(
    buffer: &mut Buffer,
    area: Rect,
    icon: &str,
    icon_color: ratatui::style::Color,
    entry: &WorkspaceEntry,
    rows: Vec<Vec<crate::ui::ResolvedToken>>,
    focused: bool,
    selected: bool,
    navigating: bool,
    dragged: bool,
    palette: &Palette,
) {
    for (row_index, row) in rows.iter().enumerate() {
        let y = area.y + row_index as u16;
        if y >= area.bottom() {
            break;
        }
        let mut x = area.x;
        if entry.indented {
            let prefix = if row_index == 0 {
                if entry.last_child {
                    "   └─ "
                } else {
                    "   ├─ "
                }
            } else if entry.last_child {
                "        "
            } else {
                "   │    "
            };
            x = put_segment(
                buffer,
                x,
                y,
                area.right(),
                prefix,
                Style::default().fg(palette.overlay0),
            );
        } else if row_index == 0 {
            x = x.saturating_add(1);
        } else {
            x = x.saturating_add(3);
        }
        let highlighted = focused || dragged;
        let workspace_style = Style::default()
            .fg(if highlighted {
                palette.text
            } else {
                palette.subtext0
            })
            .add_modifier(if highlighted {
                Modifier::BOLD
            } else {
                Modifier::empty()
            });
        let secondary_style = Style::default().fg(if focused {
            palette.mauve
        } else {
            palette.overlay0
        });
        let spans = crate::ui::resolved_token_spans(
            row,
            (icon, Style::default().fg(icon_color)),
            Style::default().fg(icon_color),
            workspace_style,
            secondary_style,
            Style::default().fg(palette.overlay1),
            palette,
            area.right().saturating_sub(2).saturating_sub(x) as usize,
        );
        Paragraph::new(Line::from(spans)).render(
            Rect::new(x, y, area.right().saturating_sub(2).saturating_sub(x), 1),
            buffer,
        );
    }

    let background = if selected {
        Some(workspace_selection_background(palette))
    } else if dragged {
        Some(palette.surface1)
    } else if focused {
        Some(workspace_active_background(palette, navigating))
    } else {
        None
    };
    if let Some(background) = background {
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                buffer[(x, y)].set_bg(background);
            }
        }
    }
}
