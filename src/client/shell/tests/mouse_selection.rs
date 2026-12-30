use super::*;

#[test]
fn selection_repaint_cadence_keeps_one_deadline_and_flushes_when_input_stops() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    let now = std::time::Instant::now();
    let ms = std::time::Duration::from_millis;
    state.last_composed_at = Some(now);
    for elapsed in [1, 4, 8, 12, 15] {
        assert!(!state.request_selection_drag_repaint(now + ms(elapsed)));
        assert_eq!(state.selection_repaint_deadline, Some(now + ms(16)));
    }
    assert_eq!(state.timer_delay(now + ms(8)), ms(8));
    assert!(!state.tick_selection_autoscroll(now + ms(15)).repaint);
    assert!(state.tick_selection_autoscroll(now + ms(16)).repaint);
    assert!(state.selection_repaint_deadline.is_none());
    assert!(!state.tick_selection_autoscroll(now + ms(17)).repaint);
}

#[test]
fn selection_repaint_cadence_allows_immediate_paint_when_due() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    let now = std::time::Instant::now();
    assert!(state.request_selection_drag_repaint(now));
    state.last_composed_at = Some(now);
    assert!(state.request_selection_drag_repaint(now + std::time::Duration::from_millis(16)));
    assert!(state.selection_repaint_deadline.is_none());
}

#[test]
fn selection_repaint_cadence_does_not_leave_work_after_another_composition() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    let now = std::time::Instant::now();
    state.selection_repaint_deadline = Some(now);
    state.compose(106, 20).expect("frame");
    assert!(state.selection_repaint_deadline.is_none());
    assert!(!state.tick_selection_autoscroll(now).repaint);
}

#[test]
fn selection_release_copies_latest_position_before_deferred_paint() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("pane frame");
    let pane = state.hits.panes[0].clone();
    let mut mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: pane.inner_rect.x,
        row: pane.inner_rect.y,
        modifiers: KeyModifiers::empty(),
    };
    state.handle_raw_events(vec![RawInputEvent::Mouse(mouse)]);
    mouse.kind = MouseEventKind::Drag(MouseButton::Left);
    mouse.column += 2;
    state.handle_raw_events(vec![RawInputEvent::Mouse(mouse)]);
    state.selection_repaint_deadline = Some(std::time::Instant::now());
    mouse.kind = MouseEventKind::Up(MouseButton::Left);
    let release = state.handle_raw_events(vec![RawInputEvent::Mouse(mouse)]);
    assert!(release.repaint);
    assert!(matches!(
        &release.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(&request.method,
                crate::api::schema::Method::PaneSelectionRead(params)
                    if params.cursor == crate::api::schema::PaneTextPoint { row: 0, col: 2 })
    ));
    state.compose(106, 20).expect("release frame");
    assert!(state.selection_repaint_deadline.is_none());
}

#[test]
fn ctrl_click_routes_link_activation_through_endpoint_then_client_host() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("pane frame");
    let pane = state.hits.panes[0].clone();
    let down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: pane.inner_rect.x + 2,
        row: pane.inner_rect.y + 1,
        modifiers: KeyModifiers::CONTROL,
    };
    let activate = state.handle_raw_events(vec![RawInputEvent::Mouse(down)]);
    let [ClientShellAction::Endpoint { request, .. }] = &activate.actions[..] else {
        panic!("expected link activation request");
    };
    let request_id = request.id.clone();
    assert!(matches!(
        &request.method,
        crate::api::schema::Method::PaneLinkActivate(params)
            if params.pane_id == "pane_1" && params.viewport_row == 1 && params.col == 2
    ));

    let up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        ..down
    };
    let held = state.handle_raw_events(vec![RawInputEvent::Mouse(up)]);
    assert!(held.requests.is_empty() && held.actions.is_empty());
    let (_, actions) = state.handle_endpoint_result(
        "boot-1",
        &request_id,
        Ok(crate::api::schema::ResponseResult::PaneLinkActivated {
            url: Some("https://example.test".to_owned()),
            handled: false,
        }),
    );
    assert!(matches!(
        &actions[..],
        [ClientShellAction::OpenSafeWebUrl(url)] if url == "https://example.test"
    ));
    assert!(!state.url_click_consumes_until_up);

    let activate = |state: &mut ClientShellState, url: &str, handled| {
        let click = state.handle_raw_events(vec![RawInputEvent::Mouse(down)]);
        let [ClientShellAction::Endpoint { request, .. }] = &click.actions[..] else {
            panic!("expected link activation request");
        };
        state.handle_raw_events(vec![RawInputEvent::Mouse(up)]);
        state
            .handle_endpoint_result(
                "boot-1",
                &request.id,
                Ok(crate::api::schema::ResponseResult::PaneLinkActivated {
                    url: Some(url.into()),
                    handled,
                }),
            )
            .1
    };
    for url in [
        "https://example.test",
        "file:///C:/Code/note.md",
        "obsidian://open?vault=meta",
    ] {
        assert!(
            activate(&mut state, url, true).is_empty(),
            "claimed links belong to plugins"
        );
        if !url.starts_with("https:") {
            assert!(
                matches!(
                    &activate(&mut state, url, false)[..],
                    [ClientShellAction::ReplayMouse(_)]
                ),
                "unclaimed non-web links must not open externally"
            );
        }
    }
    let click = state.handle_raw_events(vec![RawInputEvent::Mouse(down)]);
    let [ClientShellAction::Endpoint { request, .. }] = &click.actions[..] else {
        panic!("expected link activation request");
    };
    let (_, actions) = state.handle_endpoint_result(
        "boot-1",
        &request.id,
        Err(ClientShellEndpointError {
            code: Some("plugin_link_failed".into()),
            message: "Plugin could not start".into(),
        }),
    );
    assert!(
        actions.is_empty(),
        "claimed-link errors must not fall through"
    );
    assert!(state.visible_endpoint_notice.is_some());
    state.handle_raw_events(vec![RawInputEvent::Mouse(up)]);

    // Pane apps can still request mouse reporting when Herdr capture is off.
    state.config.mouse_capture = false;
    let mut pane_surface = surface();
    pane_surface.panes[0].mouse_reporting = true;
    state.set_pane_surface(pane_surface);
    state.compose(106, 20).expect("capture-off pane frame");
    let native = state.handle_raw_events(vec![RawInputEvent::Mouse(down)]);
    assert!(!native.actions.iter().any(|action| matches!(action,
        ClientShellAction::Endpoint { request, .. }
            if matches!(request.method, crate::api::schema::Method::PaneLinkActivate(_)))));
    assert!(matches!(&native.requests[..],
        [ClientMessage::ClientShellPaneInput { events, .. }]
            if matches!(&events[..], [ClientPaneInputEvent::Mouse { modifiers, .. }]
                if *modifiers == KeyModifiers::CONTROL.bits())));
    assert!(state.selection.is_none());
}

#[test]
fn ctrl_click_without_a_link_replays_the_original_gesture() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("pane frame");
    let pane = state.hits.panes[0].clone();
    let down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: pane.inner_rect.x + 2,
        row: pane.inner_rect.y + 1,
        modifiers: KeyModifiers::CONTROL,
    };
    let activate = state.handle_raw_events(vec![RawInputEvent::Mouse(down)]);
    let request_id = match &activate.actions[..] {
        [ClientShellAction::Endpoint { request, .. }] => request.id.clone(),
        _ => panic!("expected link activation request"),
    };
    let (_, actions) = state.handle_endpoint_result(
        "boot-1",
        &request_id,
        Ok(crate::api::schema::ResponseResult::PaneLinkActivated {
            url: None,
            handled: false,
        }),
    );
    assert!(matches!(
        &actions[..],
        [ClientShellAction::ReplayMouse(events)] if events == &vec![down]
    ));
    let replay = match actions.into_iter().next().expect("replay action") {
        ClientShellAction::ReplayMouse(events) => state.replay_mouse_events(events),
        _ => unreachable!(),
    };
    assert!(matches!(
        &replay.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(request.method, crate::api::schema::Method::PaneFocus(_))
    ));
    assert!(state.selection.is_some());
}

