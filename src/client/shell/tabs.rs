use super::*;

const ACTIVE_TAB_BG_COLOR: ratatui::style::Color = ratatui::style::Color::Rgb(0x00, 0x00, 0x00);
const LOCAL_TAB_HEADING_COLOR: ratatui::style::Color = ratatui::style::Color::Rgb(0xff, 0xff, 0xff);
const REMOTE_TAB_HEADING_COLOR: ratatui::style::Color =
    ratatui::style::Color::Rgb(0xfe, 0xf0, 0x8a);
const REMOTE_TAB_HEADING_LIGHT_BG_COLOR: ratatui::style::Color =
    ratatui::style::Color::Rgb(0x85, 0x4d, 0x0e);
const ACTIVE_TAB_SUBTITLE_COLOR: ratatui::style::Color =
    ratatui::style::Color::Rgb(0x88, 0x88, 0x88);
const INACTIVE_TAB_SUBTITLE_DARK_BG_COLOR: ratatui::style::Color =
    ratatui::style::Color::Rgb(0x8a, 0x8a, 0x92);
const INACTIVE_TAB_SUBTITLE_LIGHT_BG_COLOR: ratatui::style::Color =
    ratatui::style::Color::Rgb(0x52, 0x52, 0x5b);

fn decimal_digit_count(mut n: usize) -> u16 {
    let mut count = 1u16;
    while n >= 10 {
        n /= 10;
        count += 1;
    }
    count
}

fn is_light_color(color: ratatui::style::Color) -> bool {
    match color {
        ratatui::style::Color::Rgb(r, g, b) => {
            u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 >= 128_000
        }
        ratatui::style::Color::White
        | ratatui::style::Color::Gray
        | ratatui::style::Color::Yellow
        | ratatui::style::Color::LightYellow
        | ratatui::style::Color::LightGreen
        | ratatui::style::Color::LightCyan
        | ratatui::style::Color::LightMagenta
        | ratatui::style::Color::LightRed
        | ratatui::style::Color::LightBlue => true,
        _ => false,
    }
}

fn tab_endpoint_styles(base: Style, focused: bool, remote: bool, enabled: bool) -> (Style, Style) {
    if !enabled {
        return (base, base);
    }
    if focused {
        let body = base.bg(ACTIVE_TAB_BG_COLOR).fg(LOCAL_TAB_HEADING_COLOR);
        let heading_fg = if remote {
            REMOTE_TAB_HEADING_COLOR
        } else {
            LOCAL_TAB_HEADING_COLOR
        };
        return (body, body.fg(heading_fg).add_modifier(Modifier::BOLD));
    }
    let light_bg = base.bg.is_some_and(is_light_color);
    let heading = if light_bg {
        if remote {
            base.fg(REMOTE_TAB_HEADING_LIGHT_BG_COLOR)
        } else {
            base
        }
    } else if remote {
        base.fg(REMOTE_TAB_HEADING_COLOR)
    } else {
        base.fg(LOCAL_TAB_HEADING_COLOR)
    };
    (base, heading)
}

fn tab_subtitle_style(body_style: Style, focused: bool, stale: bool, enabled: bool) -> Style {
    if !enabled {
        return body_style
            .remove_modifier(Modifier::BOLD)
            .add_modifier(Modifier::DIM);
    }
    let fg = if focused {
        ACTIVE_TAB_SUBTITLE_COLOR
    } else if body_style.bg.is_some_and(is_light_color) {
        INACTIVE_TAB_SUBTITLE_LIGHT_BG_COLOR
    } else {
        INACTIVE_TAB_SUBTITLE_DARK_BG_COLOR
    };
    let style = body_style.fg(fg).remove_modifier(Modifier::BOLD);
    if stale && !focused {
        style.add_modifier(Modifier::DIM)
    } else {
        style.remove_modifier(Modifier::DIM)
    }
}

