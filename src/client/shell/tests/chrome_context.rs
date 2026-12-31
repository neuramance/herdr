use super::*;

#[test]
fn tab_overflow_controls_scroll_the_client_owned_tab_bar() {
    let mut snapshot = snapshot();
    snapshot.tabs.extend((2..=8).map(|number| ClientShellTab {
        tab_id: format!("tab_{number}"),
        workspace_id: "ws_1".into(),
        number,
        label: number.to_string(),
        custom_label: false,
        zoomed: false,
        focused: false,
        agent_status: AgentStatus::Idle,
    }));
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot));
    state.set_pane_surface(surface());
    state.compose(80, 20).expect("overflow tab bar");

    assert!(state.hits.tab_scroll_right.width > 0);
    let scroll_right = state.hits.tab_scroll_right;
    let outcome =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: scroll_right.x + 1,
            row: scroll_right.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(outcome.repaint);
    assert_eq!(state.tab_scroll, 1);

    let mut update = state.snapshot.as_deref().expect("snapshot").clone();
    update.focused_tab_id = Some("tab_8".into());
    for tab in &mut update.tabs {
        tab.focused = tab.tab_id == "tab_8";
    }
    state.set_snapshot(Box::new(update));
    state.compose(80, 20).expect("focused overflow tab");
    assert!(state.hits.tabs.iter().any(|hit| hit.tab_id == "tab_8"));

    state.compose(300, 20).expect("tabs without overflow");
    assert_eq!(state.tab_scroll, 0);
    assert_eq!(state.hits.tabs.len(), 8);
    state.compose(80, 20).expect("focused tab after narrowing");
    assert!(state.hits.tabs.iter().any(|hit| hit.tab_id == "tab_8"));
}

#[test]
fn focused_last_overflow_tab_shows_its_full_label() {
    let mut projected = snapshot();
    let labels = [
        "1",
        "Laiza Portfolio Site",
        "linkedin posts",
        "update cv",
        "nvim",
        "brother",
        "day organiser",
        "nvim test",
    ];
    projected.tabs = labels
        .iter()
        .enumerate()
        .map(|(index, label)| ClientShellTab {
            tab_id: format!("tab_{}", index + 1),
            workspace_id: "ws_1".into(),
            number: index + 1,
            label: (*label).into(),
            custom_label: index > 0,
            zoomed: false,
            focused: index == 7,
            agent_status: AgentStatus::Idle,
        })
        .collect();
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    for number in [8, 7, 8] {
        let tab_id = format!("tab_{number}");
        projected.focused_tab_id = Some(tab_id.clone());
        projected.workspaces[0].active_tab_id = tab_id.clone();
        projected.panes[0].tab_id = tab_id.clone();
        for tab in &mut projected.tabs {
            tab.focused = tab.tab_id == tab_id;
        }
        state.set_snapshot(Box::new(projected.clone()));
        state.set_pane_surface(surface());
        let frame = state
            .compose(133, 20)
            .expect("reporter's overflowing strip");
        assert_eq!(
            state.hits.new_tab.right() - state.hits.tab_scroll_left.x,
            107
        );
        let rect = state
            .hits
            .tabs
            .iter()
            .find(|hit| hit.tab_id == tab_id)
            .expect("focused tab")
            .rect;
        let text = (rect.x..rect.right())
            .map(|x| {
                frame.cells[(rect.y * frame.width + x) as usize]
                    .symbol
                    .as_str()
            })
            .collect::<String>();
        assert!(
            text.contains(labels[number - 1]),
            "focused tab rendered as {text:?}, rect={rect:?}"
        );
    }

    // Manual scrolling must be able to reveal the rest of a partially drawn last tab.
    let end_scroll = state.tab_scroll;
    let left = state.hits.tab_scroll_left;
    state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: left.x + 1,
        row: left.y,
        modifiers: KeyModifiers::empty(),
    })]);
    let frame = state.compose(133, 20).expect("manual scroll left");
    assert_eq!(state.tab_scroll, end_scroll - 1);
    let right = state.hits.tab_scroll_right;
    assert_eq!(
        frame.cells[(right.y * frame.width + right.x + 1) as usize].fg,
        crate::protocol::color_to_u32(state.config.palette.overlay1),
        "right arrow stays enabled while the final tab is clipped"
    );
    state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: right.x + 1,
        row: right.y,
        modifiers: KeyModifiers::empty(),
    })]);
    let frame = state.compose(133, 20).expect("manual scroll right");
    assert_eq!(state.tab_scroll, end_scroll);
    assert!(frame_rows(&frame)[0].contains("nvim test"));
    assert_eq!(
        frame.cells[(right.y * frame.width + right.x + 1) as usize].fg,
        crate::protocol::color_to_u32(state.config.palette.overlay0),
        "right arrow dims at the useful scroll limit"
    );
}