#[test]
fn pane_split_drag_uses_projected_handle_and_stable_tab_path() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    let mut pane_surface = surface();
    pane_surface.splits.push(PaneSurfaceSplit {
        direction: PaneSurfaceSplitDirection::Horizontal,
        pos: 40,
        area: SurfaceRect {
            x: 0,
            y: 0,
            width: 80,
            height: 19,
        },
        hit_rect: SurfaceRect {
            x: 40,
            y: 0,
            width: 1,
            height: 19,
        },
        path: vec![false, true],
    });
    state.set_pane_surface(pane_surface);
    state.compose(106, 20).expect("split pane surface");
    let split = state.hits.pane_splits[0].clone();

    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: split.hit_rect.x,
        row: split.hit_rect.y + 2,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(matches!(
        state.chrome_drag,
        Some(ClientChromeDrag::PaneSplit { .. })
    ));
    let mut replacement = snapshot();
    replacement.revision = 2;
    replacement
        .tab_bar_right
        .push(crate::protocol::ClientShellTabStatusSegment {
            text: "updated".into(),
            accent: false,
        });
    let mut replacement_surface = surface();
    replacement_surface.projection_revision = 2;
    replacement_surface.splits.push(PaneSurfaceSplit {
        direction: PaneSurfaceSplitDirection::Horizontal,
        pos: 40,
        area: SurfaceRect {
            x: 0,
            y: 0,
            width: 80,
            height: 19,
        },
        hit_rect: SurfaceRect {
            x: 40,
            y: 0,
            width: 1,
            height: 19,
        },
        path: vec![false, true],
    });
    state.set_snapshot(Box::new(replacement));
    state.set_pane_surface(replacement_surface);
    let drag = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: split.area.x + 48,
        row: split.hit_rect.y + 2,
        modifiers: KeyModifiers::empty(),
    })]);
    let [ClientShellAction::Endpoint { request, .. }] = &drag.actions[..] else {
        panic!("pane split drag should use endpoint API");
    };
    assert!(matches!(
        &request.method,
        crate::api::schema::Method::LayoutSetSplitRatio(params)
            if params.tab_id.as_deref() == Some("tab_1")
                && params.path == vec![false, true]
                && (params.ratio - 0.6).abs() < f32::EPSILON
    ));
    let release =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: split.area.x + 48,
            row: split.hit_rect.y + 2,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(release.actions.is_empty());
    assert!(state.chrome_drag.is_none());
}

#[test]
fn disabled_mouse_chrome_keeps_tab_wheel_but_removes_split_drag_hits() {
    let mut config = Config::default();
    config.ui.mouse_capture = false;
    let mut projected = snapshot();
    let mut second_tab = projected.tabs[0].clone();
    second_tab.tab_id = "tab_2".into();
    second_tab.number = 2;
    second_tab.label = "2".into();
    second_tab.focused = false;
    projected.tabs.push(second_tab);
    let mut pane_surface = surface();
    pane_surface.splits.push(PaneSurfaceSplit {
        direction: PaneSurfaceSplitDirection::Horizontal,
        pos: 40,
        area: SurfaceRect {
            x: 0,
            y: 0,
            width: 80,
            height: 19,
        },
        hit_rect: SurfaceRect {
            x: 40,
            y: 0,
            width: 1,
            height: 19,
        },
        path: Vec::new(),
    });
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    state.set_snapshot(Box::new(projected));
    state.set_pane_surface(pane_surface);
    state.compose(106, 20).expect("mouse-disabled shell");
    assert!(state.hits.pane_splits.is_empty());
    let first_tab = state.hits.tabs[0].rect;
    let wheel = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: first_tab.x,
        row: first_tab.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(matches!(
        &wheel.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(
                &request.method,
                crate::api::schema::Method::TabFocus(target) if target.tab_id == "tab_2"
            )
    ));
}

#[test]
fn client_double_click_selects_word_and_copies_only_after_release() {
    for (copy_on_select, release_before_response) in [(false, true), (true, false)] {
        let mut state = word_drag_state(copy_on_select);
        let initial = start_word_drag(&mut state);
        let release = MouseEventKind::Up(MouseButton::Left);
        if release_before_response {
            assert!(word_drag_mouse(&mut state, release, 0, 8)
                .actions
                .is_empty());
        }
        let mut actions = word_row_reply(&mut state, &initial, "alpha bravo charlie");
        if !release_before_response {
            assert!(actions.is_empty(), "holding the second press must not copy");
            assert!(state.selection.as_ref().unwrap().is_in_progress());
            state.tick_copy_feedback(std::time::Instant::now() + std::time::Duration::from_secs(1));
            assert!(state.selection.as_ref().unwrap().is_visible());
            assert!(state.copy_feedback.is_none());
            actions = word_drag_mouse(&mut state, release, 0, 8).actions;
        }
        assert!(state.selection.as_ref().unwrap().is_finalized());
        assert_eq!(
            state.selection.as_ref().unwrap().ordered_cells(),
            ((0, 6), (0, 10))
        );
        assert!(
            word_drag_mouse(&mut state, release, 0, 8)
                .actions
                .is_empty(),
            "copy only once"
        );
        if copy_on_select {
            assert!(
                matches!(&actions[..], [ClientShellAction::Endpoint { request, .. }]
                if matches!(&request.method, crate::api::schema::Method::PaneSelectionRead(params)
                    if params.anchor.col == 6 && params.cursor.col == 10))
            );
            let copied = word_row_reply(&mut state, &word_read_id(&actions), "bravo");
            assert!(
                matches!(&copied[..], [ClientShellAction::ClipboardWrite(bytes)] if bytes == b"bravo")
            );
            assert!(state.tick_copy_feedback(state.selection_highlight_clear_deadline.unwrap()));
            assert!(state.selection.is_none());
        } else {
            assert!(actions.is_empty(), "manual selection must not auto-copy");
            state.tick_copy_feedback(std::time::Instant::now() + std::time::Duration::from_secs(1));
            assert!(
                state.selection.is_some(),
                "manual selection must not expire"
            );
        }
    }
}

fn word_drag_state(copy_on_select: bool) -> ClientShellState {
    let mut config = Config::default();
    config.ui.copy_on_select = copy_on_select;
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    state.set_snapshot(Box::new(snapshot()));
    let mut pane_surface = surface();
    let buffer = Buffer::with_lines([
        "alpha bravo charlie",
        "delta echo foxtrot ",
        "golf hotel india   ",
    ]);
    pane_surface.frame = FrameData::from_ratatui_buffer_with_hyperlinks(&buffer, None, &[]);
    pane_surface.panes[0].rect.width = 19;
    pane_surface.panes[0].rect.height = 3;
    pane_surface.panes[0].inner_rect = pane_surface.panes[0].rect;
    state.set_pane_surface(pane_surface);
    state.compose(106, 20).expect("composed frame");
    state
}

fn word_drag_mouse(
    state: &mut ClientShellState,
    kind: MouseEventKind,
    row: u16,
    col: u16,
) -> ClientShellInput {
    let pane = state.hits.panes[0].clone();
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind,
        column: pane.inner_rect.x + col,
        row: pane.inner_rect.y + row,
        modifiers: KeyModifiers::empty(),
    })])
}