const TAB_SCROLL_BUTTON_WIDTH: u16 = 3;
const MIN_TAB_STRIP_WIDTH: u16 =
    MIN_TAB_WIDTH + NEW_TAB_WIDTH + TAB_SCROLL_BUTTON_WIDTH.saturating_mul(2);

struct TabBarEntry<'a> {
    endpoint_id: &'a ClientEndpointId,
    snapshot: &'a ClientShellSnapshot,
    tab: &'a ClientShellTab,
    workspace_position: usize,
    focused: bool,
    remote: bool,
    stale: bool,
}

fn endpoint_snapshot<'a>(
    endpoint: &'a ClientShellEndpoint,
    active_endpoint_id: &ClientEndpointId,
    active_snapshot: &'a ClientShellSnapshot,
) -> Option<&'a ClientShellSnapshot> {
    if endpoint.status == ClientEndpointStatus::Disabled {
        return None;
    }
    if &endpoint.endpoint_id == active_endpoint_id {
        Some(active_snapshot)
    } else {
        endpoint.snapshot.as_deref()
    }
}

fn tab_bar_entries<'a>(
    endpoints: &'a [ClientShellEndpoint],
    active_endpoint_id: &'a ClientEndpointId,
    active_snapshot: &'a ClientShellSnapshot,
    remote_client: bool,
    all_machines: bool,
) -> Vec<TabBarEntry<'a>> {
    if all_machines && endpoints.len() > 1 {
        let mut entries = Vec::new();
        for endpoint in endpoints {
            let Some(ep_snapshot) =
                endpoint_snapshot(endpoint, active_endpoint_id, active_snapshot)
            else {
                continue;
            };
            let is_active = &endpoint.endpoint_id == active_endpoint_id;
            let remote = remote_client || !endpoint.endpoint_id.is_local();
            let stale = endpoint.status != ClientEndpointStatus::Online;
            let mut prev_ws: Option<&str> = None;
            let mut ws_pos = 0usize;
            for (tab_idx, tab) in ep_snapshot.tabs.iter().enumerate() {
                if prev_ws == Some(tab.workspace_id.as_str()) {
                    ws_pos += 1;
                } else {
                    ws_pos = ep_snapshot.tabs[..tab_idx]
                        .iter()
                        .filter(|prior| prior.workspace_id == tab.workspace_id)
                        .count()
                        + 1;
                    prev_ws = Some(tab.workspace_id.as_str());
                }
                entries.push(TabBarEntry {
                    endpoint_id: &endpoint.endpoint_id,
                    snapshot: ep_snapshot,
                    tab,
                    workspace_position: ws_pos,
                    focused: is_active && tab.focused,
                    remote,
                    stale,
                });
            }
        }
        return entries;
    }
    let remote = remote_client || !active_endpoint_id.is_local();
    active_snapshot
        .tabs
        .iter()
        .filter(|tab| {
            Some(tab.workspace_id.as_str()) == active_snapshot.focused_workspace_id.as_deref()
        })
        .enumerate()
        .map(|(index, tab)| TabBarEntry {
            endpoint_id: active_endpoint_id,
            snapshot: active_snapshot,
            tab,
            workspace_position: index + 1,
            focused: tab.focused,
            remote,
            stale: false,
        })
        .collect()
}

pub(crate) fn tab_bar_target_at(
    endpoints: &[ClientShellEndpoint],
    active_endpoint_id: &ClientEndpointId,
    active_snapshot: &ClientShellSnapshot,
    all_machines: bool,
    mut index: usize,
) -> Option<(ClientEndpointId, String)> {
    if all_machines && endpoints.len() > 1 {
        for endpoint in endpoints {
            let Some(ep_snapshot) =
                endpoint_snapshot(endpoint, active_endpoint_id, active_snapshot)
            else {
                continue;
            };
            if index < ep_snapshot.tabs.len() {
                return Some((
                    endpoint.endpoint_id.clone(),
                    ep_snapshot.tabs[index].tab_id.clone(),
                ));
            }
            index -= ep_snapshot.tabs.len();
        }
        return None;
    }
    active_snapshot
        .tabs
        .iter()
        .filter(|tab| {
            Some(tab.workspace_id.as_str()) == active_snapshot.focused_workspace_id.as_deref()
        })
        .nth(index)
        .map(|tab| (active_endpoint_id.clone(), tab.tab_id.clone()))
}