#[test]
fn focused_workspace_change_reveals_new_workspace_in_full_sidebar() {
    let mut initial = snapshot();
    let template = initial.workspaces[0].clone();
    initial.workspaces = (1..=12)
        .map(|number| ClientShellWorkspace {
            workspace_id: format!("ws_{number}"),
            number,
            label: format!("space-{number}"),
            branch: None,
            focused: number == 1,
            ..template.clone()
        })
        .collect();

    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(initial));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("full sidebar");
    assert!(state.hits.workspace_max_scroll > 0);
    assert!(state
        .hits
        .workspaces
        .iter()
        .all(|hit| hit.workspace_id != "ws_12"));

    let mut update = state.snapshot.as_deref().expect("snapshot").clone();
    update.revision = 2;
    update.focused_workspace_id = Some("ws_12".into());
    for workspace in &mut update.workspaces {
        workspace.focused = workspace.workspace_id == "ws_12";
    }
    let mut updated_surface = surface();
    updated_surface.projection_revision = 2;
    state.set_snapshot(Box::new(update));
    state.set_pane_surface(updated_surface);
    state.compose(106, 2).expect("zero-height workspace body");
    assert!(state.reveal_focused_workspace);
    state.compose(106, 20).expect("updated full sidebar");

    assert!(state
        .hits
        .workspaces
        .iter()
        .any(|hit| hit.workspace_id == "ws_12"));
}

#[test]
fn client_owned_sidebar_dividers_resize_live() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 30).expect("expanded sidebar");
    assert!(state.hits.machines.is_empty());
    let workspace_body = state.hits.workspace_body;
    let needless_scroll =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: workspace_body.x,
            row: workspace_body.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert_eq!(state.hits.workspace_max_scroll, 0);
    assert_eq!(state.workspace_scroll, 0);
    assert!(!needless_scroll.repaint);
    let width_divider = state.hits.sidebar_divider;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: width_divider.x,
        row: width_divider.y + 2,
        modifiers: KeyModifiers::empty(),
    })]);
    let resize =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 31,
            row: width_divider.y + 2,
            modifiers: KeyModifiers::empty(),
        })]);
    assert_eq!(state.sidebar_width, 32);
    assert!(state.sidebar_width_manual);
    assert!(resize.repaint);
    assert!(resize.resize);
    let waiting_frame = state.compose(106, 30).expect("waiting for resized surface");
    let waiting_text: String = waiting_frame
        .cells
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(
        waiting_text.contains(" spaces"),
        "local sidebar must keep spaces while resizing: {waiting_text}"
    );
    assert!(!waiting_text.contains(" machines"));
    assert!(!waiting_text.contains("Select a connected machine"));
    assert!(!waiting_text.contains("LIVE"));
    assert!(waiting_frame.cursor.is_none());
    assert!(state.pane_surface.is_none());
    assert!(state.hits.panes.is_empty());
    assert!(state.hits.pane_splits.is_empty());
    assert!(state.hits.machines.is_empty());
    assert_eq!(state.hits.sidebar_divider.x, 31);
    assert_eq!(state.hits.workspaces[0].workspace_id, "ws_1");

    let next_resize =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 32,
            row: width_divider.y + 2,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(next_resize.resize);
    state.compose(106, 30).expect("continued resize");
    assert_eq!(state.hits.sidebar_divider.x, 32);
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 32,
        row: width_divider.y + 2,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(state.chrome_drag.is_none());

    state.set_pane_surface(surface());
    let recovered_frame = state.compose(106, 30).expect("resized sidebar");
    let recovered_text: String = recovered_frame
        .cells
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(recovered_text.contains(" spaces"));
    assert!(recovered_text.contains("LIVE"));
    assert!(!state.hits.panes.is_empty());
    let section_divider = state.hits.sidebar_section_divider;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: section_divider.x + 2,
        row: section_divider.y,
        modifiers: KeyModifiers::empty(),
    })]);
    let split = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: section_divider.x + 2,
        row: 20,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(state.sidebar_section_split > 0.6);
    assert!(split.repaint);
    assert!(!split.resize);
}