fn word_read_id(actions: &[ClientShellAction]) -> String {
    actions
        .iter()
        .find_map(|action| match action {
            ClientShellAction::Endpoint { request, .. }
                if matches!(
                    request.method,
                    crate::api::schema::Method::PaneSelectionRead(_)
                ) =>
            {
                Some(request.id.clone())
            }
            _ => None,
        })
        .expect("selection read")
}

fn word_row_reply(state: &mut ClientShellState, id: &str, text: &str) -> Vec<ClientShellAction> {
    state
        .handle_endpoint_result(
            "boot-1",
            id,
            Ok(crate::api::schema::ResponseResult::PaneSelection {
                pane_id: "pane_1".into(),
                text: text.into(),
            }),
        )
        .1
}

fn start_word_drag(state: &mut ClientShellState) -> String {
    word_drag_mouse(state, MouseEventKind::Down(MouseButton::Left), 0, 8);
    word_drag_mouse(state, MouseEventKind::Up(MouseButton::Left), 0, 8);
    assert!(state.selection.is_none(), "plain clicks must not select");
    let second = word_drag_mouse(state, MouseEventKind::Down(MouseButton::Left), 0, 8);
    assert!(second.actions.iter().any(|action| matches!(action, ClientShellAction::Endpoint { request, .. }
        if matches!(&request.method, crate::api::schema::Method::PaneSelectionRead(params)
            if params.anchor.col == 0 && params.cursor.col == state.hits.panes[0].inner_rect.width - 1))));
    word_read_id(&second.actions)
}

#[test]
fn double_click_drag_selects_whole_words_in_both_directions() {
    let mut state = word_drag_state(false);
    let initial = start_word_drag(&mut state);
    word_row_reply(&mut state, &initial, "alpha bravo charlie");
    for (col, expected) in [
        (14, ((0, 6), (0, 18))),
        (2, ((0, 0), (0, 10))),
        (8, ((0, 6), (0, 10))),
        (11, ((0, 6), (0, 11))),
        (16, ((0, 6), (0, 18))),
    ] {
        let motion = word_drag_mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), 0, col);
        assert!(
            motion.actions.is_empty(),
            "reuse the row while dragging within it"
        );
        assert_eq!(state.selection.as_ref().unwrap().ordered_cells(), expected);
    }
    assert!(
        word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 16)
            .actions
            .is_empty()
    );
    assert!(state.selection.as_ref().unwrap().is_finalized());
}

#[test]
fn double_click_drag_waits_for_latest_row_before_copying() {
    for release_before_anchor in [false, true] {
        let mut state = word_drag_state(true);
        let initial = start_word_drag(&mut state);
        if !release_before_anchor {
            assert!(word_row_reply(&mut state, &initial, "alpha bravo charlie").is_empty());
        }
        let first_motion =
            word_drag_mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), 1, 8);
        for col in [1, 3, 7] {
            assert!(
                word_drag_mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), 2, col)
                    .actions
                    .is_empty()
            );
        }
        assert!(
            word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 2, 7)
                .actions
                .is_empty()
        );
        let final_read = if release_before_anchor {
            word_row_reply(&mut state, &initial, "alpha bravo charlie")
        } else {
            word_row_reply(
                &mut state,
                &word_read_id(&first_motion.actions),
                "delta echo foxtrot",
            )
        };
        assert!(
            matches!(&final_read[..], [ClientShellAction::Endpoint { request, .. }]
            if matches!(&request.method, crate::api::schema::Method::PaneSelectionRead(params)
                if params.anchor.row == 2 && params.cursor.row == 2))
        );
        let copy = word_row_reply(&mut state, &word_read_id(&final_read), "golf hotel india");
        assert!(
            matches!(&copy[..], [ClientShellAction::Endpoint { request, .. }]
            if matches!(&request.method, crate::api::schema::Method::PaneSelectionRead(params)
                if params.anchor == crate::api::schema::PaneTextPoint { row: 0, col: 6 }
                    && params.cursor == crate::api::schema::PaneTextPoint { row: 2, col: 9 }))
        );
        let copied = word_row_reply(
            &mut state,
            &word_read_id(&copy),
            "bravo charlie\ndelta echo foxtrot\ngolf hotel",
        );
        assert!(
            matches!(&copied[..], [ClientShellAction::ClipboardWrite(bytes)]
            if bytes == b"bravo charlie\ndelta echo foxtrot\ngolf hotel")
        );
    }
}

#[test]
fn double_click_drag_ignores_row_reply_after_typing_or_new_click() {
    for typing in [false, true] {
        let mut state = word_drag_state(false);
        let initial = start_word_drag(&mut state);
        word_row_reply(&mut state, &initial, "alpha bravo charlie");
        let drag = word_drag_mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), 1, 8);
        let row_id = word_read_id(&drag.actions);
        if typing {
            state.handle_input_bytes(b"x");
        } else {
            word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 0);
            word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 0);
        }
        assert!(word_row_reply(&mut state, &row_id, "delta echo foxtrot").is_empty());
        assert!(state.selection.is_none());
    }
}

#[test]
fn double_click_drag_survives_focus_lag_after_anchor_reply() {
    let mut state = word_drag_state(true);
    let initial = start_word_drag(&mut state);
    word_row_reply(&mut state, &initial, "alpha bravo charlie");
    let mut lagging = snapshot();
    lagging.focused_pane_id = None;
    lagging.panes[0].focused = false;
    state.set_snapshot(Box::new(lagging));
    assert!(state.selection.is_some());
    word_drag_mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), 0, 14);
    assert_eq!(
        state.selection.as_ref().unwrap().ordered_cells(),
        ((0, 6), (0, 18))
    );
    let released = word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 14);
    assert_eq!(released.actions.len(), 1);
}

#[test]
fn double_click_drag_invalidates_cached_boundaries_outside_selected_cells() {
    for copy_on_select in [false, true] {
        let mut state = word_drag_state(copy_on_select);
        let initial = start_word_drag(&mut state);
        word_row_reply(&mut state, &initial, "alpha bravo charlie");
        let mut changed = state.pane_surface.as_ref().unwrap().clone();
        changed.surface_revision += 1;
        changed.panes[0].content_revision += 2;
        changed.frame.cells[14].symbol = " ".into();
        state.set_pane_surface(changed);
        assert!(
            state.selection.is_none(),
            "unchanged selected cells do not validate cached boundaries outside the selection"
        );
        assert!(
            word_drag_mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), 0, 14)
                .actions
                .is_empty()
        );
        assert!(
            word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 14)
                .actions
                .is_empty()
        );
        assert!(state.selection.is_none());
    }
}

#[test]
fn reconnect_word_selection_tracks_content_changes() {
    for content_changed in [false, true] {
        let mut state = word_drag_state(true);
        let initial = start_word_drag(&mut state);
        word_row_reply(&mut state, &initial, "alpha bravo charlie");
        let mut next_surface = state.pane_surface.as_ref().unwrap().clone();
        if content_changed {
            next_surface.panes[0].content_revision += 2;
            next_surface.frame.cells[14].symbol = " ".into();
        }
        let endpoint_id = state.active_endpoint_id.clone();
        let snapshot = state.snapshot.as_ref().unwrap().clone();
        state.mark_endpoint_disconnected(&endpoint_id);
        state.cache_endpoint_snapshot_inactive_for_generation(&endpoint_id, 1, snapshot);
        state.set_endpoint_status(
            &endpoint_id,
            crate::client::endpoint::ClientEndpointStatus::Online,
        );
        assert!(state.activate_endpoint_projection(&endpoint_id));
        state.set_pane_surface(next_surface);

        assert_eq!(state.selection.is_some(), !content_changed);
        assert_eq!(state.word_selection_gesture.is_some(), !content_changed);
    }
}

