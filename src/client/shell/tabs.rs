use super::*;

const LOCAL_TAB_INDICATOR_COLOR: ratatui::style::Color =
    ratatui::style::Color::Rgb(0x66, 0x66, 0x66);
const REMOTE_TAB_INDICATOR_COLOR: ratatui::style::Color =
    ratatui::style::Color::Rgb(0xea, 0xb3, 0x08);

fn tab_endpoint_indicator_color(remote_session: bool) -> ratatui::style::Color {
    if remote_session {
        REMOTE_TAB_INDICATOR_COLOR
    } else {
        LOCAL_TAB_INDICATOR_COLOR
    }
}

const TAB_SCROLL_BUTTON_WIDTH: u16 = 3;
const MIN_TAB_STRIP_WIDTH: u16 =
    MIN_TAB_WIDTH + NEW_TAB_WIDTH + TAB_SCROLL_BUTTON_WIDTH.saturating_mul(2);

pub(crate) fn render_tab_bar(
    buffer: &mut Buffer,
    area: Rect,
    snapshot: &ClientShellSnapshot,
    config: &ClientShellConfig,
    remote_session: bool,
    tab_scroll: &mut usize,
    reveal_focused_tab: &mut bool,
    tab_drag_insert_index: Option<usize>,
    hits: &mut ShellHitMap,
) {
    let palette = &config.palette;
    buffer.set_style(area, Style::default().bg(palette.panel_bg));
    let tabs = snapshot
        .tabs
        .iter()
        .filter(|tab| Some(tab.workspace_id.as_str()) == snapshot.focused_workspace_id.as_deref())
        .collect::<Vec<_>>();
    let titles = tabs
        .iter()
        .map(|tab| {
            if area.height > 1 {
                tab_title(snapshot, tab)
            } else {
                ""
            }
        })
        .collect::<Vec<_>>();
    let indicator_width = u16::from(config.show_endpoint_indicator_on_tabs);
    let padding = config.tab_padding.saturating_mul(2);
    let chrome_width = padding.saturating_add(indicator_width);
    let min_label_width = MIN_TAB_WIDTH.saturating_sub(chrome_width);
    let label_widths = tabs
        .iter()
        .map(|tab| display_width(&tab_label(snapshot, tab, config)).max(min_label_width))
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
        chrome_width,
        content.width.saturating_sub(new_tab_width),
    );
    let desired_total = desired_widths
        .iter()
        .copied()
        .fold(0_u16, u16::saturating_add)
        .saturating_add(tabs.len().saturating_sub(1).min(u16::MAX as usize) as u16)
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
        *tab_scroll = 0;
    } else if *reveal_focused_tab {
        if let Some(focused) = tabs.iter().position(|tab| tab.focused) {
            *tab_scroll = centered_tab_scroll(focused, &desired_widths, available).min(max_scroll);
        }
    } else {
        *tab_scroll = (*tab_scroll).min(max_scroll);
    }
    *reveal_focused_tab = false;
    let scrolled_widths = &desired_widths[*tab_scroll..];
    let left_marker = if *tab_scroll > 0 { marker_width } else { 0 };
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
            .fg(if *tab_scroll > 0 {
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
    for ((index, tab), width) in tabs.iter().enumerate().skip(*tab_scroll).zip(widths) {
        let name = tab_label(snapshot, tab, config);
        let rect = Rect::new(x, area.y, width, area.height);
        let style = if tab.focused {
            let base = Style::default()
                .fg(palette.accent_foreground())
                .bg(palette.accent);
            if tab.custom_label {
                base.add_modifier(Modifier::BOLD)
            } else {
                base
            }
        } else if tab.custom_label {
            Style::default().fg(palette.overlay1).bg(palette.surface0)
        } else {
            Style::default().fg(palette.overlay0).bg(palette.surface0)
        };
        let text_x = rect
            .x
            .saturating_add(indicator_width)
            .saturating_add(config.tab_padding);
        let text_width = rect
            .width
            .saturating_sub(indicator_width)
            .saturating_sub(config.tab_padding);
        buffer.set_style(rect, style);
        if indicator_width > 0 && rect.width > 0 {
            let indicator = Rect::new(rect.x, rect.y, 1, rect.height);
            let indicator_color = tab_endpoint_indicator_color(remote_session);
            buffer.set_style(indicator, Style::default().bg(indicator_color));
        }
        put_text(buffer, text_x, rect.y, text_width, &name, style);
        if rect.height > 1 {
            let title = crate::ui::truncate_end(
                titles[index],
                usize::from(text_width.saturating_sub(config.tab_padding)),
            );
            put_text(
                buffer,
                text_x,
                rect.y.saturating_add(1),
                text_width,
                &title,
                style
                    .remove_modifier(Modifier::BOLD)
                    .add_modifier(Modifier::DIM),
            );
        }
        if !tab.focused {
            let icon = Rect::new(
                text_x,
                rect.y,
                display_width(tab_status_icon(snapshot, tab, config)),
                1,
            );
            let color = if tab_has_background_activity(snapshot, tab) {
                background_status_color(palette)
            } else {
                status_color(tab.agent_status, palette)
            };
            buffer.set_style(icon.intersection(rect), Style::default().fg(color));
        }
        hits.tabs.push((rect, tab.tab_id.clone()));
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
        let can_scroll_right = *tab_scroll < max_scroll;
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
    if last_visible.is_some_and(|index| index + 1 < tabs.len()) {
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

    if let Some(insert_index) = tab_drag_insert_index {
        if let Some(indicator_x) = tab_drop_indicator_x(hits, &tabs, insert_index) {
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
    tabs: &[&ClientShellTab],
    insert_index: usize,
) -> Option<u16> {
    let visible = hits
        .tabs
        .iter()
        .filter_map(|(rect, tab_id)| {
            tabs.iter()
                .position(|tab| tab.tab_id == *tab_id)
                .map(|index| (index, *rect))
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

fn tab_label(
    snapshot: &ClientShellSnapshot,
    tab: &ClientShellTab,
    config: &ClientShellConfig,
) -> String {
    let icon = tab_status_icon(snapshot, tab, config);
    let separator = if icon.is_empty() { "" } else { " " };
    let zoom = if tab.zoomed { " Z" } else { "" };
    format!("{icon}{separator}{}{zoom}", tab.label)
}

#[cfg(test)]
mod tests {
    use super::max_tab_scroll;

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
}