#[test]
fn context_menus_capture_stable_targets_and_route_actions() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("composed frame");

    let workspace = state.hits.workspaces[0].rect;
    let open_workspace_menu =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Right),
            column: workspace.x + 2,
            row: workspace.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(open_workspace_menu.actions.is_empty());
    assert!(matches!(
        state.overlay,
        Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            target: ClientContextMenuTarget::Workspace { ref workspace_id, .. },
            ..
        })) if workspace_id == "ws_1"
    ));
    let workspace_items = match state.overlay.as_ref() {
        Some(ClientShellOverlay::ContextMenu(menu)) => menu.items(),
        _ => panic!("workspace context menu"),
    };
    assert!(workspace_items
        .iter()
        .any(|item| item.action == ClientContextMenuAction::NewWorktree));
    state.compose(106, 20).expect("workspace context menu");
    let rename = state.hits.context_menu_rows[0].0;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: rename.x + 1,
        row: rename.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(matches!(
        state.overlay,
        Some(ClientShellOverlay::Rename(ClientRenameOverlay {
            target: ClientRenameTarget::Workspace { ref workspace_id },
            ..
        })) if workspace_id == "ws_1"
    ));

    state.overlay = None;
    state.compose(106, 20).expect("composed frame");
    let pane = state.hits.panes[0].rect;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: pane.x + 1,
        row: pane.y,
        modifiers: KeyModifiers::empty(),
    })]);
    state.compose(106, 20).expect("pane context menu");
    let split_index = match state.overlay.as_ref() {
        Some(ClientShellOverlay::ContextMenu(menu)) => menu
            .items()
            .iter()
            .position(|item| item.action == ClientContextMenuAction::SplitRight)
            .expect("split right item"),
        _ => panic!("pane context menu"),
    };
    let split = state.hits.context_menu_rows[split_index].0;
    let outcome =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: split.x + 1,
            row: split.y,
            modifiers: KeyModifiers::empty(),
        })]);
    let [ClientShellAction::Endpoint { request, .. }] = &outcome.actions[..] else {
        panic!("pane split context action should use endpoint API");
    };
    assert!(matches!(
        &request.method,
        crate::api::schema::Method::PaneSplit(params)
            if params.target_pane_id.as_deref() == Some("pane_1")
                && params.direction == crate::api::schema::SplitDirection::Right
    ));
}

#[test]
fn global_menu_opens_from_sidebar_and_routes_client_actions() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 30).expect("shell frame");
    let launcher = state.hits.global_launcher;
    assert_ne!(launcher, Rect::default());

    let open = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: launcher.x,
        row: launcher.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(open.repaint);
    let menu = state.compose(106, 30).expect("global menu");
    let text = menu
        .cells
        .chunks(menu.width as usize)
        .map(|row| {
            row.iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("settings"));
    assert!(text.contains("keybinds"));
    assert!(text.contains("reload config"));
    assert!(text.contains("detach"));

    let keybinds = state.hits.global_menu_rows[1].0;
    let help = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: keybinds.x,
        row: keybinds.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(help.actions.is_empty());
    assert!(matches!(state.overlay, Some(ClientShellOverlay::Help(_))));

    state.overlay = Some(ClientShellOverlay::GlobalMenu(ClientGlobalMenuOverlay {
        highlighted: 3,
    }));
    let detach = state.handle_input_bytes(b"\r");
    assert!(detach.detach);
    assert!(state.overlay.is_none());
}

#[test]
fn new_tab_overlay_owns_text_cursor_and_submits_public_api_request() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    let mut open = ClientShellInput::default();
    state.record_binding(
        crate::input::KeybindMatch::Action(crate::input::KeybindAction::NewTab),
        &mut open,
    );
    assert!(open.actions.is_empty());
    let frame = state.compose(106, 20).expect("new tab overlay");
    let text = frame
        .cells
        .chunks(frame.width as usize)
        .map(|row| {
            row.iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("new tab"));
    assert!(text.contains("save"));
    let restored = frame.to_ratatui_buffer().expect("overlay frame");
    assert!(!restored
        .cell((26, 7))
        .expect("overlay title cell")
        .modifier
        .contains(Modifier::DIM));
    assert!(frame.cursor.as_ref().is_some_and(|cursor| cursor.visible));

    assert!(state.handle_input_bytes(b"logs").actions.is_empty());
    let create = state.handle_input_bytes(b"\r");
    let [ClientShellAction::Endpoint { request, .. }] = &create.actions[..] else {
        panic!("new tab save should use endpoint API");
    };
    assert!(matches!(
        &request.method,
        crate::api::schema::Method::TabCreate(params)
            if params.workspace_id.as_deref() == Some("ws_1")
                && params.label.as_deref() == Some("logs")
    ));
    assert!(state.overlay.is_none());
}