#[test]
fn double_click_release_ignores_reply_after_focus_or_content_changes() {
    for focus_changed in [false, true] {
        let mut state = word_drag_state(true);
        let initial = start_word_drag(&mut state);
        word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 8);
        if focus_changed {
            let mut lagging = snapshot();
            lagging.focused_pane_id = None;
            lagging.panes[0].focused = false;
            state.set_snapshot(Box::new(lagging));
            let mut unfocused = snapshot();
            unfocused.focused_pane_id = Some("pane_2".into());
            unfocused.panes[0].focused = false;
            let mut other = unfocused.panes[0].clone();
            other.pane_id = "pane_2".into();
            other.focused = true;
            unfocused.panes.push(other);
            state.set_snapshot(Box::new(unfocused));
        } else {
            let mut changed = state.pane_surface.as_ref().unwrap().clone();
            changed.surface_revision += 1;
            changed.panes[0].content_revision += 2;
            state.set_pane_surface(changed);
        }
        assert!(
            word_row_reply(&mut state, &initial, "alpha bravo charlie").is_empty(),
            "a stale released gesture must not copy"
        );
        assert!(state.selection.is_none());
    }
}

#[test]
fn double_click_drag_resize_cancels_pending_word_lookup() {
    for anchor_ready in [false, true] {
        let mut state = word_drag_state(true);
        let initial = start_word_drag(&mut state);
        let pending = if anchor_ready {
            word_row_reply(&mut state, &initial, "alpha bravo charlie");
            let motion = word_drag_mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), 1, 8);
            word_read_id(&motion.actions)
        } else {
            initial
        };
        word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 1, 8);
        let mut resized = state.pane_surface.as_ref().unwrap().clone();
        resized.surface_revision += 1;
        resized.panes[0].rect.width += 5;
        resized.panes[0].inner_rect.width += 5;
        state.set_pane_surface(resized);
        assert!(word_row_reply(&mut state, &pending, "alpha bravo charlie extra").is_empty());
        assert!(
            state.selection.is_none(),
            "a late reply must not restore a resized selection"
        );
        assert!(state.selection_autoscroll.is_none());
    }
}

#[test]
fn double_click_drag_autoscroll_keeps_absolute_word_anchor() {
    let mut state = word_drag_state(false);
    state.hits.panes[0].scroll = Some(crate::pane::ScrollMetrics {
        max_offset_from_bottom: 10,
        offset_from_bottom: 5,
        viewport_rows: 3,
    });
    let initial = start_word_drag(&mut state);
    word_row_reply(&mut state, &initial, "alpha bravo charlie");
    word_drag_mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), 0, 14);
    let tick = state.tick_selection_autoscroll(state.selection_autoscroll_deadline.unwrap());
    word_row_reply(
        &mut state,
        &word_read_id(&tick.actions),
        "delta echo foxtrot",
    );
    assert_eq!(
        state.selection.as_ref().unwrap().ordered_cells(),
        ((4, 11), (5, 10))
    );
    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 14);
    assert!(state.selection.as_ref().unwrap().is_finalized());
    assert!(state.selection_autoscroll.is_none());
}

#[test]
fn pane_content_updates_preserve_live_ranges_until_geometry_or_screen_changes() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    let surface_at = |surface_revision, content_revision, alternate_screen_active| {
        let mut pane_surface = surface();
        pane_surface.surface_revision = surface_revision;
        pane_surface.panes[0].content_revision = content_revision;
        pane_surface.panes[0].scroll = Some(crate::protocol::PaneSurfaceScrollMetrics {
            offset_from_bottom: 0,
            max_offset_from_bottom: 11,
            viewport_rows: 2,
        });
        pane_surface.panes[0].alternate_screen_active = alternate_screen_active;
        pane_surface
    };
    state.set_pane_surface(surface_at(1, 0, true));
    state.compose(106, 20).expect("composed frame");
    let pane = state.hits.panes[0].clone();
    let mouse = |kind, column, row| {
        RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::empty(),
        })
    };

    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        pane.inner_rect.x,
        pane.inner_rect.y + 1,
    )]);
    let mut updated_surface = surface_at(2, 2, true);
    updated_surface.frame.cells[0].symbol = "W".into();
    state.set_pane_surface(updated_surface);
    state.compose(106, 20).expect("updated frame");

    let drag = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        pane.inner_rect.x + 1,
        pane.inner_rect.y + 1,
    )]);

    assert!(drag.repaint || state.selection_repaint_deadline.is_some());
    let selection = state.selection.as_ref().expect("visible selection");
    assert!(selection.is_visible());
    assert_eq!(selection.ordered_cells(), ((12, 0), (12, 1)));

    let mut replaced_surface = surface_at(3, 4, true);
    replaced_surface.frame.cells[4].symbol = "X".into();
    state.set_pane_surface(replaced_surface);
    assert_eq!(
        state.selection.as_ref().unwrap().ordered_cells(),
        ((12, 0), (12, 1))
    );

    // The selected row can leave the viewport during a drag. A later patch,
    // including an in-flight content revision, must keep that absolute range.
    let mut scrolled = surface_at(4, 5, true);
    scrolled.panes[0]
        .scroll
        .as_mut()
        .unwrap()
        .offset_from_bottom = 2;
    assert!(matches!(
        state.apply_pane_surface_patch(crate::protocol::PaneSurfacePatch {
            boot_id: scrolled.boot_id,
            projection_revision: scrolled.projection_revision,
            base_surface_revision: 3,
            surface_revision: 4,
            panes: scrolled.panes,
            rows: vec![],
            cursor: scrolled.frame.cursor,
        }),
        super::super::surface_patch::ClientPaneSurfacePatchOutcome::Applied(_)
    ));
    assert!(state.selection.as_ref().unwrap().is_in_progress());
    assert_eq!(
        state.selection.as_ref().unwrap().ordered_cells(),
        ((12, 0), (12, 1))
    );

    for (surface_revision, content_revision, width, alternate_screen_active) in
        [(5, 6, 4, false), (6, 8, 3, false)]
    {
        state.selection = Some(crate::selection::Selection::absolute_anchor(
            "pane_1".to_owned(),
            (12, 0),
        ));
        let mut changed_surface =
            surface_at(surface_revision, content_revision, alternate_screen_active);
        changed_surface.panes[0].inner_rect.width = width;
        changed_surface.panes[0].alternate_screen_active = alternate_screen_active;
        state.set_pane_surface(changed_surface);
        assert!(state.selection.is_none());
    }
}