pub(crate) fn tab_bar_entry_count(
    endpoints: &[ClientShellEndpoint],
    active_endpoint_id: &ClientEndpointId,
    active_snapshot: &ClientShellSnapshot,
    all_machines: bool,
) -> usize {
    if all_machines && endpoints.len() > 1 {
        return endpoints
            .iter()
            .filter_map(|endpoint| endpoint_snapshot(endpoint, active_endpoint_id, active_snapshot))
            .map(|ep_snapshot| ep_snapshot.tabs.len())
            .sum();
    }
    active_snapshot
        .tabs
        .iter()
        .filter(|tab| {
            Some(tab.workspace_id.as_str()) == active_snapshot.focused_workspace_id.as_deref()
        })
        .count()
}

pub(crate) fn online_tab_targets(
    endpoints: &[ClientShellEndpoint],
    active_endpoint_id: &ClientEndpointId,
    active_snapshot: &ClientShellSnapshot,
) -> Vec<(ClientEndpointId, String)> {
    let mut targets = Vec::new();
    for endpoint in endpoints {
        if endpoint.status != ClientEndpointStatus::Online {
            continue;
        }
        let Some(ep_snapshot) = endpoint_snapshot(endpoint, active_endpoint_id, active_snapshot)
        else {
            continue;
        };
        for tab in &ep_snapshot.tabs {
            targets.push((endpoint.endpoint_id.clone(), tab.tab_id.clone()));
        }
    }
    targets
}