#[test]
fn close_confirmation_error_becomes_client_owned_overlay_and_stable_workspace_close() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    let mut close = ClientShellInput::default();
    // Exercise the server error fallback directly: last-pane keybindings now
    // confirm locally before issuing a request.
    state.push_endpoint_method(
        crate::api::schema::Method::PaneClose(crate::api::schema::PaneTarget {
            pane_id: "pane_1".into(),
        }),
        &mut close,
    );
    let [ClientShellAction::Endpoint { request, .. }] = &close.actions[..] else {
        panic!("pane close should use endpoint API");
    };
    let request_id = request.id.clone();
    assert!(
        state
            .handle_endpoint_result(
                "boot-1",
                &request_id,
                Err(ClientShellEndpointError {
                    code: Some("confirmation_required".into()),
                    message: "confirmation required".into(),
                }),
            )
            .0
    );
    let frame = state.compose(106, 20).expect("confirmation overlay");
    let text = frame
        .cells
        .chunks(frame.width as usize)
        .map(|row| {
            row.iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("Close workspace?"));
    assert!(text.contains("1 pane"));

    let confirm = state.handle_input_bytes(b"\r");
    let [ClientShellAction::Endpoint { request, .. }] = &confirm.actions[..] else {
        panic!("confirmation should use endpoint API");
    };
    assert!(matches!(
        &request.method,
        crate::api::schema::Method::WorkspaceClose(params)
            if params.workspace_id == "ws_1" && !params.close_group
    ));
}

#[test]
fn compose_buffer_reuse_clears_mode_bar_bold_and_uncovered_chrome() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());

    state.mode = ClientShellMode::Prefix;
    let prefix_frame = state.compose(106, 20).expect("prefix mode");
    let bottom_row = frame_rows(&prefix_frame)[19].clone();
    assert!(bottom_row.contains("PREFIX"));

    state.mode = ClientShellMode::Terminal;
    let terminal_frame = state.compose(106, 20).expect("terminal mode");
    let cleared_bottom = frame_rows(&terminal_frame)[19].clone();
    assert!(
        !cleared_bottom.contains("PREFIX"),
        "stale mode bar bled through uncovered pane_surface row: {cleared_bottom:?}"
    );

    state.mode = ClientShellMode::Prefix;
    state.compose(106, 20).expect("prefix mode again");
    state.mode = ClientShellMode::Copy;
    state.copy_mode = Some(ClientCopyModeState {
        pane_id: "pane_1".into(),
        content_revision: 1,
        geometry: (4, 2),
        alternate_screen_active: false,
        cursor: crate::api::schema::PaneTextPoint { row: 0, col: 0 },
        offset_from_bottom: 0,
        max_offset_from_bottom: 0,
        entry_offset_from_bottom: 0,
        selection: None,
        search_prompt: Some(ClientCopySearchPrompt {
            direction: crate::api::schema::PaneCopySearchDirection::Forward,
            query: crate::client::shell::text_editor::TextEditor::new("hello world", false),
        }),
        search_query: String::new(),
        search_direction: None,
        search_matches: Vec::new(),
        search_total: 0,
        search_current: None,
        search_current_global: None,
        search_generation: 0,
        copy_after_search: false,
    });
    let copy_frame = state.compose(106, 20).expect("copy search mode");
    let bar_y = 19usize;
    let pane_x = state.layout(106, 20).pane_surface.x as usize;
    let bold_bit = crate::protocol::modifier_to_u16(Modifier::BOLD);
    for col in (pane_x + 8)..(pane_x + 19) {
        let cell = &copy_frame.cells[bar_y * 106 + col];
        assert_eq!(
            cell.modifier & bold_bit,
            0,
            "stale BOLD leaked onto search input cell at col {col} ({:?})",
            cell.symbol
        );
    }
}