#[test]
fn pane_mouse_input_keeps_stable_target_and_endpoint_encoding() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    let mut pane_surface = surface();
    pane_surface.panes[0].mouse_reporting = true;
    state.set_pane_surface(pane_surface);
    state.compose(106, 20).expect("composed frame");
    let pane = state.hits.panes[0].clone();

    let click = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: pane.inner_rect.x + 2,
        row: pane.inner_rect.y + 1,
        modifiers: KeyModifiers::ALT,
    })]);
    let [ClientMessage::ClientShellPaneInput { pane_id, events }] = &click.requests[..] else {
        panic!("pane application click should use targeted canonical input");
    };
    assert_eq!(pane_id, "pane_1");
    assert!(matches!(
        &events[..],
        [ClientPaneInputEvent::Mouse {
            kind: crate::protocol::ClientMouseKind::Down(
                crate::protocol::ClientMouseButton::Left
            ),
            position: ClientMousePosition::Cell { column: 2, row: 1 },
            modifiers,
            ..
        }] if *modifiers == KeyModifiers::ALT.bits()
    ));
    let moved = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Moved,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::ALT,
    })]);
    assert!(moved.requests.is_empty());
    assert!(state.pane_mouse_gesture.is_some());
    state.hits.panes.clear();
    let release =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::ALT,
        })]);
    assert!(matches!(
        &release.requests[..],
        [ClientMessage::ClientShellPaneInput { pane_id, events }]
            if pane_id == "pane_1"
                && matches!(
                    &events[..],
                    [ClientPaneInputEvent::Mouse {
                        kind: crate::protocol::ClientMouseKind::Up(
                            crate::protocol::ClientMouseButton::Left
                        ),
                        ..
                    }]
                )
    ));
    assert!(state.pane_mouse_gesture.is_none());
}

#[test]
fn pane_pixel_mouse_preserves_pane_relative_pixel_coordinates() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    let mut pane_surface = surface();
    pane_surface.panes[0].mouse_reporting = true;
    pane_surface.panes[0].sgr_pixel_mouse = true;
    pane_surface.panes[0].pixel_width = 39;
    pane_surface.panes[0].pixel_height = 38;
    state.set_pane_surface(pane_surface);
    state.compose(106, 20).expect("composed frame");
    let pane = state.hits.panes[0].clone();
    let geometry =
        crate::input::mouse::HostGeometry::new(106, 20, 1060, 400).expect("host geometry");
    let x = u32::from(pane.inner_rect.x) * 10 + 21;
    let y = u32::from(pane.inner_rect.y) * 20 + 21;
    let report = format!("\x1b[<0;{x};{y}M");

    let outcome = state.handle_pixel_mouse(report.as_bytes(), geometry);
    assert!(matches!(
        &outcome.requests[..],
        [ClientMessage::ClientShellPaneInput { pane_id, events }]
            if pane_id == "pane_1"
                && matches!(
                    &events[..],
                    [ClientPaneInputEvent::Mouse {
                        kind: crate::protocol::ClientMouseKind::Down(
                            crate::protocol::ClientMouseButton::Left
                        ),
                        position: ClientMousePosition::Pixels { x: 20, y: 20, .. },
                        ..
                    }]
                )
    ));

    let lost = state.handle_raw_events(vec![RawInputEvent::OuterFocusLost]);
    assert!(matches!(
        &lost.requests[..],
        [
            ClientMessage::ClientShellPaneInput { pane_id, events },
            ClientMessage::ClientShellFocus { focused: false }
        ] if pane_id == "pane_1" && matches!(
            &events[..],
            [ClientPaneInputEvent::Mouse {
                kind: crate::protocol::ClientMouseKind::Up(
                    crate::protocol::ClientMouseButton::Left
                ),
                position: ClientMousePosition::Pixels { x: 20, y: 20, .. },
                ..
            }]
        )
    ));
}

#[test]
fn pane_owned_right_click_forwards_the_complete_gesture() {
    let mut snapshot = snapshot();
    snapshot.panes[0].right_click_passthrough = true;
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot));
    let mut pane_surface = surface();
    pane_surface.panes[0].mouse_reporting = true;
    state.set_pane_surface(pane_surface);
    state.compose(106, 20).expect("composed frame");
    let pane = state.hits.panes[0].clone();

    let down = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: pane.inner_rect.x + 1,
        row: pane.inner_rect.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(matches!(
        &down.requests[..],
        [ClientMessage::ClientShellPaneInput { pane_id, .. }] if pane_id == "pane_1"
    ));
    assert!(state.overlay.is_none());
    assert!(state.pane_mouse_gesture.is_some());

    let up = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Right),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(matches!(
        &up.requests[..],
        [ClientMessage::ClientShellPaneInput { pane_id, events }]
            if pane_id == "pane_1"
                && matches!(
                    &events[..],
                    [ClientPaneInputEvent::Mouse {
                        kind: crate::protocol::ClientMouseKind::Up(
                            crate::protocol::ClientMouseButton::Right
                        ),
                        ..
                    }]
                )
    ));
    assert!(state.pane_mouse_gesture.is_none());
}

#[test]
fn tab_click_waits_for_release_and_drag_reorders_by_stable_id() {
    let mut projected = snapshot();
    for index in 2..=3 {
        let mut tab = projected.tabs[0].clone();
        tab.tab_id = format!("tab_{index}");
        tab.number = index;
        tab.label = index.to_string();
        tab.focused = false;
        projected.tabs.push(tab);
    }
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(projected));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("three tabs");
    let first = state.hits.tabs[0].rect;
    let third = state.hits.tabs[2].rect;

    let down = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: first.x + 1,
        row: first.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(down.actions.is_empty());
    let drag = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: third.right().saturating_sub(1),
        row: third.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(drag.repaint);
    assert!(matches!(
        state.chrome_drag,
        Some(ClientChromeDrag::Tab {
            ref tab_id,
            insert_index: Some(3),
            ..
        }) if tab_id == "tab_1"
    ));
    let frame = state.compose(106, 20).expect("tab drop indicator");
    assert!(frame
        .cells
        .iter()
        .take(frame.width as usize)
        .any(|cell| cell.symbol == "│"));

    let release =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: third.right().saturating_sub(1),
            row: third.y,
            modifiers: KeyModifiers::empty(),
        })]);
    let [ClientShellAction::Endpoint { request, .. }] = &release.actions[..] else {
        panic!("tab drag should use endpoint API");
    };
    assert!(matches!(
        &request.method,
        crate::api::schema::Method::TabMove(params)
            if params.tab_id == "tab_1" && params.insert_index == 3
    ));

    state.compose(106, 20).expect("tabs after drag");
    let second = state.hits.tabs[1].rect;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: second.x + 1,
        row: second.y,
        modifiers: KeyModifiers::empty(),
    })]);
    let click = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: second.x + 1,
        row: second.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(matches!(
        &click.actions[0],
        ClientShellAction::Endpoint { request, .. }
            if matches!(&request.method, crate::api::schema::Method::TabFocus(target) if target.tab_id == "tab_2")
    ));
}

#[test]
fn tab_drag_clears_its_drop_target_after_leaving_the_tab_row() {
    let mut projected = snapshot();
    for index in 2..=3 {
        let mut tab = projected.tabs[0].clone();
        tab.tab_id = format!("tab_{index}");
        tab.number = index;
        tab.label = index.to_string();
        tab.focused = false;
        projected.tabs.push(tab);
    }
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(projected));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("three tabs");
    let first = state.hits.tabs[0].rect;
    let third = state.hits.tabs[2].rect;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: first.x + 1,
        row: first.y,
        modifiers: KeyModifiers::empty(),
    })]);
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: third.x,
        row: third.y,
        modifiers: KeyModifiers::empty(),
    })]);
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: third.x,
        row: third.y + 1,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(matches!(
        state.chrome_drag,
        Some(ClientChromeDrag::Tab {
            insert_index: None,
            ..
        })
    ));
    let release =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: third.x,
            row: third.y + 1,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(release.actions.is_empty());
}

#[test]
fn tab_wheel_switches_tabs_without_changing_overflow_scroll() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("tab bar");
    let tab = state.hits.tabs[0].rect;

    let outcome =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: tab.x,
            row: tab.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(matches!(
        &outcome.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(
                &request.method,
                crate::api::schema::Method::TabFocus(target) if target.tab_id == "tab_1"
            )
    ));
    assert_eq!(state.tab_scroll, 0);
    state.compose(106, 20).expect("tab bar after wheel");
    assert!(state.hits.tabs.iter().any(|hit| hit.tab_id == "tab_1"));
}

