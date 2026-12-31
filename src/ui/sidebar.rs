mod tokens;

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::Span,
};

pub(crate) use self::tokens::{
    agent_rows as sidebar_agent_rows, space_rows as sidebar_space_rows, AgentTokenContext,
    ResolvedToken, ResolvedTokenKind, SpaceTokenContext,
};
use super::text::{display_width, truncate_end};
use crate::app::state::Palette;
use crate::app::AppState;
use crate::detect::AgentState;
use crate::terminal::TerminalRuntimeRegistry;

pub(crate) struct AgentPanelEntry {
    pub ws_idx: usize,
    pub tab_idx: usize,
    pub pane_id: crate::layout::PaneId,
    pub agent_kind_label: Option<String>,
    pub state: AgentState,
    pub seen: bool,
    pub last_agent_state_change_seq: Option<u64>,
    pub tokens: std::collections::HashMap<String, String>,
}

fn sidebar_section_heights(total_height: u16, split_ratio: f32) -> (u16, u16) {
    if total_height == 0 {
        return (0, 0);
    }
    if total_height < 6 {
        let workspace_height = total_height.div_ceil(2);
        return (
            workspace_height,
            total_height.saturating_sub(workspace_height),
        );
    }

    let workspace_height = ((total_height as f32) * split_ratio.clamp(0.1, 0.9)).round() as u16;
    let workspace_height = workspace_height.clamp(3, total_height.saturating_sub(3));
    (
        workspace_height,
        total_height.saturating_sub(workspace_height),
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExpandedSidebarSections {
    pub(crate) workspaces: Rect,
    pub(crate) agents: Rect,
    pub(crate) pulse_metrics: Rect,
    pub(crate) i9_metrics: Rect,
    pub(crate) m4_metrics: Rect,
    pub(crate) soundboard: Rect,
}

pub(crate) fn soundboard_sidebar_section_height(
    total_height: u16,
    soundboard_collapsed: bool,
) -> u16 {
    if total_height < 30 {
        return 0;
    }
    if soundboard_collapsed {
        2
    } else if total_height >= 36 {
        8
    } else {
        2
    }
}

pub(crate) fn pulse_sidebar_section_height(
    total_height: u16,
    pulse_enabled: bool,
    pulse_collapsed: bool,
) -> u16 {
    if !pulse_enabled || total_height < 44 {
        return 0;
    }
    if pulse_collapsed {
        2
    } else {
        8
    }
}

pub(crate) fn m4_sidebar_section_height(
    total_height: u16,
    m4_enabled: bool,
    m4_collapsed: bool,
) -> u16 {
    if !m4_enabled {
        return 0;
    }
    if m4_collapsed {
        if total_height >= 26 {
            2
        } else {
            0
        }
    } else if total_height >= 28 {
        7
    } else if total_height >= 26 {
        2
    } else {
        0
    }
}

pub(crate) fn i9_sidebar_section_height_with_below(
    total_height: u16,
    i9_enabled: bool,
    i9_collapsed: bool,
    has_section_below: bool,
) -> u16 {
    if !i9_enabled {
        return 0;
    }
    if has_section_below {
        if i9_collapsed {
            if total_height >= 12 {
                2
            } else {
                0
            }
        } else if total_height >= 16 {
            6
        } else if total_height >= 12 {
            2
        } else {
            0
        }
    } else if i9_collapsed {
        if total_height >= 8 {
            2
        } else {
            0
        }
    } else if total_height >= 14 {
        7
    } else if total_height >= 8 {
        2
    } else {
        0
    }
}

pub(crate) fn expanded_sidebar_sections_with_metrics(
    area: Rect,
    split_ratio: f32,
    agents_collapsed: bool,
    soundboard_collapsed: bool,
    pulse_enabled: bool,
    pulse_collapsed: bool,
    i9_enabled: bool,
    i9_collapsed: bool,
    m4_enabled: bool,
    m4_collapsed: bool,
) -> ExpandedSidebarSections {
    let content = Rect::new(area.x, area.y, area.width.saturating_sub(1), area.height);
    if content.is_empty() {
        return ExpandedSidebarSections::default();
    }
    let soundboard_height = soundboard_sidebar_section_height(content.height, soundboard_collapsed);
    let pulse_height = pulse_sidebar_section_height(content.height, pulse_enabled, pulse_collapsed);
    let m4_height = m4_sidebar_section_height(content.height, m4_enabled, m4_collapsed);
    let i9_height = i9_sidebar_section_height_with_below(
        content.height,
        i9_enabled,
        i9_collapsed,
        m4_height > 0,
    );
    let remaining_height = content
        .height
        .saturating_sub(m4_height)
        .saturating_sub(i9_height)
        .saturating_sub(pulse_height)
        .saturating_sub(soundboard_height);
    let (workspace_height, detail_height) = if agents_collapsed {
        if remaining_height < 4 {
            (remaining_height, 0)
        } else {
            (remaining_height.saturating_sub(2), 2)
        }
    } else {
        sidebar_section_heights(remaining_height, split_ratio)
    };
    let workspaces = Rect::new(content.x, content.y, content.width, workspace_height);
    let agents = Rect::new(
        content.x,
        content.y + workspace_height,
        content.width,
        detail_height,
    );
    let soundboard = Rect::new(
        content.x,
        content.y + workspace_height + detail_height,
        content.width,
        soundboard_height,
    );
    let pulse_metrics = Rect::new(
        content.x,
        content.y + workspace_height + detail_height + soundboard_height,
        content.width,
        pulse_height,
    );
    let i9_metrics = Rect::new(
        content.x,
        content.y + workspace_height + detail_height + soundboard_height + pulse_height,
        content.width,
        i9_height,
    );
    let m4_metrics = Rect::new(
        content.x,
        content.y + workspace_height + detail_height + soundboard_height + pulse_height + i9_height,
        content.width,
        m4_height,
    );
    ExpandedSidebarSections {
        workspaces,
        agents,
        pulse_metrics,
        i9_metrics,
        m4_metrics,
        soundboard,
    }
}

pub(crate) fn agent_panel_entries_from(
    app: &AppState,
    _terminal_runtimes: &TerminalRuntimeRegistry,
) -> Vec<AgentPanelEntry> {
    let mut entries = app
        .workspaces
        .iter()
        .enumerate()
        .flat_map(|(ws_idx, workspace)| {
            workspace
                .pane_details(&app.terminals)
                .into_iter()
                .map(move |detail| AgentPanelEntry {
                    ws_idx,
                    tab_idx: detail.tab_idx,
                    pane_id: detail.pane_id,
                    agent_kind_label: detail.agent_kind_label,
                    state: detail.state,
                    seen: detail.seen,
                    last_agent_state_change_seq: detail.last_agent_state_change_seq,
                    tokens: detail.tokens,
                })
        })
        .collect();
    crate::app::agent_view::apply_agent_view(app, &mut entries);
    entries
}

pub(crate) fn resolved_token_spans(
    resolved: &[ResolvedToken],
    state_icon: (&str, Style),
    state_text_style: Style,
    workspace_style: Style,
    secondary_style: Style,
    custom_style: Style,
    palette: &Palette,
    max_width: usize,
) -> Vec<Span<'static>> {
    let fixed_widths = resolved
        .iter()
        .map(|token| match &token.kind {
            ResolvedTokenKind::StateIcon => display_width(state_icon.0),
            ResolvedTokenKind::GitStatus { ahead, behind } => {
                usize::from(*ahead > 0) * display_width(&format!("↑{ahead}"))
                    + usize::from(*behind > 0) * display_width(&format!("↓{behind}"))
                    + usize::from(*ahead > 0 && *behind > 0)
            }
            _ => 0,
        })
        .collect::<Vec<_>>();
    let flexible_widths = resolved
        .iter()
        .map(|token| match &token.kind {
            ResolvedTokenKind::StateText(text)
            | ResolvedTokenKind::Machine(text)
            | ResolvedTokenKind::Workspace(text)
            | ResolvedTokenKind::Tab(text)
            | ResolvedTokenKind::Pane(text)
            | ResolvedTokenKind::Agent(text)
            | ResolvedTokenKind::TerminalTitle(text)
            | ResolvedTokenKind::Branch(text)
            | ResolvedTokenKind::Custom(text) => display_width(text),
            _ => 0,
        })
        .collect::<Vec<_>>();
    let minimum_width = |active: &[bool]| {
        let mut total = 0usize;
        let mut prev: Option<usize> = None;
        for (index, &is_active) in active.iter().enumerate() {
            if !is_active {
                continue;
            }
            if let Some(prev_idx) = prev {
                total += display_width(tokens::separator(&resolved[prev_idx], &resolved[index]));
            }
            total += fixed_widths[index] + usize::from(flexible_widths[index] > 0);
            prev = Some(index);
        }
        total
    };
    let mut active = resolved.iter().map(|_| true).collect::<Vec<_>>();
    if minimum_width(&active) > max_width {
        for (index, width) in flexible_widths.iter().enumerate() {
            if *width > 0 {
                active[index] = false;
            }
        }
        for index in (0..resolved.len()).rev() {
            if flexible_widths[index] == 0 {
                continue;
            }
            active[index] = true;
            if minimum_width(&active) > max_width {
                active[index] = false;
            }
        }
    }
    let visible_indices = active
        .iter()
        .enumerate()
        .filter_map(|(index, active)| active.then_some(index))
        .collect::<Vec<_>>();
    let separator_width = visible_indices
        .windows(2)
        .map(|pair| display_width(tokens::separator(&resolved[pair[0]], &resolved[pair[1]])))
        .sum::<usize>();
    let fixed_width = visible_indices
        .iter()
        .map(|index| fixed_widths[*index])
        .sum::<usize>();
    let mut budgets = flexible_widths
        .iter()
        .enumerate()
        .map(|(index, width)| usize::from(active[index] && *width > 0))
        .collect::<Vec<_>>();
    let minimum = budgets.iter().sum::<usize>();
    let mut remaining = max_width
        .saturating_sub(separator_width + fixed_width)
        .saturating_sub(minimum);
    while remaining > 0 {
        let mut grew = false;
        for (budget, width) in budgets.iter_mut().zip(&flexible_widths) {
            if *budget > 0 && *budget < *width {
                *budget += 1;
                remaining -= 1;
                grew = true;
                if remaining == 0 {
                    break;
                }
            }
        }
        if !grew {
            break;
        }
    }

    let mut spans = Vec::new();
    for (position, index) in visible_indices.iter().copied().enumerate() {
        let token = &resolved[index];
        if position > 0 {
            let previous = &resolved[visible_indices[position - 1]];
            spans.push(Span::styled(
                tokens::separator(previous, token),
                Style::default().fg(palette.overlay0),
            ));
        }
        match &token.kind {
            ResolvedTokenKind::StateIcon => spans.push(Span::styled(
                state_icon.0.to_string(),
                apply_token_style(state_icon.1, token.style),
            )),
            ResolvedTokenKind::StateText(text) => spans.push(Span::styled(
                truncate_end(text, budgets[index]),
                apply_token_style(state_text_style, token.style),
            )),
            ResolvedTokenKind::Workspace(text) => spans.push(Span::styled(
                truncate_end(text, budgets[index]),
                apply_token_style(workspace_style, token.style),
            )),
            ResolvedTokenKind::Machine(text)
            | ResolvedTokenKind::Tab(text)
            | ResolvedTokenKind::Pane(text)
            | ResolvedTokenKind::Agent(text)
            | ResolvedTokenKind::Branch(text) => spans.push(Span::styled(
                truncate_end(text, budgets[index]),
                apply_token_style(secondary_style, token.style),
            )),
            ResolvedTokenKind::GitStatus { ahead, behind } => {
                if *ahead > 0 {
                    spans.push(Span::styled(
                        format!("↑{ahead}"),
                        apply_token_style(Style::default().fg(palette.green), token.style),
                    ));
                }
                if *ahead > 0 && *behind > 0 {
                    spans.push(Span::styled(
                        " ",
                        apply_token_style(Style::default(), token.style),
                    ));
                }
                if *behind > 0 {
                    spans.push(Span::styled(
                        format!("↓{behind}"),
                        apply_token_style(Style::default().fg(palette.red), token.style),
                    ));
                }
            }
            ResolvedTokenKind::TerminalTitle(text) | ResolvedTokenKind::Custom(text) => {
                spans.push(Span::styled(
                    truncate_end(text, budgets[index]),
                    apply_token_style(custom_style, token.style),
                ));
            }
        }
    }
    spans
}

fn apply_token_style(mut style: Style, patch: crate::config::SidebarTokenStyle) -> Style {
    if let Some(foreground) = patch.fg {
        style = style.fg(foreground.ratatui());
    }
    if let Some(bold) = patch.bold {
        style = if bold {
            style.add_modifier(Modifier::BOLD)
        } else {
            style.remove_modifier(Modifier::BOLD)
        };
    }
    if let Some(dim) = patch.dim {
        style = if dim {
            style.add_modifier(Modifier::DIM)
        } else {
            style.remove_modifier(Modifier::DIM)
        };
    }
    style
}