#[test]
fn ui_sound_triggers_on_tab_switches_sidebar_collapses_and_buttons() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let click = |state: &mut ClientShellState, rect: Rect| -> ClientShellInput {
        assert!(!rect.is_empty(), "expected non-empty hit rect");
        let down =
            state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rect.x,
                row: rect.y,
                modifiers: KeyModifiers::empty(),
            })]);
        let up =
            state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: rect.x,
                row: rect.y,
                modifiers: KeyModifiers::empty(),
            })]);
        ClientShellInput {
            ui_sound: down.ui_sound.or(up.ui_sound),
            repaint: down.repaint || up.repaint,
            resize: down.resize || up.resize,
            ..ClientShellInput::default()
        }
    };

    let mut config = Config::default();
    config.ui.new_tab_button = true;
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let mut snap = snapshot();
    snap.tabs.push(ClientShellTab {
        tab_id: "tab_2".into(),
        workspace_id: "ws_1".into(),
        number: 2,
        label: "2".into(),
        custom_label: false,
        zoomed: false,
        focused: false,
        agent_status: AgentStatus::Idle,
    });
    state.enable_i9_metrics();
    state.set_snapshot(Box::new(snap));
    state.set_pane_surface(surface());
    state.compose(120, 30).expect("initial compose");

    let tab1_rect = state
        .hits
        .tabs
        .iter()
        .find(|hit| hit.tab_id == "tab_1")
        .unwrap()
        .rect;
    let tab2_rect = state
        .hits
        .tabs
        .iter()
        .find(|hit| hit.tab_id == "tab_2")
        .unwrap()
        .rect;
    assert_eq!(click(&mut state, tab1_rect).ui_sound, None);
    assert_eq!(
        click(&mut state, tab2_rect).ui_sound,
        Some(crate::sound::UiSound::Navigation)
    );

    let mut next_tab = ClientShellInput::default();
    state.record_binding(
        crate::input::KeybindMatch::Action(crate::input::KeybindAction::NextTab),
        &mut next_tab,
    );
    assert_eq!(next_tab.ui_sound, Some(crate::sound::UiSound::Navigation));

    let i9_toggle = state.hits.i9_metrics_toggle;
    assert_eq!(
        click(&mut state, i9_toggle).ui_sound,
        Some(crate::sound::UiSound::Toggle)
    );
    state.compose(120, 30).expect("after i9 collapse");

    let sort_toggle = state.hits.agent_sort_toggle;
    assert_eq!(
        click(&mut state, sort_toggle).ui_sound,
        Some(crate::sound::UiSound::Button)
    );
    let agents_toggle = state.hits.agents_section_toggle;
    assert_eq!(
        click(&mut state, agents_toggle).ui_sound,
        Some(crate::sound::UiSound::Toggle)
    );
    state.compose(120, 30).expect("after agents collapse");
    let new_workspace = state.hits.new_workspace;
    assert_eq!(
        click(&mut state, new_workspace).ui_sound,
        Some(crate::sound::UiSound::Create)
    );
    let new_tab = state.hits.new_tab;
    assert_eq!(
        click(&mut state, new_tab).ui_sound,
        Some(crate::sound::UiSound::Create)
    );
    state.compose(120, 30).expect("new tab rename overlay");
    let overlay_clear = state.hits.overlay_clear;
    let overlay_cancel = state.hits.overlay_cancel;
    assert_eq!(
        click(&mut state, overlay_clear).ui_sound,
        Some(crate::sound::UiSound::Button)
    );
    assert_eq!(
        click(&mut state, overlay_cancel).ui_sound,
        Some(crate::sound::UiSound::Focus)
    );
    state.compose(120, 30).expect("rename overlay closed");

    let new_tab = state.hits.new_tab;
    assert_eq!(
        click(&mut state, new_tab).ui_sound,
        Some(crate::sound::UiSound::Create)
    );
    state
        .compose(120, 30)
        .expect("new tab rename overlay reopened");
    assert_eq!(
        click(&mut state, Rect::new(0, 0, 1, 1)).ui_sound,
        Some(crate::sound::UiSound::Focus)
    );
    state.compose(120, 30).expect("backdrop dismissed overlay");

    let global_launcher = state.hits.global_launcher;
    assert_eq!(
        click(&mut state, global_launcher).ui_sound,
        Some(crate::sound::UiSound::Button)
    );
    state.compose(120, 30).expect("global menu open");
    assert_eq!(
        click(&mut state, global_launcher).ui_sound,
        Some(crate::sound::UiSound::Button)
    );
    state.compose(120, 30).expect("global menu closed");
    let sidebar_toggle = state.hits.sidebar_toggle;
    assert_eq!(
        click(&mut state, sidebar_toggle).ui_sound,
        Some(crate::sound::UiSound::Toggle)
    );
    state.compose(120, 30).expect("sidebar collapsed");
    let collapsed_toggle = state.hits.sidebar_toggle;
    assert_eq!(
        click(&mut state, collapsed_toggle).ui_sound,
        Some(crate::sound::UiSound::Toggle)
    );
    state.set_pane_surface(surface());
    state.compose(120, 30).expect("sidebar expanded");

    let pane_rect = state.hits.panes[0].inner_rect;
    assert_eq!(click(&mut state, pane_rect).ui_sound, None);

    let copy_rect = Rect::new(pane_rect.x, pane_rect.y, 6, 1);
    state.hits.copy_buttons.push(CopyButtonHit {
        pane_id: "pane_1".into(),
        rect: copy_rect,
        text: "echo hi".into(),
    });
    assert_eq!(
        click(&mut state, copy_rect).ui_sound,
        Some(crate::sound::UiSound::Button)
    );

    let right_click =
        state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Right),
            column: pane_rect.x + 1,
            row: pane_rect.y + 1,
            modifiers: KeyModifiers::empty(),
        })]);
    assert_eq!(right_click.ui_sound, Some(crate::sound::UiSound::Button));
    state.compose(120, 30).expect("pane context menu");
    let split_row = state
        .hits
        .context_menu_rows
        .iter()
        .find(|(_, idx)| {
            matches!(
                state.overlay.as_ref(),
                Some(ClientShellOverlay::ContextMenu(menu))
                    if menu
                        .items()
                        .get(*idx)
                        .is_some_and(|item| item.action == ClientContextMenuAction::SplitRight)
            )
        })
        .expect("split right row")
        .0;
    assert_eq!(
        click(&mut state, split_row).ui_sound,
        Some(crate::sound::UiSound::Create)
    );
    state.compose(120, 30).expect("after split right");

    let mut open_settings = ClientShellInput::default();
    state.record_binding(
        crate::input::KeybindMatch::Action(crate::input::KeybindAction::Settings),
        &mut open_settings,
    );
    assert_eq!(open_settings.ui_sound, Some(crate::sound::UiSound::Button));
    state.compose(120, 30).expect("settings open");
    let sound_tab = state
        .hits
        .settings_tabs
        .iter()
        .find(|(_, section)| *section == ClientSettingsSection::Sound)
        .expect("sound tab")
        .0;
    assert_eq!(
        click(&mut state, sound_tab).ui_sound,
        Some(crate::sound::UiSound::Navigation)
    );
    let settings_cancel = state.hits.overlay_cancel;
    assert_eq!(
        click(&mut state, settings_cancel).ui_sound,
        Some(crate::sound::UiSound::Focus)
    );
    state.compose(120, 30).expect("settings closed");

    state.hits.tab_bar_scope_toggle = Rect::new(10, 0, 5, 1);
    let scope_toggle = state.hits.tab_bar_scope_toggle;
    assert_eq!(
        click(&mut state, scope_toggle).ui_sound,
        Some(crate::sound::UiSound::Button)
    );

    let mut snap2 = snapshot();
    snap2.workspaces.push(ClientShellWorkspace {
        workspace_id: "ws_2".into(),
        active_tab_id: "tab_2".into(),
        new_workspace_cwd: "/repo2".into(),
        number: 2,
        label: "second".into(),
        custom_label: false,
        branch: None,
        git_ahead_behind: None,
        tokens: Default::default(),
        worktree: None,
        agent_status: AgentStatus::Idle,
        focused: false,
    });
    snap2.agents.push(ClientShellAgent {
        pane_id: "pane_2".into(),
        workspace_id: "ws_2".into(),
        tab_id: "tab_2".into(),
        name: Some("claude".into()),
        display_agent: Some("claude".into()),
        agent: Some("claude".into()),
        title: None,
        terminal_title: None,
        terminal_title_stripped: None,
        agent_status: AgentStatus::Idle,
        state_change_seq: 1,
        state_labels: Vec::new(),
        tokens: Default::default(),
        focused: false,
    });
    state.set_snapshot(Box::new(snap2));
    state.agents_section_collapsed = false;
    state.compose(120, 40).expect("multi workspace compose");

    let ws2_rect = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.workspace_id == "ws_2")
        .unwrap()
        .rect;
    assert_eq!(
        click(&mut state, ws2_rect).ui_sound,
        Some(crate::sound::UiSound::Workspace)
    );
    let agent2_rect = state
        .hits
        .agents
        .iter()
        .find(|(_, pane_id)| pane_id == "pane_2")
        .unwrap()
        .0;
    assert_eq!(
        click(&mut state, agent2_rect).ui_sound,
        Some(crate::sound::UiSound::Focus)
    );

    let mut single = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    single.set_snapshot(Box::new(snapshot()));
    single.set_pane_surface(surface());
    let mut single_next = ClientShellInput::default();
    single.record_binding(
        crate::input::KeybindMatch::Action(crate::input::KeybindAction::NextTab),
        &mut single_next,
    );
    assert_eq!(single_next.ui_sound, None);
}