#[test]
fn context_menu_keyboard_and_outside_click_are_client_owned() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("composed frame");
    let tab = state.hits.tabs[0].rect;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: tab.x + 1,
        row: tab.y,
        modifiers: KeyModifiers::empty(),
    })]);
    state.compose(106, 20).expect("tab context menu");
    let moved = state.handle_input_bytes(b"\x1b[B");
    assert!(moved.repaint);
    assert!(matches!(
        state.overlay,
        Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            highlighted: 1,
            ..
        }))
    ));
    let text = state.handle_raw_events(vec![RawInputEvent::Text(crate::input::TextCommit::new(
        "not pane input",
    ))]);
    assert!(text.requests.is_empty());
    let paste = state.handle_raw_events(vec![RawInputEvent::Paste("not pane input".into())]);
    assert!(paste.requests.is_empty());
    let outside =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 105,
            row: 19,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(outside.repaint);
    assert!(state.overlay.is_none());
}

fn line_selection_state(
    copy_on_select: bool,
    lines: &[&str],
    mouse_reporting: bool,
    with_agent: bool,
) -> ClientShellState {
    let mut config = Config::default();
    config.ui.copy_on_select = copy_on_select;
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let mut projected = snapshot();
    if with_agent {
        projected.agents.push(crate::protocol::ClientShellAgent {
            pane_id: "pane_1".into(),
            workspace_id: "ws_1".into(),
            tab_id: "tab_1".into(),
            name: None,
            display_agent: Some("claude".into()),
            agent: Some("claude".into()),
            title: None,
            terminal_title: None,
            terminal_title_stripped: None,
            agent_status: crate::api::schema::AgentStatus::Idle,
            state_change_seq: 1,
            state_labels: Vec::new(),
            tokens: Vec::new(),
            focused: true,
        });
    }
    state.set_snapshot(Box::new(projected));
    let width = lines.iter().map(|line| line.len()).max().unwrap_or(60) as u16;
    let height = lines.len().max(1) as u16;
    let buffer = Buffer::with_lines(lines.iter().copied());
    let mut pane_surface = surface();
    pane_surface.frame = FrameData::from_ratatui_buffer_with_hyperlinks(&buffer, None, &[]);
    pane_surface.panes[0].rect.width = width;
    pane_surface.panes[0].rect.height = height;
    pane_surface.panes[0].inner_rect = pane_surface.panes[0].rect;
    pane_surface.panes[0].mouse_reporting = mouse_reporting;
    state.set_pane_surface(pane_surface);
    state
        .compose(width.max(106), height.max(20))
        .expect("composed frame");
    state
}

#[test]
fn triple_click_selects_full_wrapped_agy_command_and_copies_unwrapped() {
    let rows = [
        "  Run this command:                                                             ",
        "                                                                                ",
        "    sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe     ",
        "    nvidia nvidia_uvm && sudo nvidia-smi --query-gpu=name --format=csv          ",
        "                                                                                ",
    ];
    let mut state = line_selection_state(true, &rows, false, false);
    word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 2, 10);
    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 2, 10);
    let second = word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 2, 10);
    let second_id = word_read_id(&second.actions);
    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 2, 10);

    let third = word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 2, 10);
    let third_id = word_read_id(&third.actions);
    assert!(
        word_row_reply(&mut state, &second_id, rows[2].trim_end()).is_empty(),
        "stale double-click reply must be ignored once triple-click starts"
    );
    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 2, 10);

    let server_window = rows
        .iter()
        .map(|row| row.trim_end())
        .collect::<Vec<_>>()
        .join("\n");
    let copied = word_row_reply(&mut state, &third_id, &server_window);
    let expected = b"sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe nvidia nvidia_uvm && sudo nvidia-smi --query-gpu=name --format=csv";
    assert!(matches!(
        &copied[..],
        [ClientShellAction::ClipboardWrite(bytes)] if bytes.as_slice() == expected
    ));
    assert_eq!(
        state.selection.as_ref().unwrap().ordered_cells(),
        ((2, 4), (3, 69))
    );
    assert!(state.selection.as_ref().unwrap().is_finalized());
    assert!(state.tick_copy_feedback(state.selection_highlight_clear_deadline.unwrap()));
    assert!(state.selection.is_none());
}

#[test]
fn drag_select_across_wrapped_agy_command_unwraps_cleanly() {
    let rows = [
        "    sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe     ",
        "    nvidia nvidia_uvm                                                           ",
    ];
    let mut state = line_selection_state(true, &rows, false, false);
    word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 4);
    word_drag_mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), 1, 20);
    let release = word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 1, 20);
    let read_id = word_read_id(&release.actions);
    let raw = "sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe\n    nvidia nvidia_uvm";
    let copied = word_row_reply(&mut state, &read_id, raw);
    assert!(matches!(
        &copied[..],
        [ClientShellAction::ClipboardWrite(bytes)]
            if bytes == b"sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe nvidia nvidia_uvm"
    ));
}

#[test]
fn triple_click_intercepts_mouse_reporting_agent_pane_and_suppresses_stale_osc52() {
    let rows = [
        "  Run this locally on the Mac:                              ",
        "                                                            ",
        "  security add-generic-password -U -a \"$USER\" -s            ",
        "  codex-tfy-api-key -w \"$(jq -r                             ",
        "  '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json | ",
        "  sed 's/^x-tfy-api-key: //')\"                              ",
    ];
    let mut state = line_selection_state(true, &rows, true, true);

    let click1_down = word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 2, 10);
    assert!(!click1_down.requests.is_empty());
    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 2, 10);

    let click2_down = word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 2, 10);
    assert!(!click2_down.requests.is_empty());
    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 2, 10);

    let click3_down = word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 2, 10);
    assert!(
        click3_down.requests.is_empty(),
        "triple-click on mouse-reporting agent pane must be owned by Herdr"
    );
    let read_id = word_read_id(&click3_down.actions);
    assert!(state.should_suppress_pane_clipboard(std::time::Instant::now()));

    let mut repainted = state.pane_surface.as_ref().unwrap().clone();
    repainted.surface_revision += 1;
    repainted.panes[0].content_revision += 2;
    state.set_pane_surface(repainted);
    assert!(
        state.line_selection_gesture.is_some(),
        "Click-2 highlight repaint must not cancel in-flight Click-3 line selection"
    );

    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 2, 10);
    let server_window = rows
        .iter()
        .map(|row| row.trim_end())
        .collect::<Vec<_>>()
        .join("\n");
    let copied = word_row_reply(&mut state, &read_id, &server_window);
    let expected = b"security add-generic-password -U -a \"$USER\" -s codex-tfy-api-key -w \"$(jq -r '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json | sed 's/^x-tfy-api-key: //')\"";
    assert!(matches!(
        &copied[..],
        [ClientShellAction::ClipboardWrite(bytes)] if bytes.as_slice() == expected
    ));
    assert_eq!(
        state.selection.as_ref().unwrap().ordered_cells(),
        ((2, 2), (5, 29))
    );
    assert!(state.should_suppress_pane_clipboard(std::time::Instant::now()));
    assert!(!state.should_suppress_pane_clipboard(
        std::time::Instant::now() + std::time::Duration::from_secs(1)
    ));
}