pub(crate) fn render_tab_bar(
    buffer: &mut Buffer,
    area: Rect,
    snapshot: &ClientShellSnapshot,
    config: &ClientShellConfig,
    state: &mut ShellRenderState<'_>,
    hits: &mut ShellHitMap,
) {
    let palette = &config.palette;
    buffer.set_style(area, Style::default().bg(palette.panel_bg));
    let all_machines = state.tab_bar_all_machines && state.endpoints.len() > 1;
    let numbered = config.show_tab_numbers_on_tabs || all_machines;
    let entries = tab_bar_entries(
        state.endpoints,
        state.active_endpoint_id,
        snapshot,
        state.remote_client,
        all_machines,
    );
    let titles = entries
        .iter()
        .map(|entry| {
            if area.height > 1 {
                tab_title(entry.snapshot, entry.tab)
            } else {
                ""
            }
        })
        .collect::<Vec<_>>();
    let padding = config.tab_padding.saturating_mul(2);
    let min_label_width = MIN_TAB_WIDTH.saturating_sub(padding);
    let labels = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            tab_label(
                entry.snapshot,
                entry.tab,
                index + 1,
                entry.workspace_position,
                numbered,
                config,
            )
        })
        .collect::<Vec<_>>();
    let label_widths = labels
        .iter()
        .map(|label| display_width(label).max(min_label_width))
        .collect::<Vec<_>>();
    let title_widths = titles
        .iter()
        .map(|title| display_width(title))
        .collect::<Vec<_>>();
    let content = tab_bar_content_area(snapshot, area);
    let mouse_chrome = config.mouse_capture;
    let new_tab_width = if mouse_chrome && config.new_tab_button {
        NEW_TAB_WIDTH
    } else {
        0
    };
    let desired_widths = tab_widths(
        &label_widths,
        &title_widths,
        padding,
        content.width.saturating_sub(new_tab_width),
    );
    let desired_total = desired_widths
        .iter()
        .copied()
        .fold(0_u16, u16::saturating_add)
        .saturating_add(entries.len().saturating_sub(1).min(u16::MAX as usize) as u16)
        .saturating_add(new_tab_width);
    let overflow =
        desired_total > content.width && (!mouse_chrome || content.width >= MIN_TAB_STRIP_WIDTH);
    let strip = if overflow && mouse_chrome {
        content
            .width
            .saturating_sub(new_tab_width)
            .saturating_sub(TAB_SCROLL_BUTTON_WIDTH.saturating_mul(2))
    } else {
        content.width.saturating_sub(new_tab_width)
    };
    let marker_width = 1_u16.saturating_sub(config.tab_padding);
    let available = strip.saturating_sub(marker_width);
    let max_scroll = max_tab_scroll(&desired_widths, available);
    if !overflow {
        *state.tab_scroll = 0;
    } else if *state.reveal_focused_tab {
        if let Some(focused) = entries.iter().position(|entry| entry.focused) {
            *state.tab_scroll =
                centered_tab_scroll(focused, &desired_widths, available).min(max_scroll);
        } else {
            *state.tab_scroll = (*state.tab_scroll).min(max_scroll);
        }
    } else {
        *state.tab_scroll = (*state.tab_scroll).min(max_scroll);
    }
    *state.reveal_focused_tab = false;
    let scrolled_widths = &desired_widths[*state.tab_scroll..];
    let left_marker = if *state.tab_scroll > 0 {
        marker_width
    } else {
        0
    };
    let room = strip.saturating_sub(left_marker);
    let mut widths = visible_tab_widths(scrolled_widths, room);
    if marker_width > 0 && widths.len() < scrolled_widths.len() {
        widths = visible_tab_widths(scrolled_widths, room.saturating_sub(marker_width));
    }

    let mut x = content.x;
    if overflow && mouse_chrome {
        hits.tab_scroll_left = Rect::new(
            content.x,
            content.y,
            TAB_SCROLL_BUTTON_WIDTH.min(content.width),
            area.height,
        );
        let style = Style::default()
            .fg(if *state.tab_scroll > 0 {
                palette.overlay1
            } else {
                palette.overlay0
            })
            .bg(palette.surface0);
        buffer.set_style(hits.tab_scroll_left, style);
        put_text(
            buffer,
            hits.tab_scroll_left.x,
            content.y,
            hits.tab_scroll_left.width,
            " < ",
            style,
        );
        x = hits.tab_scroll_left.right();
    }
    x = x.saturating_add(left_marker);

    let mut first_visible = None;
    let mut last_visible = None;
    for ((index, entry), width) in entries
        .iter()
        .enumerate()
        .skip(*state.tab_scroll)
        .zip(widths)
    {
        let name = &labels[index];
        let rect = Rect::new(x, area.y, width, area.height);
        let mut base_style = if entry.focused {
            let base = Style::default()
                .fg(palette.accent_foreground())
                .bg(palette.accent);
            if entry.tab.custom_label {
                base.add_modifier(Modifier::BOLD)
            } else {
                base
            }
        } else if entry.tab.custom_label {
            Style::default().fg(palette.overlay1).bg(palette.surface0)
        } else {
            Style::default().fg(palette.overlay0).bg(palette.surface0)
        };
        if entry.stale && !entry.focused {
            base_style = base_style.add_modifier(Modifier::DIM);
        }
        let (body_style, heading_style) = tab_endpoint_styles(
            base_style,
            entry.focused,
            entry.remote,
            config.show_endpoint_indicator_on_tabs,
        );
        let text_x = rect.x.saturating_add(config.tab_padding);
        let text_width = rect.width.saturating_sub(config.tab_padding);
        buffer.set_style(rect, body_style);
        put_text(buffer, text_x, rect.y, text_width, name, heading_style);
        if rect.height > 1 {
            let subtitle_style = tab_subtitle_style(
                body_style,
                entry.focused,
                entry.stale,
                config.show_endpoint_indicator_on_tabs,
            );
            let row2 = Rect::new(rect.x, rect.y.saturating_add(1), rect.width, 1);
            buffer.set_style(row2, subtitle_style);
            let title = crate::ui::truncate_end(
                titles[index],
                usize::from(text_width.saturating_sub(config.tab_padding)),
            );
            put_text(buffer, text_x, row2.y, text_width, &title, subtitle_style);
        }
        let icon_width = display_width(tab_status_icon(entry.snapshot, entry.tab, config));
        if icon_width > 0 {
            let icon_rect = Rect::new(text_x, rect.y, icon_width, 1).intersection(rect);
            if entry.focused {
                if config.show_endpoint_indicator_on_tabs {
                    buffer.set_style(icon_rect, Style::default().fg(LOCAL_TAB_HEADING_COLOR));
                }
            } else {
                let color = if entry.stale {
                    palette.overlay0
                } else if tab_has_background_activity(entry.snapshot, entry.tab) {
                    background_status_color(palette)
                } else {
                    status_color(entry.tab.agent_status, palette)
                };
                buffer.set_style(icon_rect, Style::default().fg(color));
            }
        }
        if numbered && config.show_endpoint_indicator_on_tabs {
            let slot_x = text_x
                .saturating_add(icon_width)
                .saturating_add(u16::from(icon_width > 0));
            let slot_rect =
                Rect::new(slot_x, rect.y, decimal_digit_count(index + 1), 1).intersection(rect);
            buffer.set_style(slot_rect, Style::default().fg(LOCAL_TAB_HEADING_COLOR));
        }
        hits.tabs.push(TabHit {
            rect,
            endpoint_id: entry.endpoint_id.clone(),
            workspace_id: entry.tab.workspace_id.clone(),
            tab_id: entry.tab.tab_id.clone(),
        });
        first_visible.get_or_insert(index);
        last_visible = Some(index);
        x = x.saturating_add(width + 1);
    }

    if overflow && mouse_chrome {
        hits.tab_scroll_right = Rect::new(
            content
                .right()
                .saturating_sub(new_tab_width + TAB_SCROLL_BUTTON_WIDTH),
            area.y,
            TAB_SCROLL_BUTTON_WIDTH,
            area.height,
        );
        let can_scroll_right = *state.tab_scroll < max_scroll;
        let style = Style::default()
            .fg(if can_scroll_right {
                palette.overlay1
            } else {
                palette.overlay0
            })
            .bg(palette.surface0);
        buffer.set_style(hits.tab_scroll_right, style);
        put_text(
            buffer,
            hits.tab_scroll_right.x,
            area.y,
            hits.tab_scroll_right.width,
            " > ",
            style,
        );
        hits.new_tab = Rect::new(
            hits.tab_scroll_right.right(),
            area.y,
            content
                .right()
                .saturating_sub(hits.tab_scroll_right.right())
                .min(new_tab_width),
            area.height,
        );
    } else if mouse_chrome {
        hits.new_tab = Rect::new(
            x.min(content.right()),
            area.y,
            content.right().saturating_sub(x).min(new_tab_width),
            area.height,
        );
    }
    if mouse_chrome {
        put_text(
            buffer,
            hits.new_tab.x,
            area.y,
            hits.new_tab.width,
            " + ",
            Style::default().fg(palette.overlay1).bg(palette.panel_bg),
        );
    }

    if first_visible.is_some_and(|index| index > 0) {
        let ellipsis_x = if hits.tab_scroll_left.width > 0 {
            hits.tab_scroll_left.right()
        } else {
            content.x
        };
        put_text(
            buffer,
            ellipsis_x,
            area.y,
            u16::from(ellipsis_x < content.right()),
            "…",
            Style::default().fg(palette.overlay0),
        );
    }
    if last_visible.is_some_and(|index| index + 1 < entries.len()) {
        let ellipsis_x = if hits.tab_scroll_right.width > 0 {
            hits.tab_scroll_right.x.saturating_sub(1)
        } else {
            content.right().saturating_sub(1)
        };
        put_text(
            buffer,
            ellipsis_x,
            area.y,
            u16::from(ellipsis_x >= content.x && ellipsis_x < content.right()),
            "…",
            Style::default().fg(palette.overlay0),
        );
    }

    if let (Some(insert_index), Some(focused_workspace_id)) = (
        state.tab_drag_insert_index,
        snapshot.focused_workspace_id.as_deref(),
    ) {
        let workspace_tabs = snapshot
            .tabs
            .iter()
            .filter(|tab| tab.workspace_id == focused_workspace_id)
            .collect::<Vec<_>>();
        if let Some(indicator_x) = tab_drop_indicator_x(
            hits,
            state.active_endpoint_id,
            focused_workspace_id,
            &workspace_tabs,
            insert_index,
        ) {
            for y in area.y..area.bottom() {
                put_text(
                    buffer,
                    indicator_x.min(content.right().saturating_sub(1)),
                    y,
                    1,
                    "│",
                    Style::default().fg(palette.accent),
                );
            }
        }
    }
    render_tab_bar_status(buffer, area, snapshot, palette);
}