#[test]
fn sidebar_soundboard_renders_buttons_tracks_hover_and_triggers_sounds() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.enable_i9_metrics();
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    let frame = state.compose(120, 40).expect("initial compose");

    let row0_pad = state.hits.soundboard_buttons[0]
        .expect("row0 soundboard hit")
        .0;
    let row1_pad = state.hits.soundboard_buttons[3]
        .expect("row1 soundboard hit")
        .0;
    let row2_pad = state.hits.soundboard_buttons[6]
        .expect("row2 soundboard hit")
        .0;
    assert_eq!(row0_pad.height, 2);
    assert_eq!(row1_pad.height, 2);
    assert_eq!(row2_pad.height, 2);
    assert_eq!(row0_pad.bottom(), row1_pad.y);
    assert_eq!(row1_pad.bottom(), row2_pad.y);
    assert_eq!(row2_pad.bottom() + 1, state.hits.i9_metrics_toggle.y);
    assert!(state.hits.agent_body.bottom() < row0_pad.y);

    let row_text = |y: u16| -> String {
        frame
            .cells
            .chunks(frame.width as usize)
            .nth(y as usize)
            .unwrap()[..25]
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect()
    };
    let header_row = row_text(row0_pad.y - 1);
    assert!(header_row.starts_with(" ▾ chimes"));
    assert_eq!(state.hits.soundboard_section_toggle.y, row0_pad.y - 1);
    assert!(state.hits.soundboard_section_toggle.width >= 9);
    let row0 = row_text(row0_pad.y);
    let row1 = row_text(row1_pad.y);
    let row2 = row_text(row2_pad.y);
    assert!(row0.contains("✦ orb"));
    assert!(row0.contains("◇ tap"));
    assert!(row0.contains("◈ woop"));
    assert!(row1.contains("★ tink"));
    assert!(row1.contains("◆ bell"));
    assert!(row1.contains("❖ chime"));
    assert!(row2.contains("✧ crystal"));
    assert!(row2.contains("♪ chord"));

    for (index, expected) in crate::sound::SoundboardSound::ALL.into_iter().enumerate() {
        let (rect, sound) = state.hits.soundboard_buttons[index].expect("soundboard hit");
        assert_eq!(sound, expected);
        assert_eq!(rect.height, 2);
        assert!(rect.width >= 7);

        let hovered =
            state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                column: rect.x + 1,
                row: rect.y + 1,
                modifiers: KeyModifiers::empty(),
            })]);
        assert_eq!(state.hovered_soundboard_button, Some(index));
        assert!(hovered.repaint);
        assert_eq!(hovered.prewarm_sound, index == 0);

        let clicked =
            state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rect.x + 1,
                row: rect.y + 1,
                modifiers: KeyModifiers::empty(),
            })]);
        assert_eq!(clicked.soundboard_sound, Some(expected));
        assert_eq!(clicked.ui_sound, None);
        assert!(clicked.repaint);
        assert!(state.soundboard_pressed_until[index].is_some());
        assert!(!state.sidebar_collapsed);
    }

    let after = std::time::Instant::now() + std::time::Duration::from_millis(200);
    assert!(state.tick_soundboard_press(after));
    assert!(state.soundboard_pressed_until.iter().all(Option::is_none));

    let toggle_rect = state.hits.soundboard_section_toggle;
    let collapsed =
        state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: toggle_rect.x + 1,
            row: toggle_rect.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(state.soundboard_collapsed);
    assert_eq!(collapsed.ui_sound, Some(crate::sound::UiSound::Toggle));
    assert!(collapsed.repaint);
    let collapsed_frame = state.compose(120, 40).expect("collapsed sounds compose");
    assert!(state.hits.soundboard_buttons.iter().all(Option::is_none));
    let collapsed_toggle = state.hits.soundboard_section_toggle;
    assert_eq!(collapsed_toggle.y + 2, state.hits.i9_metrics_toggle.y);
    let collapsed_header: String = collapsed_frame
        .cells
        .chunks(collapsed_frame.width as usize)
        .nth(collapsed_toggle.y as usize)
        .unwrap()[..25]
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(collapsed_header.starts_with(" ▸ chimes"));

    let expanded =
        state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: collapsed_toggle.x + 1,
            row: collapsed_toggle.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(!state.soundboard_collapsed);
    assert_eq!(expanded.ui_sound, Some(crate::sound::UiSound::Toggle));
    state.compose(120, 40).expect("re-expanded sounds compose");
    assert!(state.hits.soundboard_buttons.iter().all(Option::is_some));
}