#[test]
fn non_agent_mouse_reporting_pane_stays_transparent_while_agent_shift_drag_selects() {
    let rows = [
        "    sudo apt update && sudo apt install -y build-essential  ",
        "    pkg-config libssl-dev                                   ",
    ];
    let mut non_agent = line_selection_state(true, &rows, true, false);
    for _ in 0..3 {
        let down = word_drag_mouse(
            &mut non_agent,
            MouseEventKind::Down(MouseButton::Left),
            0,
            10,
        );
        assert!(
            !down.requests.is_empty(),
            "non-agent mouse-reporting apps keep plain triple-click"
        );
        word_drag_mouse(&mut non_agent, MouseEventKind::Up(MouseButton::Left), 0, 10);
    }
    assert!(non_agent.line_selection_gesture.is_none());

    let mut agent = line_selection_state(true, &rows, true, true);
    let pane = agent.hits.panes[0].clone();
    let shift_mouse = |state: &mut ClientShellState, kind, row, col| {
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind,
            column: pane.inner_rect.x + col,
            row: pane.inner_rect.y + row,
            modifiers: KeyModifiers::SHIFT,
        })])
    };
    let shift_down = shift_mouse(&mut agent, MouseEventKind::Down(MouseButton::Left), 0, 4);
    assert!(shift_down.requests.is_empty());
    shift_mouse(&mut agent, MouseEventKind::Drag(MouseButton::Left), 0, 18);
    let shift_up = shift_mouse(&mut agent, MouseEventKind::Up(MouseButton::Left), 0, 18);
    assert!(matches!(
        &shift_up.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(request.method, crate::api::schema::Method::PaneSelectionRead(_))
    ));
}

#[test]
fn triple_click_drag_extends_selection_across_logical_lines() {
    let rows = [
        "    sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe     ",
        "    nvidia nvidia_uvm                                                           ",
        "    sudo nvidia-smi                                                             ",
    ];
    let mut state = line_selection_state(true, &rows, false, false);
    word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 8);
    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 8);
    word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 8);
    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 8);
    let third = word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 8);
    let third_id = word_read_id(&third.actions);
    let server_window = rows
        .iter()
        .map(|row| row.trim_end())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(word_row_reply(&mut state, &third_id, &server_window).is_empty());
    assert_eq!(
        state.selection.as_ref().unwrap().ordered_cells(),
        ((0, 4), (1, 20))
    );

    word_drag_mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), 2, 8);
    assert_eq!(
        state.selection.as_ref().unwrap().ordered_cells(),
        ((0, 4), (2, 18))
    );
    let release = word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 2, 8);
    let copy_id = word_read_id(&release.actions);
    let raw = "sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe\n    nvidia nvidia_uvm\n    sudo nvidia-smi";
    let copied = word_row_reply(&mut state, &copy_id, raw);
    assert!(matches!(
        &copied[..],
        [ClientShellAction::ClipboardWrite(bytes)]
            if bytes == b"sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe nvidia nvidia_uvm\nsudo nvidia-smi"
    ));
}

#[test]
fn triple_click_respects_manual_copy_mode_and_resets_click_cycle() {
    let rows = [
        "    sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe     ",
        "    nvidia nvidia_uvm                                                           ",
    ];
    let mut state = line_selection_state(false, &rows, false, false);
    for _ in 0..2 {
        word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 8);
        word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 8);
    }
    let third = word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 8);
    let third_id = word_read_id(&third.actions);
    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 8);
    let server_window = rows
        .iter()
        .map(|row| row.trim_end())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        word_row_reply(&mut state, &third_id, &server_window).is_empty(),
        "copy_on_select=false must retain logical line selection without auto-copy"
    );
    assert_eq!(
        state.selection.as_ref().unwrap().ordered_cells(),
        ((0, 4), (1, 20))
    );

    let copy = state.handle_raw_events(vec![RawInputEvent::Key(crate::input::TerminalKey::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    ))]);
    let copy_id = word_read_id(&copy.actions);
    let copied = word_row_reply(
        &mut state,
        &copy_id,
        "sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe\n    nvidia nvidia_uvm",
    );
    assert!(matches!(
        &copied[..],
        [ClientShellAction::ClipboardWrite(bytes)]
            if bytes == b"sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe nvidia nvidia_uvm"
    ));

    let fourth = word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 8);
    assert!(
        fourth.actions.iter().all(|action| !matches!(
            action,
            ClientShellAction::Endpoint { request, .. }
                if matches!(request.method, crate::api::schema::Method::PaneSelectionRead(_))
        )),
        "fourth click must start a fresh single-click cycle"
    );
}

#[test]
fn agent_pane_drag_clears_click_count_so_subsequent_click_is_not_triple_click() {
    let rows = [
        "  security add-generic-password -U -a \"$USER\" -s            ",
        "  codex-tfy-api-key -w \"$(jq -r                             ",
    ];
    let mut state = line_selection_state(true, &rows, true, true);
    word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 8);
    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 8);
    word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 8);
    word_drag_mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), 0, 14);
    word_drag_mouse(&mut state, MouseEventKind::Up(MouseButton::Left), 0, 14);

    let next_click = word_drag_mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 8);
    assert!(!next_click.requests.is_empty());
    assert!(state.line_selection_gesture.is_none());
}

#[test]
fn code_block_copy_pill_fetches_renders_hovers_and_copies_without_forwarding_to_agent() {
    let lines = [
        "  Run this locally on the Mac:                              ",
        "                                                            ",
        "  security add-generic-password -U -a \"$USER\" -s            ",
        "  codex-tfy-api-key -w \"$(jq -r                             ",
        "  '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json | ",
        "  sed 's/^x-tfy-api-key: //')\"                              ",
        "                                                            ",
        "  prompt>                                                   ",
    ];
    let mut state = line_selection_state(true, &lines, true, true);
    state.set_endpoint_methods(Some(vec!["pane.code_blocks".into()]));

    let mut tick = ClientShellInput::default();
    state.tick_code_blocks(
        std::time::Instant::now() + std::time::Duration::from_secs(1),
        &mut tick,
    );
    let [ClientShellAction::Endpoint { request, .. }] = &tick.actions[..] else {
        panic!("expected pane.code_blocks request");
    };
    assert!(matches!(
        &request.method,
        crate::api::schema::Method::PaneCodeBlocks(target) if target.pane_id == "pane_1"
    ));
    let raw_cmd = "security add-generic-password -U -a \"$USER\" -s codex-tfy-api-key -w \"$(jq -r '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json | sed 's/^x-tfy-api-key: //')\"";
    let (repaint, _) = state.handle_endpoint_result(
        "boot-1",
        &request.id,
        Ok(crate::api::schema::ResponseResult::PaneCodeBlocks {
            pane_id: "pane_1".into(),
            blocks: vec![raw_cmd.to_owned()],
        }),
    );
    assert!(repaint);

    let frame = state.compose(106, 20).expect("frame with copy pill");
    assert_eq!(state.hits.copy_buttons.len(), 1);
    let button = state.hits.copy_buttons[0].clone();
    assert_eq!(button.rect.width, 6);
    let rendered: String = (0..6u16)
        .map(|dx| {
            let idx = usize::from(button.rect.y) * usize::from(frame.width)
                + usize::from(button.rect.x + dx);
            frame.cells[idx].symbol.as_str()
        })
        .collect();
    assert_eq!(rendered, "[copy]");

    let hover = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Moved,
        column: button.rect.x + 1,
        row: button.rect.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(hover.repaint);
    assert_eq!(state.code_blocks.hovered_button, Some(0));

    let click = state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: button.rect.x + 1,
        row: button.rect.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(
        click.requests.is_empty(),
        "clicking [copy] must not forward click to mouse-reporting agent"
    );
    assert!(matches!(
        &click.actions[..],
        [ClientShellAction::ClipboardWrite(bytes)] if bytes.as_slice() == raw_cmd.as_bytes()
    ));

    let copied_frame = state.compose(106, 20).expect("frame with copied badge");
    let badge: String = (0..6u16)
        .map(|dx| {
            let idx = usize::from(button.rect.y) * usize::from(copied_frame.width)
                + usize::from(button.rect.x + dx);
            copied_frame.cells[idx].symbol.as_str()
        })
        .collect();
    assert_eq!(badge, "[✓ ok]");

    let mut expire = ClientShellInput::default();
    state.tick_code_blocks(
        std::time::Instant::now() + std::time::Duration::from_secs(2),
        &mut expire,
    );
    assert!(expire.repaint);
}