pub(crate) fn tab_bar_status_width(snapshot: &ClientShellSnapshot) -> u16 {
    let content = snapshot.tab_bar_right.iter().fold(0u16, |width, segment| {
        width.saturating_add(display_width(&segment.text))
    });
    let separators = snapshot.tab_bar_right.len().saturating_sub(1);
    content.saturating_add(
        display_width(&snapshot.tab_bar_right_separator)
            .saturating_mul(separators.min(u16::MAX as usize) as u16),
    )
}

fn tab_bar_status_area(snapshot: &ClientShellSnapshot, area: Rect) -> Option<Rect> {
    let width = tab_bar_status_width(snapshot);
    if width == 0 {
        return None;
    }
    let reserved = width.saturating_add(1);
    (area.width.saturating_sub(reserved) >= MIN_TAB_STRIP_WIDTH)
        .then(|| Rect::new(area.right().saturating_sub(width), area.y, width, 1))
}

fn tab_bar_content_area(snapshot: &ClientShellSnapshot, area: Rect) -> Rect {
    let reserved = tab_bar_status_area(snapshot, area)
        .map(|status| status.width.saturating_add(1))
        .unwrap_or(0);
    Rect {
        width: area.width.saturating_sub(reserved),
        ..area
    }
}

fn render_tab_bar_status(
    buffer: &mut Buffer,
    area: Rect,
    snapshot: &ClientShellSnapshot,
    palette: &Palette,
) {
    let Some(status) = tab_bar_status_area(snapshot, area) else {
        return;
    };
    let separator_width = display_width(&snapshot.tab_bar_right_separator);
    let mut x = status.x;
    for (index, segment) in snapshot.tab_bar_right.iter().enumerate() {
        if index > 0 && separator_width > 0 {
            put_text(
                buffer,
                x,
                area.y,
                separator_width,
                &snapshot.tab_bar_right_separator,
                Style::default().fg(palette.overlay0).bg(palette.panel_bg),
            );
            x = x.saturating_add(separator_width);
        }
        let width = display_width(&segment.text);
        let style = if segment.accent {
            Style::default()
                .fg(palette.accent_foreground())
                .bg(palette.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(palette.overlay1).bg(palette.panel_bg)
        };
        put_text(buffer, x, area.y, width, &segment.text, style);
        x = x.saturating_add(width);
    }
}

fn tab_drop_indicator_x(
    hits: &ShellHitMap,
    active_endpoint_id: &ClientEndpointId,
    workspace_id: &str,
    tabs: &[&ClientShellTab],
    insert_index: usize,
) -> Option<u16> {
    let visible = hits
        .tabs
        .iter()
        .filter(|hit| hit.endpoint_id == *active_endpoint_id && hit.workspace_id == workspace_id)
        .filter_map(|hit| {
            tabs.iter()
                .position(|tab| tab.tab_id == hit.tab_id)
                .map(|index| (index, hit.rect))
        })
        .collect::<Vec<_>>();
    let (first_index, first_rect) = *visible.first()?;
    let (last_index, last_rect) = *visible.last()?;
    if insert_index == 0 {
        return Some(if first_index == 0 {
            first_rect.x
        } else {
            hits.tab_scroll_left.right()
        });
    }
    if let Some((_, rect)) = visible.iter().find(|(index, _)| *index == insert_index) {
        return Some(rect.x.saturating_sub(1));
    }
    if insert_index >= tabs.len() {
        return Some(if last_index + 1 >= tabs.len() {
            last_rect.right()
        } else {
            hits.tab_scroll_right.x.saturating_sub(1)
        });
    }
    None
}

fn centered_tab_scroll(focused: usize, widths: &[u16], available: u16) -> usize {
    let mut best = focused;
    let mut best_distance = u16::MAX;
    for start in 0..=focused {
        let before = widths
            .iter()
            .copied()
            .enumerate()
            .skip(start)
            .take(focused.saturating_sub(start))
            .fold(0u16, |width, (_, tab)| width.saturating_add(tab + 1));
        if before >= available {
            continue;
        }
        let focused_width = widths[focused].min(available.saturating_sub(before));
        let center = before.saturating_mul(2).saturating_add(focused_width);
        let distance = center.abs_diff(available);
        if distance <= best_distance {
            best_distance = distance;
            best = start;
        }
    }
    best
}

fn max_tab_scroll(widths: &[u16], available: u16) -> usize {
    let Some((&last, preceding)) = widths.split_last() else {
        return 0;
    };
    let mut start = preceding.len();
    let mut used = u32::from(last);
    // Keep the longest fully visible suffix, not merely a sliver of the last tab.
    // An oversized last tab must still be reachable at the start of the strip.
    for width in preceding.iter().rev() {
        let required = used + 1 + u32::from(*width);
        if required > u32::from(available) {
            break;
        }
        used = required;
        start -= 1;
    }
    start
}

fn tab_widths(
    label_widths: &[u16],
    title_widths: &[u16],
    padding: u16,
    available: u16,
) -> Vec<u16> {
    let fitted = |cap: u16| {
        label_widths
            .iter()
            .zip(title_widths)
            .map(move |(label, title)| (*label).max((*title).min(cap)))
    };
    let total = |cap: u16| {
        fitted(cap)
            .map(|width| u32::from(width) + u32::from(padding) + 1)
            .sum::<u32>()
    };
    let budget = u32::from(available) + 1;
    let mut cap = 0;
    let mut high = title_widths.iter().copied().max().unwrap_or(0);
    while cap < high {
        let middle = cap + (high - cap).div_ceil(2);
        if total(middle) <= budget {
            cap = middle;
        } else {
            high = middle - 1;
        }
    }
    let mut spare = budget.saturating_sub(total(cap));
    fitted(cap)
        .zip(fitted(cap.saturating_add(1)))
        .map(|(width, grown)| {
            let extra = u16::from(spare > 0 && grown > width);
            spare -= u32::from(extra);
            (width + extra).saturating_add(padding)
        })
        .collect()
}

fn visible_tab_widths(widths: &[u16], room: u16) -> Vec<u16> {
    let mut x = 0_u16;
    let mut visible = Vec::new();
    for &width in widths {
        let clipped = width.min(room.saturating_sub(x));
        if clipped == 0 {
            break;
        }
        visible.push(clipped);
        if clipped < width {
            break;
        }
        x = x.saturating_add(width.saturating_add(1));
    }
    visible
}

fn tab_title<'a>(snapshot: &'a ClientShellSnapshot, tab: &ClientShellTab) -> &'a str {
    snapshot
        .agents
        .iter()
        .filter(|agent| agent.tab_id == tab.tab_id)
        .filter_map(|agent| {
            agent
                .terminal_title_stripped
                .as_deref()
                .map(|title| (status_priority(agent.agent_status), agent.focused, title))
        })
        .max_by_key(|&(priority, focused, _)| (priority, focused))
        .map_or("", |(_, _, title)| title)
}