#[test]
fn sidebar_pulse_section_renders_above_i9_switches_ranges_and_emits_kitty_graphics() {
    use crossterm::event::{MouseButton, MouseEventKind};

    let mut default_state =
        ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    default_state.enable_i9_metrics();
    default_state.set_kitty_graphics_enabled(true);
    default_state.set_graphics_cell_size(16, 28);
    default_state.set_snapshot(Box::new(snapshot()));
    default_state.set_pane_surface(surface());
    let default_frame = default_state
        .compose(120, 64)
        .expect("default compose hides pulse");
    assert!(default_state.hits.pulse_section_toggle.is_empty());
    assert!(default_state.hits.pulse_canvas.is_empty());
    assert!(!default_state.pulse_animation_active());
    assert!(default_frame.graphics.is_empty());

    let mut feed_cfg = Config::default();
    feed_cfg.ui.pulse.feed_url = Some("http://127.0.0.1:3999/pulse".into());
    let mut feed_state = ClientShellState::new(ClientShellConfig::from_config(&feed_cfg));
    feed_state.enable_i9_metrics();
    feed_state.set_kitty_graphics_enabled(true);
    feed_state.set_graphics_cell_size(16, 28);
    feed_state.set_snapshot(Box::new(snapshot()));
    feed_state.set_pane_surface(surface());
    let syncing = feed_state.compose(120, 64).expect("syncing feed compose");
    assert!(!feed_state.hits.pulse_section_toggle.is_empty());
    assert_eq!(feed_state.hits.pulse_canvas.height, 4);
    assert!(feed_state.hits.pulse_canvas.bottom() < feed_state.hits.i9_metrics_toggle.y);
    assert!(feed_state.hits.soundboard_section_toggle.y < feed_state.hits.pulse_section_toggle.y);
    assert!(!syncing.graphics.is_empty());
    assert!(!feed_state.pulse_animation_active());

    let header_row: String = syncing
        .cells
        .chunks(syncing.width as usize)
        .nth(feed_state.hits.pulse_section_toggle.y as usize)
        .unwrap()[..25]
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(header_row.contains("▾ pulse"));
    assert!(!header_row.contains('∿'));

    let kpi_y = feed_state.hits.pulse_section_toggle.y + 1;
    let sync_kpi: String = syncing
        .cells
        .chunks(syncing.width as usize)
        .nth(kpi_y as usize)
        .unwrap()[..25]
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(sync_kpi.contains("sync..."));

    let toggle = feed_state.hits.pulse_section_toggle;
    let collapsed =
        feed_state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: toggle.x + 1,
            row: toggle.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(feed_state.pulse_collapsed);
    assert_eq!(collapsed.ui_sound, Some(crate::sound::UiSound::Toggle));
    let collapsed_frame = feed_state
        .compose(120, 64)
        .expect("collapsed pulse compose");
    assert!(feed_state.hits.pulse_canvas.is_empty());
    let cleanup =
        String::from_utf8_lossy(&collapsed_frame.graphics.into_inline_bytes()).into_owned();
    assert!(cleanup.contains("a=d,d=I,i="));

    let toggle_expand = feed_state.hits.pulse_section_toggle;
    let _ =
        feed_state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: toggle_expand.x + 1,
            row: toggle_expand.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(!feed_state.pulse_collapsed);
    feed_state.compose(120, 64).expect("re-expanded pulse");

    let payload = super::super::pulse_metrics::PulseFeedPayload {
        label: "bal".into(),
        status: "live".into(),
        updated_epoch: 100,
        value: "$42.50".into(),
        default_range: "Y".into(),
        ranges: vec![
            super::super::pulse_metrics::PulseFeedRange {
                key: "M".into(),
                ref_line: None,
                points: vec![0.56, 0.56, 0.56, 0.56],
                focus_index: Some(3),
            },
            super::super::pulse_metrics::PulseFeedRange {
                key: "Y".into(),
                ref_line: Some(0.4),
                points: vec![0.9, 0.6, 0.4, 0.3],
                focus_index: Some(3),
            },
            super::super::pulse_metrics::PulseFeedRange {
                key: "YTD".into(),
                ref_line: Some(0.5),
                points: vec![0.8, 0.6, 0.5, 0.4],
                focus_index: Some(3),
            },
        ],
    };
    assert!(feed_state
        .apply_pulse_feed_update(super::super::PulseFeedUpdate::Snapshot(Box::new(payload))));
    feed_state.sidebar_width = 18;
    let live_frame = feed_state.compose(119, 83).expect("live feed compose");
    assert_eq!(feed_state.hits.pulse_canvas.height, 4);
    let kpi_y = feed_state.hits.pulse_section_toggle.y + 1;
    let live_kpi: String = live_frame
        .cells
        .chunks(live_frame.width as usize)
        .nth(kpi_y as usize)
        .unwrap()[..18]
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(live_kpi.contains("$42.50"));
    assert!(!live_kpi.contains("pk"));

    let footer_y = feed_state.hits.pulse_canvas.bottom();
    let live_footer: String = live_frame
        .cells
        .chunks(live_frame.width as usize)
        .nth(footer_y as usize)
        .unwrap()[..18]
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(live_footer.contains("M Y YTD"));
    assert!(!live_footer.contains('$'));

    let m_tab = feed_state.hits.pulse_range_tabs[0];
    let ytd_tab = feed_state.hits.pulse_range_tabs[2];
    assert!(!m_tab.is_empty());
    assert!(!ytd_tab.is_empty());
    assert_eq!(feed_state.pulse_metrics.active_range_index(), Some(1));
    let click_m =
        feed_state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: m_tab.x,
            row: m_tab.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert_eq!(click_m.ui_sound, Some(crate::sound::UiSound::Navigation));
    assert_eq!(feed_state.pulse_metrics.active_range_index(), Some(0));

    let click_ytd =
        feed_state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: ytd_tab.x,
            row: ytd_tab.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert_eq!(click_ytd.ui_sound, Some(crate::sound::UiSound::Navigation));
    assert_eq!(feed_state.pulse_metrics.active_range_index(), Some(2));
}