#[test]
fn code_block_copy_pills_skip_rpc_when_server_does_not_advertise_method() {
    let lines = ["    sudo apt update                                         "];
    let mut state = line_selection_state(true, &lines, false, true);
    state.set_endpoint_methods(Some(vec!["pane.selection.read".into()]));

    let mut tick = ClientShellInput::default();
    state.tick_code_blocks(
        std::time::Instant::now() + std::time::Duration::from_secs(1),
        &mut tick,
    );
    assert!(tick.actions.is_empty());
    assert!(state.visible_endpoint_notice.is_none());
}

#[test]
fn code_block_refresh_runs_immediately_when_agent_turn_settles() {
    let lines = [
        "  Run:                                                      ",
        "                                                            ",
        "  sudo apt update                                           ",
    ];
    let mut state = line_selection_state(true, &lines, true, true);
    state.set_endpoint_methods(Some(vec!["pane.code_blocks".into()]));
    let mut working = state.snapshot.as_deref().unwrap().clone();
    working.agents[0].agent_status = crate::api::schema::AgentStatus::Working;
    working.agents[0].state_change_seq = 1;
    state.set_snapshot(Box::new(working.clone()));

    let mut tick = ClientShellInput::default();
    state.tick_code_blocks(
        std::time::Instant::now() + std::time::Duration::from_secs(1),
        &mut tick,
    );
    let [ClientShellAction::Endpoint { request, .. }] = &tick.actions[..] else {
        panic!("expected initial pane.code_blocks request");
    };
    state.handle_endpoint_result(
        "boot-1",
        &request.id,
        Ok(crate::api::schema::ResponseResult::PaneCodeBlocks {
            pane_id: "pane_1".into(),
            blocks: Vec::new(),
        }),
    );

    let mut idle = working;
    idle.agents[0].agent_status = crate::api::schema::AgentStatus::Idle;
    idle.agents[0].state_change_seq = 2;
    state.set_snapshot(Box::new(idle));

    let mut settled_tick = ClientShellInput::default();
    state.tick_code_blocks(std::time::Instant::now(), &mut settled_tick);
    assert!(matches!(
        &settled_tick.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(&request.method, crate::api::schema::Method::PaneCodeBlocks(_))
    ));
}

#[test]
fn code_block_patch_keeps_small_edits_fast_and_falls_back_on_scroll_or_alt_screen_redraw() {
    let lines = [
        "  Run:                                                      ",
        "                                                            ",
        "  sudo apt update                                           ",
        "                                                            ",
        "                                                            ",
        "  prompt>                                                   ",
    ];
    let mut state = line_selection_state(true, &lines, true, true);
    state.set_endpoint_methods(Some(vec!["pane.code_blocks".into()]));
    let mut tick = ClientShellInput::default();
    state.tick_code_blocks(
        std::time::Instant::now() + std::time::Duration::from_secs(1),
        &mut tick,
    );
    let [ClientShellAction::Endpoint { request, .. }] = &tick.actions[..] else {
        panic!("expected pane.code_blocks request");
    };
    state.handle_endpoint_result(
        "boot-1",
        &request.id,
        Ok(crate::api::schema::ResponseResult::PaneCodeBlocks {
            pane_id: "pane_1".into(),
            blocks: vec!["sudo apt update".into()],
        }),
    );
    state.compose(106, 20).expect("frame");
    let surface_pane = state.pane_surface.as_ref().unwrap().panes[0].clone();

    let make_patch = |row_ys: &[u16], scroll_offset: Option<u64>| {
        let mut pane = surface_pane.clone();
        pane.scroll = scroll_offset.map(|offset| crate::protocol::PaneSurfaceScrollMetrics {
            offset_from_bottom: offset,
            max_offset_from_bottom: 20,
            viewport_rows: 6,
        });
        crate::protocol::PaneSurfacePatch {
            boot_id: "boot-1".into(),
            projection_revision: 1,
            base_surface_revision: 1,
            surface_revision: 2,
            panes: vec![pane],
            rows: row_ys
                .iter()
                .map(|&y| crate::protocol::PaneSurfacePatchRow {
                    x: surface_pane.inner_rect.x,
                    y: surface_pane.inner_rect.y + y,
                    cells: vec![crate::protocol::CellData::from_ratatui_cell(
                        &ratatui::buffer::Cell::default(),
                    )],
                })
                .collect(),
            cursor: None,
        }
    };

    assert!(
        !state.code_blocks_blocks_patch(&make_patch(&[5], None)),
        "1-row prompt edit away from pills should stay on the fast patch path"
    );
    assert!(
        state.code_blocks_blocks_patch(&make_patch(&[1], None)),
        "editing a row occupied by a copy pill must fall back to full compose"
    );
    assert!(
        state.code_blocks_blocks_patch(&make_patch(&[5], Some(2))),
        "changing scroll offset must fall back to full compose"
    );
    state.hits.copy_buttons.clear();
    assert!(
        state.code_blocks_blocks_patch(&make_patch(&[0, 1, 2, 3], None)),
        "multi-row alt-screen scroll must fall back even when no pill was previously visible"
    );
}

#[test]
fn code_block_copy_badge_only_marks_the_clicked_pill_for_duplicate_blocks() {
    let lines = [
        "  First:                                                    ",
        "                                                            ",
        "  sudo apt update                                           ",
        "                                                            ",
        "  Second:                                                   ",
        "                                                            ",
        "  sudo apt update                                           ",
    ];
    let mut state = line_selection_state(true, &lines, true, true);
    state.set_endpoint_methods(Some(vec!["pane.code_blocks".into()]));
    let mut tick = ClientShellInput::default();
    state.tick_code_blocks(
        std::time::Instant::now() + std::time::Duration::from_secs(1),
        &mut tick,
    );
    let [ClientShellAction::Endpoint { request, .. }] = &tick.actions[..] else {
        panic!("expected pane.code_blocks request");
    };
    state.handle_endpoint_result(
        "boot-1",
        &request.id,
        Ok(crate::api::schema::ResponseResult::PaneCodeBlocks {
            pane_id: "pane_1".into(),
            blocks: vec!["sudo apt update".into(), "sudo apt update".into()],
        }),
    );
    state.compose(106, 20).expect("initial frame");
    assert_eq!(state.hits.copy_buttons.len(), 2);
    let first = state.hits.copy_buttons[0].clone();
    let second = state.hits.copy_buttons[1].clone();

    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: first.rect.x + 1,
        row: first.rect.y,
        modifiers: KeyModifiers::empty(),
    })]);
    let frame = state.compose(106, 20).expect("copied frame");
    let read_label = |rect: Rect| -> String {
        (0..6u16)
            .map(|dx| {
                let idx = usize::from(rect.y) * usize::from(frame.width) + usize::from(rect.x + dx);
                frame.cells[idx].symbol.as_str()
            })
            .collect()
    };
    assert_eq!(read_label(first.rect), "[✓ ok]");
    assert_eq!(read_label(second.rect), "[copy]");
}