fn tab_status_icon<'a>(
    snapshot: &ClientShellSnapshot,
    tab: &ClientShellTab,
    config: &'a ClientShellConfig,
) -> &'a str {
    if !config.show_agent_status_on_tabs {
        return "";
    }
    if tab_has_background_activity(snapshot, tab) {
        crate::terminal::BACKGROUND_ACTIVITY_ICON
    } else {
        config.status_icon(tab.agent_status)
    }
}

fn strip_position_prefix(label: &str, position: usize) -> Option<&str> {
    let mut digits = [0u8; 20];
    let mut n = position;
    let mut start = digits.len();
    loop {
        start -= 1;
        digits[start] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let prefix = std::str::from_utf8(&digits[start..]).ok()?;
    let rest = label.strip_prefix(prefix)?.strip_prefix(' ')?;
    (!rest.is_empty()).then_some(rest)
}

fn tab_base_name(label: &str, custom_label: bool, workspace_position: usize) -> &str {
    if !custom_label && !label.is_empty() && label.bytes().all(|byte| byte.is_ascii_digit()) {
        return "";
    }
    strip_position_prefix(label, workspace_position).unwrap_or(label)
}

fn tab_label(
    snapshot: &ClientShellSnapshot,
    tab: &ClientShellTab,
    slot: usize,
    workspace_position: usize,
    numbered: bool,
    config: &ClientShellConfig,
) -> String {
    let icon = tab_status_icon(snapshot, tab, config);
    let separator = if icon.is_empty() { "" } else { " " };
    let zoom = if tab.zoomed { " Z" } else { "" };
    if numbered {
        let base = tab_base_name(&tab.label, tab.custom_label, workspace_position);
        if base.is_empty() {
            format!("{icon}{separator}{slot}{zoom}")
        } else {
            format!("{icon}{separator}{slot} {base}{zoom}")
        }
    } else {
        format!("{icon}{separator}{}{zoom}", tab.label)
    }
}

#[cfg(test)]
mod tests {
    use super::{max_tab_scroll, tab_base_name};

    #[test]
    fn trailing_scroll_limit_accounts_for_full_widths_and_separators() {
        for (widths, available, expected) in [
            (&[][..], 0, 0),
            (&[8, 13][..], 0, 1),
            (&[8, 13][..], 1, 1),
            (&[8, 13][..], 12, 1),
            (&[8, 13][..], 21, 1),
            (&[8, 13][..], 22, 0),
            (&[8, 13][..], 30, 0),
            (&[8, u16::MAX][..], u16::MAX, 1),
        ] {
            assert_eq!(
                max_tab_scroll(widths, available),
                expected,
                "widths={widths:?}, available={available}"
            );
        }
    }

    #[test]
    fn tab_base_name_strips_auto_numbers_and_workspace_position_prefixes_only() {
        for (label, custom, ws_pos, expected) in [
            ("1", false, 1, ""),
            ("12", false, 12, ""),
            ("1", true, 1, "1"),
            ("1 quant-swing", true, 1, "quant-swing"),
            ("2 herdr", true, 2, "herdr"),
            ("10 extra", true, 10, "extra"),
            ("quant-swing", true, 1, "quant-swing"),
            ("2026 notes", true, 1, "2026 notes"),
            ("1st-project", true, 1, "1st-project"),
            ("10 quant-swing", true, 1, "10 quant-swing"),
            ("1 ", true, 1, "1 "),
        ] {
            assert_eq!(
                tab_base_name(label, custom, ws_pos),
                expected,
                "label={label:?}, custom={custom}, ws_pos={ws_pos}"
            );
        }
    }
}
