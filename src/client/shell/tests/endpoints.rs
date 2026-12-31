use super::*;

#[path = "workspace_navigation.rs"]
mod workspace_navigation;
use crate::client::endpoint::{
    ClientEndpointId, ClientEndpointStatus, ProfileId, SavedSshEndpoint,
};
use crossterm::event::{KeyModifiers, MouseButton, MouseEventKind};

fn remote_profile() -> SavedSshEndpoint {
    SavedSshEndpoint {
        id: ProfileId::parse("0123456789abcdef0123456789abcdef").unwrap(),
        label: "Build".into(),
        target: "dev@build.example".into(),
        session: "agents".into(),
        enabled: true,
    }
}

fn agent(
    name: &str,
    status: crate::api::schema::AgentStatus,
    state_change_seq: u64,
) -> ClientShellAgent {
    ClientShellAgent {
        pane_id: "pane_1".into(),
        workspace_id: "ws_1".into(),
        tab_id: "tab_1".into(),
        name: Some(name.into()),
        display_agent: None,
        agent: Some("pi".into()),
        title: None,
        terminal_title: None,
        terminal_title_stripped: None,
        agent_status: status,
        state_change_seq,
        state_labels: Vec::new(),
        tokens: Vec::new(),
        focused: true,
    }
}

fn current_workspace_view() -> crate::api::schema::AgentViewSetParams {
    use crate::api::schema::{
        AgentViewBuiltinField, AgentViewContext, AgentViewField, AgentViewFilter, AgentViewValue,
    };

    crate::api::schema::AgentViewSetParams {
        source: "example.views".into(),
        label: Some("current space".into()),
        filter: Some(AgentViewFilter::Eq {
            field: AgentViewField::Builtin(AgentViewBuiltinField::WorkspaceId),
            value: AgentViewValue::Context {
                context: AgentViewContext::CurrentWorkspaceId,
            },
        }),
        sort: Vec::new(),
    }
}

fn state_with_remote() -> (ClientShellState, ClientEndpointId) {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    let profile = remote_profile();
    let endpoint_id = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Online);
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    let mut remote = snapshot();
    remote.boot_id = "remote-boot".into();
    remote.workspaces[0].label = "remote-workspace".into();
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote));
    (state, endpoint_id)
}

#[test]
fn workspace_navigation_waits_for_the_target_presentation_fence() {
    use crate::client::endpoint::{EndpointNegotiation, EndpointRegistry};
    use crate::client::endpoint_commands::EndpointCommands;

    struct Capture(std::sync::Arc<std::sync::Mutex<Vec<ClientMessage>>>);
    impl crate::client::endpoint::EndpointTransport for Capture {
        fn send(&mut self, message: &ClientMessage) -> std::io::Result<()> {
            self.0.lock().unwrap().push(message.clone());
            Ok(())
        }
    }

    for (key, focused, expected, surface_active) in [
        (KeyCode::Down, "ws_1", "ws_2", true),
        (KeyCode::Up, "ws_2", "ws_1", true),
        (KeyCode::Down, "ws_1", "ws_2", false),
    ] {
        let (mut state, remote) = state_with_remote();
        let config: Config =
            toml::from_str("[keys]\nnext_workspace = 'ctrl+down'\nprevious_workspace = 'ctrl+up'")
                .unwrap();
        state.config = ClientShellConfig::from_config(&config);
        let mut projection = snapshot();
        projection.boot_id = "remote-boot".into();
        let mut second = projection.workspaces[0].clone();
        second.workspace_id = "ws_2".into();
        second.number = 2;
        projection.workspaces.push(second);
        projection.focused_workspace_id = Some(focused.into());
        for workspace in &mut projection.workspaces {
            workspace.focused = workspace.workspace_id == focused;
        }
        state.set_endpoint_snapshot(&remote, Box::new(projection));
        assert!(state.activate_endpoint_projection(&remote));

        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut endpoints = EndpointRegistry::empty();
        endpoints.insert(
            remote.clone(),
            Capture(sent.clone()),
            7,
            EndpointNegotiation::default(),
            true,
        );
        assert!(endpoints.set_active(&remote));
        endpoints.set_surface_active(&remote, surface_active);
        // Activation publishes this coherent target before releasing its effects fence.
        endpoints.freeze_input();
        let outcome = state.handle_raw_events(vec![RawInputEvent::Key(
            crate::input::TerminalKey::new(key, KeyModifiers::CONTROL),
        )]);
        assert!(matches!(outcome.actions.as_slice(),
            [ClientShellAction::Endpoint { request, .. }]
            if matches!(&request.method, crate::api::schema::Method::WorkspaceFocus(target)
                if target.workspace_id == expected)));
        let mut commands = EndpointCommands::default();
        let mut scheduled = None;
        crate::client::shell_runtime::dispatch_client_shell_actions(
            outcome.actions,
            &mut commands,
            &mut endpoints,
            Some(&mut state),
            &mut Vec::new(),
            &mut scheduled,
        )
        .unwrap();
        if !surface_active {
            assert!(state
                .visible_endpoint_notice
                .as_ref()
                .is_some_and(|notice| notice.title == "Action interrupted"));
            assert!(commands.disconnect(&remote).is_empty());
            assert!(sent.lock().unwrap().is_empty());
            continue;
        }
        assert!(
            state.visible_endpoint_notice.is_none(),
            "navigation was cancelled"
        );
        assert!(
            sent.lock().unwrap().is_empty(),
            "the fence must still block sends"
        );
        assert!(!endpoints.active_surface_available());

        endpoints.unfreeze_input();
        assert!(commands.send_next(&remote, &mut endpoints).is_empty());
        let messages = sent.lock().unwrap();
        let [ClientMessage::ClientShellEndpointRequest { request, .. }] = messages.as_slice()
        else {
            panic!("queued navigation must reach the target after the fence");
        };
        let request: crate::api::schema::Request = serde_json::from_str(request).unwrap();
        assert!(
            matches!(request.method, crate::api::schema::Method::WorkspaceFocus(target)
            if target.workspace_id == expected)
        );
    }
}

#[cfg(windows)]
#[test]
fn system_notification_clicks_keep_endpoint_and_boot_identity() {
    let (mut state, remote) = state_with_remote();
    state.config.toast_delivery = crate::config::ToastDelivery::System;
    state.config.toast_delay_seconds = 0;
    state.outer_focused = Some(false);
    for endpoint_id in [ClientEndpointId::Local, remote.clone()] {
        let (effects, _) = state.receive_notification(
            &endpoint_id,
            SemanticNotification {
                kind: SemanticNotificationKind::Custom,
                title: "test".into(),
                body: None,
                sound: None,
                agent: None,
                workspace_id: Some("ws_1".into()),
                tab_id: Some("tab_1".into()),
                pane_id: Some("pane_1".into()),
                position: None,
            },
            std::time::Instant::now(),
        );
        let [ClientShellNotificationEffect::System {
            target: Some(target),
            ..
        }] = effects.as_slice()
        else {
            panic!("system effect must retain notification target");
        };
        let target = target.clone();
        assert_eq!(target.endpoint_id, endpoint_id);
        let outcome = state.activate_system_notification(target.clone());
        assert!(
            !outcome.actions.is_empty(),
            "a current target must navigate"
        );
        if endpoint_id == remote {
            assert!(
                matches!(&outcome.actions[..], [ClientShellAction::ActivateEndpoint {
                endpoint_id: id, target: Some(ClientEndpointFocusTarget::Notification { pane_id, boot_id }),
            }] if id == &remote && pane_id == "pane_1" && boot_id == "remote-boot")
            );
        }
        state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Reconnecting);
        assert!(state
            .activate_system_notification(target.clone())
            .actions
            .is_empty());
        state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Online);
        assert!(
            !state
                .activate_system_notification(target.clone())
                .actions
                .is_empty(),
            "same-boot reconnect remains valid"
        );
        let endpoint = state
            .endpoints
            .iter_mut()
            .find(|endpoint| endpoint.endpoint_id == endpoint_id)
            .unwrap();
        let snapshot = endpoint.snapshot.as_mut().unwrap();
        snapshot.boot_id = "replacement-boot".into();
        assert!(
            state
                .activate_system_notification(target.clone())
                .actions
                .is_empty(),
            "same pane ID from another boot must not navigate"
        );
        let endpoint = state
            .endpoints
            .iter_mut()
            .find(|endpoint| endpoint.endpoint_id == endpoint_id)
            .unwrap();
        let snapshot = endpoint.snapshot.as_mut().unwrap();
        snapshot.boot_id = target.boot_id.clone();
        snapshot.panes.clear();
        assert!(
            state
                .activate_system_notification(target.clone())
                .actions
                .is_empty(),
            "closed pane must not navigate"
        );
        if endpoint_id == remote {
            state.set_endpoint_catalog(&[]);
            assert!(
                state
                    .activate_system_notification(target)
                    .actions
                    .is_empty(),
                "removed profile must not navigate"
            );
        }
    }
}

fn click_machine(state: &mut ClientShellState, id: &ClientEndpointId, badge: bool) -> bool {
    state.compose(120, 40).unwrap();
    let hit = state
        .hits
        .machines
        .iter()
        .find(|hit| &hit.endpoint_id == id)
        .unwrap();
    let (column, row) = if badge {
        (hit.status_badge.x, hit.status_badge.y)
    } else {
        (hit.rect.x.saturating_add(3), hit.rect.y)
    };
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    state
        .handle_raw_events(vec![RawInputEvent::Mouse(mouse)])
        .repaint
}

#[test]
fn machine_badge_retries_and_reports_the_fresh_diagnostic() {
    let (mut state, id) = state_with_remote();
    state.set_endpoint_status(&id, ClientEndpointStatus::Attention);
    state.set_machine_diagnostic(&id, "ssh: connect to host build: No route to host".into());
    state.retry_machine(&id);
    state.set_endpoint_status(&id, ClientEndpointStatus::Attention);
    state.report_machine_retry(&id);
    assert!(state
        .visible_endpoint_notice
        .as_ref()
        .unwrap()
        .body
        .contains("No route to host"));
    assert_eq!(state.take_machine_retries(), vec![id.clone()]);

    for _ in 0..2 {
        assert!(click_machine(&mut state, &id, true));
        assert!(!state.collapsed_endpoints.contains(&id));
        assert_eq!(
            state.endpoint_status(&id),
            Some(ClientEndpointStatus::Connecting)
        );
        assert!(
            state.visible_endpoint_notice.is_none(),
            "the stale diagnostic must not outlive the retry it describes"
        );
    }
    assert_eq!(state.take_machine_retries(), vec![id.clone()]);

    state.set_endpoint_status(&id, ClientEndpointStatus::Attention);
    state.set_machine_diagnostic(&id, "Permission denied (keyboard-interactive)".into());
    state.report_machine_retry(&id);
    let notice = state.visible_endpoint_notice.take().unwrap();
    assert!(notice.body.contains("Permission denied"));
    assert!(notice
        .title
        .contains("nerdr machine reconnect 0123456789abcdef0123456789abcdef"));
    state.set_machine_diagnostic(&id, "a later background failure".into());
    state.report_machine_retry(&id);
    assert!(
        state.visible_endpoint_notice.is_none(),
        "unrequested attempts stay quiet"
    );

    state.set_endpoint_status(&id, ClientEndpointStatus::Online);
    state.compose(120, 40).unwrap();
    assert!(!state.machine_diagnostics.required_for(
        state
            .endpoints
            .iter()
            .find(|endpoint| endpoint.endpoint_id == id)
            .unwrap()
    ));
    click_machine(&mut state, &id, true);
    assert!(state.take_machine_retries().is_empty());
}

#[test]
fn active_retry_failure_preserves_diagnostic_and_presentation_freeze() {
    use crate::client::shell_runtime::{
        present_endpoint_connection_failure, present_handoff_unavailable,
    };
    use crate::client::state::ClientState;

    for (status, message, command) in [
        (
            ClientEndpointStatus::Attention,
            "Permission denied (keyboard-interactive)",
            "nerdr machine reconnect",
        ),
        (
            ClientEndpointStatus::Reconnecting,
            "connection refused",
            "nerdr machine status",
        ),
    ] {
        for previous in [
            None,
            Some("disconnect"),
            Some("attention"),
            Some("paste"),
            Some("other"),
            Some("duplicate-label"),
        ] {
            let (mut shell, id) = state_with_remote();
            assert!(shell.activate_endpoint_projection(&id));
            shell.mark_endpoint_disconnected(&id);
            let mut state = ClientState::test_new();
            state.shell = Some(shell);
            match previous {
                Some("disconnect") => {
                    present_handoff_unavailable(
                        &mut state,
                        "Build connection was lost".into(),
                        Some(&id),
                    );
                }
                Some("attention") => {
                    present_handoff_unavailable(&mut state, "Build: old failure".into(), Some(&id));
                }
                Some("paste") => {
                    state
                        .shell
                        .as_mut()
                        .unwrap()
                        .receive_endpoint_error("another notice".into());
                }
                Some("other") => {
                    state
                        .shell
                        .as_mut()
                        .unwrap()
                        .receive_endpoint_unavailable("Build west: connection lost".into());
                }
                Some("duplicate-label") => {
                    state
                        .shell
                        .as_mut()
                        .unwrap()
                        .receive_endpoint_unavailable("Build: unrelated error".into());
                }
                _ => {}
            }
            assert!(click_machine(state.shell.as_mut().unwrap(), &id, false));
            present_endpoint_connection_failure(&mut state, &id, status, message.into());
            assert!(state.presentation_frozen);
            let notice = state
                .shell
                .as_ref()
                .unwrap()
                .visible_endpoint_notice
                .as_ref()
                .unwrap();
            if previous == Some("paste") {
                assert_eq!(notice.body, "another notice");
            } else if previous == Some("other") {
                assert_eq!(notice.body, "Build west: connection lost");
            } else if previous == Some("duplicate-label") {
                assert_eq!(notice.body, "Build: unrelated error");
            } else {
                assert_eq!(notice.body, message);
                assert!(notice.title.contains(command));
            }
            let frame = state
                .shell
                .as_mut()
                .unwrap()
                .compose(state.reported_size.0, state.reported_size.1)
                .unwrap();
            assert!(
                state.blit_encoder.is_current(&frame.frame),
                "the failure notice must reach the screen while frozen"
            );
        }
    }
}

#[test]
fn selecting_a_reconnecting_machine_retries_it() {
    for active in [false, true] {
        let (mut state, id) = state_with_remote();
        if active {
            assert!(state.activate_endpoint_projection(&id));
        }
        state.mark_endpoint_disconnected(&id);
        assert!(click_machine(&mut state, &id, false));
        assert_eq!(state.take_machine_retries(), vec![id.clone()]);
        assert!(state.visible_endpoint_notice.is_none());
        assert_eq!(
            state.endpoint_status(&id),
            Some(ClientEndpointStatus::Connecting)
        );

        // A successful attempt has nothing left to report.
        state.set_endpoint_status(&id, ClientEndpointStatus::Online);
        state.set_endpoint_status(&id, ClientEndpointStatus::Reconnecting);
        state.set_machine_diagnostic(&id, "connection refused".into());
        state.report_machine_retry(&id);
        assert!(state.visible_endpoint_notice.is_none());

        state.set_endpoint_status(&id, ClientEndpointStatus::Disabled);
        assert!(click_machine(&mut state, &id, false));
        assert!(state.take_machine_retries().is_empty());
        if active {
            assert!(state.visible_endpoint_notice.is_none());
            assert!(state.collapsed_endpoints.contains(&id));
        } else {
            assert!(state
                .visible_endpoint_notice
                .as_ref()
                .is_some_and(|notice| notice.body == "Build is not ready"));
        }
    }
}

fn state_with_scrollable_agents() -> (ClientShellState, ClientEndpointId) {
    let (mut state, remote) = state_with_remote();
    for endpoint_id in [ClientEndpointId::Local, remote.clone()] {
        let mut projection = state
            .endpoints
            .iter()
            .find(|endpoint| endpoint.endpoint_id == endpoint_id)
            .unwrap()
            .snapshot
            .clone()
            .unwrap();
        projection.agents = (0..8)
            .map(|index| ClientShellAgent {
                pane_id: format!("pane_{}", index + 1),
                focused: index == 0,
                ..agent(&format!("agent {index}"), AgentStatus::Idle, 1)
            })
            .collect();
        projection.panes = projection
            .agents
            .iter()
            .map(|agent| ClientShellPane {
                pane_id: agent.pane_id.clone(),
                focused: agent.focused,
                ..projection.panes[0].clone()
            })
            .collect();
        state.set_endpoint_snapshot(&endpoint_id, projection);
    }
    state.compose(100, 28).unwrap();
    state.agent_scroll = 6;
    state.compose(100, 28).unwrap();
    assert_eq!(state.agent_scroll, 6);
    (state, remote)
}

/// Checks that the visible toggle wins overlapping scrollbar clicks and can reopen
/// the sidebar, for both endpoint layouts and both ends of the overflowing list.
#[test]
fn sidebar_toggle_remains_clickable_with_overflowing_agents() {
    for saved_machine in [false, true] {
        for scroll_to_bottom in [false, true] {
            let (mut state, _) = state_with_scrollable_agents();
            if !saved_machine {
                state.set_endpoint_catalog(&[]);
            }
            state.agent_scroll = if scroll_to_bottom { usize::MAX } else { 0 };
            let frame = state.compose(100, 28).expect("overflowing agent panel");
            assert!(!state.hits.agent_scrollbar.is_empty());
            let scroll = state.agent_scroll;

            let toggle = state.hits.sidebar_toggle;
            let buffer = frame.to_ratatui_buffer().expect("sidebar buffer");
            assert_eq!(buffer[(toggle.x, toggle.y)].symbol(), "«");
            let outcome = state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: toggle.x,
                row: toggle.y,
                modifiers: KeyModifiers::NONE,
            })]);
            assert!(
                state.sidebar_collapsed,
                "collapse with saved_machine={saved_machine}, scroll_to_bottom={scroll_to_bottom}"
            );
            assert!(state.sidebar_collapsed_manual);
            assert!(outcome.repaint && outcome.resize);
            assert_eq!(state.agent_scroll, scroll);
            assert!(state.chrome_drag.is_none());

            state.compose(100, 28).expect("collapsed sidebar");
            let toggle = state.hits.sidebar_toggle;
            let outcome = state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: toggle.x,
                row: toggle.y,
                modifiers: KeyModifiers::NONE,
            })]);
            assert!(!state.sidebar_collapsed);
            assert!(outcome.repaint && outcome.resize);
            assert!(state.chrome_drag.is_none());
        }
    }
}

#[test]
fn agent_navigation_reveals_offscreen_targets() {
    use crate::input::KeybindAction;

    for action in [
        KeybindAction::NextAgent,
        KeybindAction::PreviousAgent,
        KeybindAction::FocusAgent(0),
    ] {
        let (mut state, remote) = state_with_scrollable_agents();
        let (endpoint_id, pane_id) = match action {
            KeybindAction::NextAgent => (ClientEndpointId::Local, "pane_2"),
            KeybindAction::PreviousAgent => (remote, "pane_8"),
            _ => (ClientEndpointId::Local, "pane_1"),
        };
        state.agent_scroll = if action == KeybindAction::PreviousAgent {
            0
        } else {
            state.hits.agent_max_scroll
        };
        state.compose(100, 28).unwrap();
        assert!(!state
            .hits
            .endpoint_agents
            .iter()
            .any(|(_, endpoint, pane)| { endpoint == &endpoint_id && pane == pane_id }));

        let mut outcome = ClientShellInput::default();
        assert!(state.handle_endpoint_navigation(action, &mut outcome));
        assert!(outcome.repaint, "agent navigation must request a frame");
        if endpoint_id != state.active_endpoint_id {
            assert!(state.activate_endpoint_projection(&endpoint_id));
        }
        state.compose(100, 28).unwrap();
        assert!(
            state
                .hits
                .endpoint_agents
                .iter()
                .any(|(_, endpoint, pane)| { endpoint == &endpoint_id && pane == pane_id }),
            "{action:?} must reveal the selected agent"
        );
    }
}

#[test]
fn agent_navigation_reveals_target_using_destination_sort() {
    use crate::api::schema::{
        AgentViewBuiltinSortField, AgentViewSort, AgentViewSortField, AgentViewSortOrder,
    };

    let (mut state, remote) = state_with_scrollable_agents();
    for (endpoint_id, base) in [(ClientEndpointId::Local, 0), (remote.clone(), 8)] {
        let mut projection = state
            .endpoints
            .iter()
            .find(|endpoint| endpoint.endpoint_id == endpoint_id)
            .unwrap()
            .snapshot
            .clone()
            .unwrap();
        for (index, agent) in projection.agents.iter_mut().enumerate() {
            agent.state_change_seq = base + index as u64;
        }
        if endpoint_id == remote {
            projection.agent_view_label = Some("recent".into());
        }
        state.set_endpoint_snapshot(&endpoint_id, projection);
    }
    state.set_test_endpoint_agent_view(&ClientEndpointId::Local, None);
    let mut view = current_workspace_view();
    view.label = Some("recent".into());
    view.filter = None;
    view.sort = vec![AgentViewSort {
        field: AgentViewSortField::Builtin(AgentViewBuiltinSortField::StateChangeSeq),
        order: AgentViewSortOrder::Desc,
    }];
    state.set_test_endpoint_agent_view(&remote, Some(view));
    state.compose(100, 28).unwrap();

    let mut outcome = ClientShellInput::default();
    assert!(state
        .handle_endpoint_navigation(crate::input::KeybindAction::FocusAgent(15), &mut outcome,));
    assert!(matches!(
        outcome.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id,
            target: Some(ClientEndpointFocusTarget::Pane(pane_id)),
        }] if endpoint_id == &remote && pane_id == "pane_8"
    ));
    // A superseded handoff restores its source before activating the new target.
    assert!(state.activate_endpoint_projection(&ClientEndpointId::Local));
    state.compose(100, 28).unwrap();
    assert!(state.activate_endpoint_projection(&remote));
    state.compose(100, 28).unwrap();
    assert!(state
        .hits
        .endpoint_agents
        .iter()
        .any(|(_, endpoint, pane)| { endpoint == &remote && pane == "pane_8" }));
}

#[test]
fn agent_navigation_reveal_is_cancelled_by_another_selection() {
    for select_pane in [false, true] {
        let (mut state, remote) = state_with_scrollable_agents();
        let scroll = state.agent_scroll;
        let mut outcome = ClientShellInput::default();
        assert!(state
            .handle_endpoint_navigation(crate::input::KeybindAction::PreviousAgent, &mut outcome,));
        assert_eq!(state.agent_scroll, scroll);
        if select_pane {
            assert!(state.focus_or_activate(
                remote.clone(),
                ClientEndpointFocusTarget::Pane("pane_1".into()),
                &mut outcome,
            ));
        } else {
            assert!(state.activate_endpoint(remote.clone(), &mut outcome));
        }
        assert!(state.activate_endpoint_projection(&remote));
        state.compose(100, 28).unwrap();
        assert_eq!(state.agent_scroll, scroll);
    }
}

#[test]
fn agent_navigation_keeps_scroll_when_target_is_visible() {
    let (mut state, _) = state_with_scrollable_agents();
    let (_, endpoint_id, pane_id) = state.hits.endpoint_agents[1].clone();
    let targets = super::super::aggregate_navigation::online_agent_targets(
        &state.endpoints,
        &state.active_endpoint_id,
        state.config.agent_panel_sort,
    );
    let index = targets
        .iter()
        .position(|target| target.endpoint_id == endpoint_id && target.pane_id == pane_id)
        .unwrap();
    let scroll = state.agent_scroll;
    assert!(state.handle_endpoint_navigation(
        crate::input::KeybindAction::FocusAgent(index),
        &mut ClientShellInput::default(),
    ));
    state.compose(100, 28).unwrap();
    assert_eq!(state.agent_scroll, scroll);
}

#[test]
fn switching_machines_preserves_aggregate_agent_scroll_and_visible_rows() {
    let (mut state, remote) = state_with_scrollable_agents();
    for endpoint_id in [remote.clone(), ClientEndpointId::Local, remote] {
        let visible = state.hits.endpoint_agents.clone();
        let (rect, _, pane_id) = visible
            .iter()
            .find(|(_, endpoint, _)| endpoint == &endpoint_id)
            .expect("destination agent remains visible");
        let click = state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + 2,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        })]);
        assert!(matches!(
            click.actions.as_slice(),
            [ClientShellAction::ActivateEndpoint {
                endpoint_id: target,
                target: Some(ClientEndpointFocusTarget::Pane(target_pane)),
            }] if target == &endpoint_id && target_pane == pane_id
        ));

        state.workspace_scroll = 3;
        state.tab_scroll = 2;
        assert!(state.activate_endpoint_projection(&endpoint_id));
        assert_eq!(state.agent_scroll, 6);
        assert_eq!(state.workspace_scroll, 0);
        assert_eq!(state.tab_scroll, 0);
        assert!(state.pane_surface.is_none());

        let mut next_surface = surface();
        next_surface.boot_id = state.endpoint_boot_id(&endpoint_id).unwrap().into();
        state.set_pane_surface(next_surface);
        state.compose(100, 28).unwrap();
        assert_eq!(state.agent_scroll, 6);
        assert_eq!(state.hits.endpoint_agents, visible);
    }
}

#[test]
fn local_agent_click_can_cancel_a_pending_remote_switch() {
    for reconnecting in [false, true] {
        let (mut state, remote) = state_with_scrollable_agents();
        assert!(state.activate_endpoint(remote, &mut ClientShellInput::default()));
        if reconnecting {
            state.mark_endpoint_disconnected(&ClientEndpointId::Local);
        }
        state.compose(100, 28).unwrap();
        let (rect, _, pane_id) = state
            .hits
            .endpoint_agents
            .iter()
            .find(|(_, endpoint, _)| endpoint.is_local())
            .unwrap()
            .clone();
        let outcome = state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + 2,
            row: rect.y,
            modifiers: KeyModifiers::NONE,
        })]);
        assert!(
            matches!(outcome.actions.as_slice(), [ClientShellAction::ActivateEndpoint {
            endpoint_id: ClientEndpointId::Local,
            target: Some(ClientEndpointFocusTarget::Pane(target)),
        }] if target == &pane_id)
        );
    }
}

#[test]
fn aggregate_agent_scroll_still_clamps_when_rows_shrink_on_activation() {
    let (mut state, remote) = state_with_scrollable_agents();
    for endpoint_id in [ClientEndpointId::Local, remote.clone()] {
        let mut projection = state
            .endpoints
            .iter()
            .find(|endpoint| endpoint.endpoint_id == endpoint_id)
            .unwrap()
            .snapshot
            .clone()
            .unwrap();
        projection.revision += 1;
        projection.agents.truncate(1);
        state.set_endpoint_snapshot(&endpoint_id, projection);
    }
    assert!(state.activate_endpoint_projection(&remote));
    state.compose(100, 28).unwrap();
    assert_eq!(state.agent_scroll, 0);
    assert_eq!(state.hits.agent_max_scroll, 0);
    assert_eq!(state.hits.endpoint_agents.len(), 2);
}

#[test]
fn same_machine_reboot_still_resets_agent_scroll() {
    let (mut state, _) = state_with_scrollable_agents();
    let mut projection = state.snapshot.clone().unwrap();
    projection.boot_id = "restarted-local".into();
    state.cache_endpoint_snapshot(&ClientEndpointId::Local, projection);
    assert!(state.activate_endpoint_projection(&ClientEndpointId::Local));
    assert_eq!(state.agent_scroll, 0);
}

#[test]
fn switching_machines_from_copy_mode_restores_terminal_input() {
    let (mut state, remote) = state_with_remote();
    let mut local_surface = surface();
    local_surface.panes[0].scroll = Some(crate::protocol::PaneSurfaceScrollMetrics {
        offset_from_bottom: 0,
        max_offset_from_bottom: 20,
        viewport_rows: 2,
    });
    state.set_pane_surface(local_surface);
    state.compose(100, 28).unwrap();
    assert!(state.enter_copy_mode(&mut ClientShellInput::default()));
    assert_eq!(state.mode, ClientShellMode::Copy);

    assert!(state.activate_endpoint_projection(&remote));
    let mut remote_surface = surface();
    remote_surface.boot_id = "remote-boot".into();
    state.set_pane_surface(remote_surface);
    state.compose(100, 28).unwrap();

    assert!(state.copy_mode.is_none());
    assert_eq!(state.mode, ClientShellMode::Terminal);
    let input = state.handle_raw_events(vec![RawInputEvent::Key(crate::input::TerminalKey::new(
        KeyCode::Char('x'),
        KeyModifiers::NONE,
    ))]);
    assert!(matches!(
        input.requests.as_slice(),
        [ClientMessage::ClientShellPaneInput { pane_id, events }]
            if pane_id == "pane_1" && events.len() == 1
    ));
}

#[test]
fn live_catalog_rename_preserves_snapshot_and_disable_reenable_clears_it() {
    let (mut state, remote) = state_with_remote();
    let mut profile = remote_profile();
    profile.label = "Renamed".into();
    state.set_endpoint_catalog(&[profile.clone()]);
    assert_eq!(state.endpoint_label(&remote), "Renamed");
    assert!(state.endpoint_is_online(&remote));
    assert_eq!(state.endpoint_boot_id(&remote), Some("remote-boot"));
    profile.enabled = false;
    state.set_endpoint_catalog(&[profile.clone()]);
    assert_eq!(
        state.endpoint_status(&remote),
        Some(ClientEndpointStatus::Disabled)
    );
    assert!(!state.endpoint_has_snapshot(&remote));
    profile.enabled = true;
    state.set_endpoint_catalog(&[profile]);
    assert_eq!(
        state.endpoint_status(&remote),
        Some(ClientEndpointStatus::Connecting)
    );
    assert!(!state.endpoint_has_snapshot(&remote));
}

#[test]
fn live_catalog_active_removal_does_not_retain_remote_projection_or_input() {
    let (mut state, remote) = state_with_remote();
    assert!(state.activate_endpoint_projection(&remote));
    state.set_pane_surface(surface());
    state.mode = ClientShellMode::Prefix;
    state.overlay = Some(ClientShellOverlay::Onboarding);
    state.select_unavailable_local();
    state.retire_endpoint(&remote);
    state.set_endpoint_catalog(&[]);
    assert!(state.endpoint_is_active(&ClientEndpointId::Local));
    assert!(state.snapshot.is_none());
    assert!(state.pane_surface.is_none());
    assert!(state.pending_pane_surface.is_none());
    assert!(state.overlay.is_none());
    assert_eq!(state.mode, ClientShellMode::Terminal);
    assert!(state.endpoint_has_snapshot(&ClientEndpointId::Local));
    let frame = state.compose(100, 30).unwrap();
    let buffer = frame.to_ratatui_buffer().unwrap();
    let text = buffer
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(!text.contains("remote-workspace"));
}

#[test]
fn machine_navigation_does_not_require_a_local_snapshot_or_surface() {
    for (cols, rows) in [(100, 28), (36, 18)] {
        let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
        let profile = remote_profile();
        let remote = ClientEndpointId::Ssh(profile.id.clone());
        state.set_endpoint_catalog(&[profile]);
        state.set_endpoint_status(&ClientEndpointId::Local, ClientEndpointStatus::Reconnecting);
        state.set_endpoint_status(&remote, ClientEndpointStatus::Online);
        state.set_endpoint_snapshot(&remote, Box::new(snapshot()));
        assert!(state.snapshot.is_none());
        assert!(state.pane_surface.is_none());
        let frame = state
            .compose(cols, rows)
            .expect("connection chrome without Local");
        let local = state
            .hits
            .machines
            .iter()
            .find(|hit| hit.endpoint_id.is_local())
            .unwrap()
            .rect;
        let buffer = frame.to_ratatui_buffer().unwrap();
        let local_row = (local.x..local.right())
            .map(|x| buffer[(x, local.y)].symbol())
            .collect::<String>();
        assert!(!local_row.contains("reconnecting"));
        assert!(
            !local_row.contains('◐'),
            "Local never gets a connection badge"
        );
        let hit = state
            .hits
            .machines
            .iter()
            .find(|hit| hit.endpoint_id == remote)
            .unwrap()
            .rect;
        let mut outcome = ClientShellInput::default();
        state.handle_mouse(
            crossterm::event::MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: hit.x + 5,
                row: hit.y,
                modifiers: KeyModifiers::NONE,
            },
            &mut outcome,
        );
        assert!(
            matches!(outcome.actions.as_slice(), [ClientShellAction::ActivateEndpoint { endpoint_id, .. }] if endpoint_id == &remote)
        );
        assert!(
            state.snapshot.is_none(),
            "selection is committed only by coherent activation"
        );
    }
}

#[test]
fn sidebar_renders_local_and_saved_ssh_endpoints_with_status() {
    let (mut state, _) = state_with_remote();
    let frame = state.compose(100, 28).expect("combined endpoint frame");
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
    assert!(text.contains(super::super::local_endpoint_label()));
    assert!(text.contains("Build"));
    assert!(text.contains("remote-workspace"));
    let local = state
        .hits
        .machines
        .iter()
        .find(|hit| hit.endpoint_id.is_local())
        .expect("local machine row")
        .rect;
    let remote = state
        .hits
        .machines
        .iter()
        .find(|hit| !hit.endpoint_id.is_local())
        .expect("remote machine row")
        .rect;
    let buffer = frame.to_ratatui_buffer().expect("frame should reconstruct");
    assert_ne!(buffer[(local.right() - 1, local.y)].symbol(), "●");
    assert_eq!(buffer[(remote.right() - 1, remote.y)].symbol(), "●");
    assert_eq!(
        buffer[(remote.right() - 1, remote.y)].fg,
        state.config.palette.green
    );

    state.sidebar_collapsed = true;
    let frame = state.compose(100, 28).expect("collapsed endpoint frame");
    let local = state
        .hits
        .machines
        .iter()
        .find(|hit| hit.endpoint_id.is_local())
        .expect("collapsed local machine row")
        .rect;
    let remote = state
        .hits
        .machines
        .iter()
        .find(|hit| !hit.endpoint_id.is_local())
        .expect("collapsed remote machine row")
        .rect;
    let buffer = frame.to_ratatui_buffer().expect("frame should reconstruct");
    assert_ne!(buffer[(local.right() - 1, local.y)].symbol(), "●");
    assert_eq!(buffer[(remote.right() - 1, remote.y)].symbol(), "●");
}

#[test]
fn saved_machine_preserves_endpoint_scoped_worktree_collapses() {
    fn add_worktree_group(snapshot: &mut ClientShellSnapshot, parent_id: &str, child_id: &str) {
        snapshot.workspaces[0].workspace_id = parent_id.into();
        snapshot.workspaces[0].worktree = Some(ClientShellWorktree {
            key: "repo".into(),
            label: "repo".into(),
            is_linked_worktree: false,
        });
        let mut child = snapshot.workspaces[0].clone();
        child.workspace_id = child_id.into();
        child.active_tab_id = format!("tab_{child_id}");
        child.number = 2;
        child.label = "feature".into();
        child.focused = false;
        child.agent_status = AgentStatus::Blocked;
        child.worktree = Some(ClientShellWorktree {
            key: "repo".into(),
            label: "repo".into(),
            is_linked_worktree: true,
        });
        snapshot.workspaces.push(child);
    }

    let (mut state, remote_id) = state_with_remote();
    let mut local = snapshot();
    add_worktree_group(&mut local, "ws_1", "ws_2");
    state.set_snapshot(Box::new(local));
    let mut remote = snapshot();
    remote.boot_id = "remote-boot".into();
    remote.focused_workspace_id = Some("remote_ws_1".into());
    add_worktree_group(&mut remote, "remote_ws_1", "remote_ws_2");
    state.set_endpoint_snapshot(&remote_id, Box::new(remote));

    state.open_workspace_context_menu("ws_1".into(), 0, 0);
    let toggle_index = match state.overlay.as_ref() {
        Some(ClientShellOverlay::ContextMenu(menu)) => menu
            .items()
            .iter()
            .position(|item| item.action == ClientContextMenuAction::ToggleGroup)
            .expect("collapse menu item"),
        _ => panic!("workspace context menu"),
    };
    state.activate_context_menu_item(toggle_index, &mut ClientShellInput::default());

    let frame = state
        .compose(100, 28)
        .expect("collapsed local worktree group");
    assert!(!state
        .hits
        .workspaces
        .iter()
        .any(|hit| { hit.endpoint_id == ClientEndpointId::Local && hit.workspace_id == "ws_2" }));
    assert!(state
        .hits
        .workspaces
        .iter()
        .any(|hit| hit.endpoint_id == remote_id && hit.workspace_id == "remote_ws_2"));
    let local_parent = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id == ClientEndpointId::Local && hit.workspace_id == "ws_1")
        .expect("local parent workspace");
    let (local_toggle, key) = local_parent
        .group_toggle
        .as_ref()
        .expect("local worktree group marker");
    assert_eq!(key, "repo");
    let buffer = frame.to_ratatui_buffer().expect("frame should reconstruct");
    assert_eq!(buffer[(local_toggle.x, local_toggle.y)].symbol(), "▸");
    assert!((local_parent.rect.x..local_parent.rect.right())
        .any(|x| buffer[(x, local_parent.rect.y)].fg == state.config.palette.red));

    assert!(state.activate_endpoint_projection(&remote_id));
    let mut remote_surface = surface();
    remote_surface.boot_id = "remote-boot".into();
    state.set_pane_surface(remote_surface);
    state
        .compose(100, 28)
        .expect("active remote worktree group");
    let mut switch = ClientShellInput::default();
    state.record_binding(
        crate::input::KeybindMatch::Action(crate::input::KeybindAction::SwitchWorkspace(1)),
        &mut switch,
    );
    assert!(matches!(
        &switch.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(
                &request.method,
                crate::api::schema::Method::WorkspaceFocus(target)
                    if target.workspace_id == "remote_ws_2"
            )
    ));
    let remote_parent = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id == remote_id && hit.workspace_id == "remote_ws_1")
        .expect("visible remote worktree parent")
        .rect;
    let remote_child = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id == remote_id && hit.workspace_id == "remote_ws_2")
        .expect("visible remote worktree child")
        .rect;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: remote_parent.x + 3,
        row: remote_parent.y,
        modifiers: KeyModifiers::empty(),
    })]);
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: remote_child.x + 3,
        row: remote_child.bottom(),
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(matches!(
        state.chrome_drag,
        Some(ClientChromeDrag::Workspace {
            target: Some(_),
            ..
        })
    ));
    state.chrome_drag = None;
    state.workspace_press = None;

    let remote_toggle = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id == remote_id && hit.workspace_id == "remote_ws_1")
        .and_then(|hit| hit.group_toggle.as_ref())
        .expect("remote worktree group marker")
        .0;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: remote_toggle.x,
        row: remote_toggle.y,
        modifiers: KeyModifiers::empty(),
    })]);
    state.compose(100, 28).expect("both groups collapsed");
    assert!(!state
        .hits
        .workspaces
        .iter()
        .any(|hit| { hit.endpoint_id == remote_id && hit.workspace_id == "remote_ws_2" }));

    let local_toggle = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id == ClientEndpointId::Local && hit.workspace_id == "ws_1")
        .and_then(|hit| hit.group_toggle.as_ref())
        .expect("collapsed local group marker")
        .0;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: local_toggle.x,
        row: local_toggle.y,
        modifiers: KeyModifiers::empty(),
    })]);
    state.compose(100, 28).expect("only remote group collapsed");
    assert!(state
        .hits
        .workspaces
        .iter()
        .any(|hit| { hit.endpoint_id == ClientEndpointId::Local && hit.workspace_id == "ws_2" }));
    assert!(!state
        .hits
        .workspaces
        .iter()
        .any(|hit| { hit.endpoint_id == remote_id && hit.workspace_id == "remote_ws_2" }));
}

#[test]
fn expanded_machine_sidebar_reveals_newly_focused_workspace() {
    let (mut state, remote_id) = state_with_remote();
    let mut initial = snapshot();
    let template = initial.workspaces[0].clone();
    initial.workspaces = (1..=12)
        .map(|number| ClientShellWorkspace {
            workspace_id: format!("ws_{number}"),
            number,
            label: format!("space-{number}"),
            focused: number == 1,
            ..template.clone()
        })
        .collect();
    // Reuse workspace IDs across machines so revealing must be endpoint-scoped.
    let mut remote = initial.clone();
    remote.boot_id = "remote-boot".into();
    remote.workspaces.push(ClientShellWorkspace {
        workspace_id: "ws_13".into(),
        number: 13,
        focused: false,
        ..template.clone()
    });
    state.set_endpoint_snapshot(&remote_id, Box::new(remote));
    state.set_snapshot(Box::new(initial));
    state.compose(106, 20).expect("full machines sidebar");
    assert!(state.hits.workspace_max_scroll > 0);

    let mut update = state.snapshot.as_deref().expect("snapshot").clone();
    update.revision = 2;
    update.workspaces.push(ClientShellWorkspace {
        workspace_id: "ws_13".into(),
        number: 13,
        label: "new-space".into(),
        ..template
    });
    update.focused_workspace_id = Some("ws_13".into());
    for workspace in &mut update.workspaces {
        workspace.focused = workspace.workspace_id == "ws_13";
    }
    state.set_snapshot(Box::new(update));
    let mut updated_surface = surface();
    updated_surface.projection_revision = 2;
    state.set_pane_surface(updated_surface);
    state.compose(106, 2).expect("zero-height workspace body");
    assert!(state.reveal_focused_workspace);
    state.compose(106, 20).expect("new workspace revealed");
    assert!(state
        .hits
        .workspaces
        .iter()
        .any(|hit| { hit.endpoint_id == ClientEndpointId::Local && hit.workspace_id == "ws_13" }));

    state.workspace_scroll = 0;
    state.compose(106, 20).expect("manual scroll");
    assert_eq!(state.workspace_scroll, 0);
    assert!(!state
        .hits
        .workspaces
        .iter()
        .any(|hit| { hit.endpoint_id == ClientEndpointId::Local && hit.workspace_id == "ws_13" }));
    let unchanged = state.snapshot.as_deref().expect("snapshot").clone();
    state.set_snapshot(Box::new(unchanged));
    state
        .compose(106, 20)
        .expect("unchanged focus preserves scroll");
    assert_eq!(state.workspace_scroll, 0);
}

#[test]
fn expanded_machine_sidebar_applies_space_row_gap_within_each_machine() {
    let (mut state, remote_id) = state_with_remote();
    state.config.spaces.row_gap = 1;

    let add_second_workspace = |snapshot: &mut ClientShellSnapshot| {
        let mut workspace = snapshot.workspaces[0].clone();
        workspace.workspace_id = "ws_2".into();
        workspace.active_tab_id = "tab_2".into();
        workspace.number = 2;
        workspace.label = "second-workspace".into();
        workspace.focused = false;
        snapshot.workspaces.push(workspace);
    };
    let mut local = snapshot();
    add_second_workspace(&mut local);
    state.set_snapshot(Box::new(local));
    let mut remote = snapshot();
    remote.boot_id = "remote-boot".into();
    remote.workspaces[0].worktree = Some(ClientShellWorktree {
        key: "repo".into(),
        label: "repo".into(),
        is_linked_worktree: false,
    });
    add_second_workspace(&mut remote);
    remote.workspaces[1].worktree = Some(ClientShellWorktree {
        key: "repo".into(),
        label: "repo".into(),
        is_linked_worktree: true,
    });
    let mut third = remote.workspaces[1].clone();
    third.workspace_id = "ws_3".into();
    third.number = 3;
    third.label = "third-workspace".into();
    third.worktree = None;
    remote.workspaces.push(third);
    state.set_endpoint_snapshot(&remote_id, Box::new(remote));

    state.compose(100, 40).expect("combined endpoint frame");
    let local_workspaces = state
        .hits
        .workspaces
        .iter()
        .filter(|hit| hit.endpoint_id.is_local())
        .collect::<Vec<_>>();
    assert_eq!(local_workspaces.len(), 2);
    assert_eq!(
        local_workspaces[1].rect.y,
        local_workspaces[0].rect.bottom() + 1
    );

    let local_machine = state
        .hits
        .machines
        .iter()
        .find(|hit| hit.endpoint_id.is_local())
        .expect("local machine");
    let remote_machine = state
        .hits
        .machines
        .iter()
        .find(|hit| hit.endpoint_id == remote_id)
        .expect("remote machine");
    assert_eq!(local_workspaces[0].rect.y, local_machine.rect.bottom());
    assert_eq!(remote_machine.rect.y, local_workspaces[1].rect.bottom());

    let remote_workspaces = state
        .hits
        .workspaces
        .iter()
        .filter(|hit| hit.endpoint_id == remote_id)
        .collect::<Vec<_>>();
    assert_eq!(remote_workspaces.len(), 3);
    assert_eq!(remote_workspaces[0].rect.y, remote_machine.rect.bottom());
    assert_eq!(
        remote_workspaces[1].rect.y,
        remote_workspaces[0].rect.bottom()
    );
    assert_eq!(
        remote_workspaces[2].rect.y,
        remote_workspaces[1].rect.bottom() + 1
    );

    state.workspace_scroll = usize::MAX;
    state.compose(100, 18).expect("scrolled endpoint frame");
    let metrics = state
        .hits
        .workspace_scroll_metrics
        .expect("workspace scroll metrics");
    assert!(metrics.max_offset_from_bottom > 0);
    assert_eq!(metrics.offset_from_bottom, 0);
    assert_eq!(state.workspace_scroll, metrics.max_offset_from_bottom);
    let visible_remote = state
        .hits
        .workspaces
        .iter()
        .filter(|hit| hit.endpoint_id == remote_id)
        .collect::<Vec<_>>();
    assert_eq!(visible_remote.len(), 3);
    let gap_y = visible_remote[1].rect.bottom();
    assert_eq!(visible_remote[2].rect.y, gap_y + 1);
    assert!(visible_remote[2].rect.bottom() <= state.hits.workspace_body.bottom());
    assert!(state
        .hits
        .workspaces
        .iter()
        .all(|hit| gap_y < hit.rect.top() || gap_y >= hit.rect.bottom()));
}

#[test]
fn active_workspace_is_the_only_highlight_when_machine_is_expanded() {
    let (mut state, endpoint_id) = state_with_remote();
    assert!(state.activate_endpoint_projection(&endpoint_id));
    let mut remote_surface = surface();
    remote_surface.boot_id = "remote-boot".into();
    state.set_pane_surface(remote_surface);

    let frame = state.compose(100, 28).expect("combined endpoint frame");
    let machine = state
        .hits
        .machines
        .iter()
        .find(|hit| hit.endpoint_id == endpoint_id)
        .expect("remote machine hit")
        .rect;
    let workspace = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id == endpoint_id)
        .expect("remote workspace hit")
        .rect;
    let buffer = frame.to_ratatui_buffer().expect("frame should reconstruct");
    assert_ne!(
        buffer[(machine.x, machine.y)].bg,
        state.config.palette.active_row_bg
    );
    assert_eq!(
        buffer[(workspace.x + 2, workspace.y)].bg,
        state.config.palette.active_row_bg
    );

    state.collapsed_endpoints.insert(endpoint_id.clone());
    let frame = state.compose(100, 28).expect("collapsed endpoint frame");
    let machine = state
        .hits
        .machines
        .iter()
        .find(|hit| hit.endpoint_id == endpoint_id)
        .expect("remote machine hit")
        .rect;
    let buffer = frame.to_ratatui_buffer().expect("frame should reconstruct");
    assert_eq!(
        buffer[(machine.x, machine.y)].bg,
        state.config.palette.active_row_bg
    );
}

#[test]
fn aggregate_agents_use_configured_rows_machine_token_and_status_colors() {
    use crate::api::schema::AgentStatus;
    use crate::config::{AgentSidebarToken, StatusIndicatorStyle};

    let mut config = Config::default();
    config.ui.status_indicators = StatusIndicatorStyle::Symbols;
    config.ui.sidebar.agents.rows = vec![vec![
        AgentSidebarToken::StateIcon,
        AgentSidebarToken::Machine,
        AgentSidebarToken::Agent,
    ]];
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let profile = remote_profile();
    let endpoint_id = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Online);

    let mut local = snapshot();
    local.agents = vec![agent("local agent", AgentStatus::Idle, 1)];
    state.set_snapshot(Box::new(local));
    state.set_pane_surface(surface());
    let mut remote = snapshot();
    remote.boot_id = "remote-boot".into();
    remote.agents = vec![agent("remote agent", AgentStatus::Blocked, 1)];
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote));

    let frame = state.compose(100, 28).expect("combined endpoint frame");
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
    let local_label = super::super::endpoints::local_endpoint_label();
    assert!(
        text.contains(&format!("○ {local_label} · local agent")),
        "frame: {text}"
    );
    assert!(text.contains("× Build · remote agent"), "frame: {text}");
    assert!(text.contains("grouped"), "frame: {text}");
    let toggle = state.hits.agent_sort_toggle;
    assert!(!toggle.is_empty());
    let click = state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: toggle.x,
        row: toggle.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert_eq!(
        state.config.agent_panel_sort,
        crate::config::AgentPanelSortConfig::Priority
    );
    assert!(click.actions.is_empty());

    let buffer = frame
        .to_ratatui_buffer()
        .expect("aggregate frame should reconstruct");
    assert!(buffer
        .content()
        .iter()
        .any(|cell| cell.symbol() == "×" && cell.fg == state.config.palette.red));
}

#[test]
fn current_workspace_agent_view_excludes_same_workspace_id_on_other_machine() {
    use crate::api::schema::AgentStatus;
    use crate::config::AgentSidebarToken;

    let mut config = Config::default();
    config.ui.sidebar.agents.rows =
        vec![vec![AgentSidebarToken::Machine, AgentSidebarToken::Agent]];
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let profile = remote_profile();
    let endpoint_id = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Online);

    let mut local = snapshot();
    local.agent_view_label = Some("current space".into());
    local.agent_order = vec!["pane_1".into()];
    local.agents = vec![agent("local agent", AgentStatus::Idle, 1)];
    state.set_snapshot(Box::new(local));
    state.set_pane_surface(surface());

    let mut remote = snapshot();
    remote.boot_id = "remote-boot".into();
    remote.agent_view_label = Some("current space".into());
    remote.agent_order = vec!["pane_1".into()];
    remote.agents = vec![agent("remote agent", AgentStatus::Idle, 1)];
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote));
    let view = current_workspace_view();
    state.set_test_endpoint_agent_view(&ClientEndpointId::Local, Some(view.clone()));
    state.set_test_endpoint_agent_view(&endpoint_id, Some(view));

    let frame = state.compose(100, 28).expect("combined endpoint frame");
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
    let local_agent_row = format!(
        "{} · local agent",
        super::super::endpoints::local_endpoint_label()
    );
    assert!(text.contains(&local_agent_row), "frame: {text}");
    assert!(!text.contains("Build · remote agent"), "frame: {text}");

    assert!(state.activate_endpoint_projection(&endpoint_id));
    let mut remote_surface = surface();
    remote_surface.boot_id = "remote-boot".into();
    state.set_pane_surface(remote_surface);
    let frame = state.compose(100, 28).expect("remote endpoint frame");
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
    assert!(!text.contains(&local_agent_row), "frame: {text}");
    assert!(text.contains("Build · remote agent"), "frame: {text}");
}

#[test]
fn current_workspace_or_blocked_keeps_foreign_attention_only() {
    use crate::api::schema::{
        AgentStatus, AgentViewBuiltinField, AgentViewField, AgentViewFilter, AgentViewValue,
    };
    use crate::config::AgentSidebarToken;

    let mut config = Config::default();
    config.ui.sidebar.agents.rows =
        vec![vec![AgentSidebarToken::Machine, AgentSidebarToken::Agent]];
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let profile = remote_profile();
    let endpoint_id = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Online);

    let mut local = snapshot();
    local.agent_view_label = Some("focus".into());
    local.agents = vec![agent("local agent", AgentStatus::Idle, 1)];
    state.set_snapshot(Box::new(local));
    state.set_pane_surface(surface());

    let mut remote = snapshot();
    remote.boot_id = "remote-boot".into();
    remote.agents = vec![
        agent("remote idle", AgentStatus::Idle, 1),
        ClientShellAgent {
            pane_id: "pane_2".into(),
            name: Some("remote blocked".into()),
            agent_status: AgentStatus::Blocked,
            focused: false,
            ..agent("remote blocked", AgentStatus::Blocked, 2)
        },
    ];
    remote.panes.push(ClientShellPane {
        pane_id: "pane_2".into(),
        focused: false,
        ..remote.panes[0].clone()
    });
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote));

    let mut view = current_workspace_view();
    view.label = Some("focus".into());
    view.filter = Some(AgentViewFilter::Any {
        filters: vec![
            view.filter.take().expect("current workspace filter"),
            AgentViewFilter::Eq {
                field: AgentViewField::Builtin(AgentViewBuiltinField::Status),
                value: AgentViewValue::String("blocked".into()),
            },
        ],
    });
    state.set_test_endpoint_agent_view(&ClientEndpointId::Local, Some(view));

    let frame = state.compose(100, 28).expect("combined endpoint frame");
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
    let local_agent_row = format!(
        "{} · local agent",
        super::super::endpoints::local_endpoint_label()
    );
    assert!(text.contains(&local_agent_row), "frame: {text}");
    assert!(!text.contains("Build · remote idle"), "frame: {text}");
    assert!(text.contains("Build · remote blocked"), "frame: {text}");
}

#[test]
fn selected_default_view_ignores_inactive_endpoint_projection() {
    use crate::api::schema::{
        AgentStatus, AgentViewBuiltinField, AgentViewField, AgentViewFilter, AgentViewValue,
    };
    use crate::config::AgentSidebarToken;

    let mut config = Config::default();
    config.ui.sidebar.agents.rows =
        vec![vec![AgentSidebarToken::Machine, AgentSidebarToken::Agent]];
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let profile = remote_profile();
    let endpoint_id = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Online);

    let mut local = snapshot();
    local.agents = vec![agent("local agent", AgentStatus::Idle, 1)];
    state.set_snapshot(Box::new(local));
    state.set_pane_surface(surface());
    let mut remote = snapshot();
    remote.boot_id = "remote-boot".into();
    remote.agent_view_label = Some("blocked".into());
    remote.agent_order.clear();
    remote.agents = vec![agent("remote agent", AgentStatus::Idle, 1)];
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote));
    state.set_test_endpoint_agent_view(&ClientEndpointId::Local, None);
    state.set_test_endpoint_agent_view(
        &endpoint_id,
        Some(crate::api::schema::AgentViewSetParams {
            source: "remote.views".into(),
            label: Some("blocked".into()),
            filter: Some(AgentViewFilter::Eq {
                field: AgentViewField::Builtin(AgentViewBuiltinField::Status),
                value: AgentViewValue::String("blocked".into()),
            }),
            sort: Vec::new(),
        }),
    );

    let frame = state.compose(100, 28).expect("combined endpoint frame");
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
    let local_agent_row = format!(
        "{} · local agent",
        super::super::endpoints::local_endpoint_label()
    );
    assert!(text.contains(&local_agent_row), "frame: {text}");
    assert!(text.contains("Build · remote agent"), "frame: {text}");
    assert!(text.contains("grouped"), "frame: {text}");
}

#[test]
fn newer_snapshot_does_not_reuse_stale_agent_view_projection() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    let mut local = snapshot();
    local.agent_view_label = Some("current space".into());
    state.set_snapshot(Box::new(local.clone()));
    state.set_test_endpoint_agent_view(&ClientEndpointId::Local, Some(current_workspace_view()));
    let endpoint = state
        .endpoints
        .iter()
        .find(|endpoint| endpoint.endpoint_id.is_local())
        .expect("local endpoint");
    assert!(matches!(
        ClientShellState::endpoint_agent_view(endpoint),
        Some(Ok(Some(_)))
    ));

    state.set_test_endpoint_agent_view_projection(
        &ClientEndpointId::Local,
        "foreign-boot",
        99,
        None,
    );
    let endpoint = state
        .endpoints
        .iter()
        .find(|endpoint| endpoint.endpoint_id.is_local())
        .expect("local endpoint");
    assert!(matches!(
        ClientShellState::endpoint_agent_view(endpoint),
        Some(Ok(Some(_)))
    ));

    local.revision += 1;
    state.set_snapshot(Box::new(local));
    let endpoint = state
        .endpoints
        .iter()
        .find(|endpoint| endpoint.endpoint_id.is_local())
        .expect("local endpoint");
    assert!(ClientShellState::endpoint_agent_view(endpoint).is_none());
}

#[test]
fn legacy_custom_views_keep_v1_per_endpoint_projection() {
    use crate::api::schema::AgentStatus;
    use crate::config::AgentSidebarToken;

    let mut config = Config::default();
    config.ui.sidebar.agents.rows =
        vec![vec![AgentSidebarToken::Machine, AgentSidebarToken::Agent]];
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let profile = remote_profile();
    let endpoint_id = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Online);

    let mut local = snapshot();
    local.agent_view_label = Some("current space".into());
    local.agent_order = vec!["pane_1".into()];
    local.agents = vec![agent("local agent", AgentStatus::Idle, 1)];
    state.set_snapshot(Box::new(local));
    state.set_pane_surface(surface());
    let mut remote = snapshot();
    remote.boot_id = "remote-boot".into();
    remote.agent_view_label = Some("current space".into());
    remote.agent_order = vec!["pane_1".into()];
    remote.agents = vec![agent("remote agent", AgentStatus::Idle, 1)];
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote));

    let frame = state.compose(100, 28).expect("legacy combined frame");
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
    let local_agent_row = format!(
        "{} · local agent",
        super::super::endpoints::local_endpoint_label()
    );
    assert!(text.contains(&local_agent_row), "frame: {text}");
    assert!(text.contains("Build · remote agent"), "frame: {text}");
}

#[test]
fn selected_custom_sort_orders_rendering_and_indexed_navigation() {
    use crate::api::schema::{
        AgentStatus, AgentViewBuiltinSortField, AgentViewSort, AgentViewSortField,
        AgentViewSortOrder,
    };
    use crate::config::AgentSidebarToken;

    let mut config = Config::default();
    config.ui.agent_panel_sort = crate::config::AgentPanelSortConfig::Priority;
    config.ui.sidebar.agents.rows =
        vec![vec![AgentSidebarToken::Machine, AgentSidebarToken::Agent]];
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let profile = remote_profile();
    let endpoint_id = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Online);

    let mut local = snapshot();
    local.agent_view_label = Some("recent".into());
    local.agents = vec![agent("local blocked", AgentStatus::Blocked, 1)];
    state.set_snapshot(Box::new(local));
    state.set_pane_surface(surface());
    let mut remote = snapshot();
    remote.boot_id = "remote-boot".into();
    remote.agents = vec![agent("remote idle", AgentStatus::Idle, 9)];
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote));

    let mut view = current_workspace_view();
    view.label = Some("recent".into());
    view.filter = None;
    view.sort = vec![AgentViewSort {
        field: AgentViewSortField::Builtin(AgentViewBuiltinSortField::StateChangeSeq),
        order: AgentViewSortOrder::Desc,
    }];
    state.set_test_endpoint_agent_view(&ClientEndpointId::Local, Some(view));

    let frame = state.compose(100, 28).expect("custom sorted frame");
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
    let local_blocked_row = format!(
        "{} · local blocked",
        super::super::endpoints::local_endpoint_label()
    );
    assert!(
        text.find("Build · remote idle").expect("remote row")
            < text.find(&local_blocked_row).expect("local row"),
        "frame: {text}"
    );

    let mut outcome = ClientShellInput::default();
    assert!(
        state.handle_endpoint_navigation(crate::input::KeybindAction::FocusAgent(0), &mut outcome,)
    );
    assert!(matches!(
        outcome.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id: selected,
            target: Some(ClientEndpointFocusTarget::Pane(pane_id)),
        }] if selected == &endpoint_id && pane_id == "pane_1"
    ));
}

#[test]
fn selected_position_sort_uses_public_tab_and_pane_numbers() {
    use crate::api::schema::{
        AgentStatus, AgentViewBuiltinSortField, AgentViewSort, AgentViewSortField,
        AgentViewSortOrder,
    };

    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    let mut selected = snapshot();
    selected.agent_view_label = Some("positions".into());

    let mut tab_nine = selected.tabs[0].clone();
    tab_nine.tab_id = "ws_1:t9".into();
    tab_nine.number = 9;
    let mut tab_two = tab_nine.clone();
    tab_two.tab_id = "ws_1:t2".into();
    tab_two.number = 2;
    selected.tabs = vec![tab_nine, tab_two];

    let mut pane_tab_nine = selected.panes[0].clone();
    pane_tab_nine.tab_id = "ws_1:t9".into();
    pane_tab_nine.pane_id = "ws_1:p1".into();
    let mut pane_nine = pane_tab_nine.clone();
    pane_nine.tab_id = "ws_1:t2".into();
    pane_nine.pane_id = "ws_1:p9".into();
    let mut pane_two = pane_nine.clone();
    pane_two.pane_id = "ws_1:p2".into();
    selected.panes = vec![pane_tab_nine, pane_nine, pane_two];

    let mut late_tab = agent("tab nine", AgentStatus::Idle, 1);
    late_tab.tab_id = "ws_1:t9".into();
    late_tab.pane_id = "ws_1:p1".into();
    let mut late_pane = agent("pane nine", AgentStatus::Idle, 1);
    late_pane.tab_id = "ws_1:t2".into();
    late_pane.pane_id = "ws_1:p9".into();
    let mut early_pane = agent("pane two", AgentStatus::Idle, 1);
    early_pane.tab_id = "ws_1:t2".into();
    early_pane.pane_id = "ws_1:p2".into();
    selected.agents = vec![late_tab, late_pane, early_pane];
    state.set_snapshot(Box::new(selected));

    let mut view = current_workspace_view();
    view.label = Some("positions".into());
    view.filter = None;
    view.sort = vec![
        AgentViewSort {
            field: AgentViewSortField::Builtin(AgentViewBuiltinSortField::TabOrder),
            order: AgentViewSortOrder::Asc,
        },
        AgentViewSort {
            field: AgentViewSortField::Builtin(AgentViewBuiltinSortField::PaneOrder),
            order: AgentViewSortOrder::Asc,
        },
    ];
    state.set_test_endpoint_agent_view(&ClientEndpointId::Local, Some(view));

    let names = aggregate_navigation::aggregate_agent_rows(
        &state.endpoints,
        &state.active_endpoint_id,
        crate::config::AgentPanelSortConfig::Priority,
    )
    .into_iter()
    .map(|row| row.agent.name.as_deref().expect("agent name"))
    .collect::<Vec<_>>();
    assert_eq!(names, ["pane two", "pane nine", "tab nine"]);
}

#[test]
fn aggregate_priority_uses_client_observed_recency_across_machines() {
    use crate::api::schema::AgentStatus;
    use crate::config::AgentSidebarToken;

    let mut config = Config::default();
    config.ui.agent_panel_sort = crate::config::AgentPanelSortConfig::Priority;
    config.ui.sidebar.agents.rows =
        vec![vec![AgentSidebarToken::Machine, AgentSidebarToken::Agent]];
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let profile = remote_profile();
    let endpoint_id = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Online);

    let mut local = snapshot();
    local.agents = vec![agent("local agent", AgentStatus::Idle, 1)];
    state.set_snapshot(Box::new(local));
    state.set_pane_surface(surface());
    let mut remote = snapshot();
    remote.boot_id = "remote-boot".into();
    remote.agents = vec![agent("remote agent", AgentStatus::Idle, 1)];
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote.clone()));

    let mut local = snapshot();
    local.agents = vec![agent("local agent", AgentStatus::Idle, 2)];
    state.set_snapshot(Box::new(local));
    let frame_text = |state: &mut ClientShellState| {
        let frame = state.compose(100, 28).expect("combined endpoint frame");
        frame
            .cells
            .chunks(frame.width as usize)
            .map(|row| {
                row.iter()
                    .map(|cell| cell.symbol.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let local_agent_row = format!(
        "{} · local agent",
        super::super::endpoints::local_endpoint_label()
    );
    let text = frame_text(&mut state);
    assert!(
        text.find(&local_agent_row).expect("local agent")
            < text.find("Build · remote agent").expect("remote agent")
    );

    remote.agents = vec![agent("remote agent", AgentStatus::Working, 2)];
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote.clone()));
    let text = frame_text(&mut state);
    assert!(
        text.find("Build · remote agent").expect("remote agent")
            < text.find(&local_agent_row).expect("local agent")
    );

    remote.agents = vec![agent("remote agent", AgentStatus::Idle, 3)];
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote));
    let text = frame_text(&mut state);
    assert!(
        text.find("Build · remote agent").expect("remote agent")
            < text.find(&local_agent_row).expect("local agent")
    );
    let mut outcome = ClientShellInput::default();
    assert!(
        state.handle_endpoint_navigation(crate::input::KeybindAction::FocusAgent(0), &mut outcome,)
    );
    assert!(matches!(
        outcome.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id: activated,
            target: Some(ClientEndpointFocusTarget::Pane(pane_id)),
        }] if activated == &endpoint_id && pane_id == "pane_1"
    ));
}

#[test]
fn unselected_endpoint_completion_projects_done_client_side() {
    use crate::api::schema::AgentStatus;

    let (mut state, endpoint_id) = state_with_remote();
    let mut remote = snapshot();
    remote.boot_id = "remote-boot".into();
    remote.agents = vec![agent("background agent", AgentStatus::Working, 2)];
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote.clone()));
    remote.revision = 2;
    remote.agents = vec![agent("background agent", AgentStatus::Idle, 3)];

    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote));

    let status = state
        .endpoints
        .iter()
        .find(|endpoint| endpoint.endpoint_id == endpoint_id)
        .and_then(|endpoint| endpoint.snapshot.as_deref())
        .and_then(|snapshot| snapshot.agents.first())
        .map(|agent| agent.agent_status);
    assert_eq!(status, Some(AgentStatus::Done));
    assert_eq!(state.active_endpoint_id, ClientEndpointId::Local);
}

#[test]
fn clicking_remote_machine_name_requests_activation_without_mutating_projection() {
    let (mut state, endpoint_id) = state_with_remote();
    state.compose(100, 28).expect("combined endpoint frame");
    let hit = state
        .hits
        .machines
        .iter()
        .find(|hit| hit.endpoint_id == endpoint_id)
        .expect("remote endpoint hit")
        .rect;
    let outcome = state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: hit.x + 3,
        row: hit.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(matches!(
        outcome.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id: activated,
            target: None,
        }] if activated == &endpoint_id
    ));
    assert_eq!(state.active_endpoint_id, ClientEndpointId::Local);
    assert_eq!(
        state
            .snapshot
            .as_deref()
            .map(|snapshot| snapshot.boot_id.as_str()),
        Some("boot-1")
    );
}

#[test]
fn clicking_local_can_cancel_a_remote_switch_while_local_is_still_displayed() {
    for workspace in [false, true] {
        let (mut state, remote) = state_with_remote();
        state.compose(100, 28).unwrap();
        let mut pending = ClientShellInput::default();
        assert!(state.activate_endpoint(remote, &mut pending));
        assert_eq!(state.active_endpoint_id, ClientEndpointId::Local);
        let rect = if workspace {
            state
                .hits
                .workspaces
                .iter()
                .find(|hit| hit.endpoint_id.is_local())
                .unwrap()
                .rect
        } else {
            state
                .hits
                .machines
                .iter()
                .find(|hit| hit.endpoint_id.is_local())
                .unwrap()
                .rect
        };
        let outcome = state.handle_raw_events(vec![
            RawInputEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rect.x + 5,
                row: rect.y,
                modifiers: KeyModifiers::empty(),
            }),
            RawInputEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: rect.x + 5,
                row: rect.y,
                modifiers: KeyModifiers::empty(),
            }),
        ]);
        assert!(
            matches!(outcome.actions.as_slice(), [ClientShellAction::ActivateEndpoint {
            endpoint_id: ClientEndpointId::Local, target,
        }] if target.is_some() == workspace)
        );
    }
}

#[test]
fn reconnecting_local_selection_still_reaches_the_runtime() {
    let (mut state, _) = state_with_remote();
    state.mark_endpoint_disconnected(&ClientEndpointId::Local);
    let mut outcome = ClientShellInput::default();
    state.focus_or_activate(
        ClientEndpointId::Local,
        ClientEndpointFocusTarget::Workspace("local-workspace".into()),
        &mut outcome,
    );
    assert!(
        matches!(outcome.actions.as_slice(), [ClientShellAction::ActivateEndpoint {
        endpoint_id: ClientEndpointId::Local,
        target: Some(ClientEndpointFocusTarget::Workspace(id)),
    }] if id == "local-workspace")
    );
}

#[test]
fn machine_arrow_toggles_inactive_machine_without_switching() {
    for sidebar_collapsed in [false, true] {
        for status in [
            ClientEndpointStatus::Online,
            ClientEndpointStatus::Reconnecting,
        ] {
            let (mut state, remote_id) = state_with_remote();
            let mut other_profile = remote_profile();
            other_profile.id = ProfileId::parse("1123456789abcdef0123456789abcdef").unwrap();
            let other_id = ClientEndpointId::Ssh(other_profile.id.clone());
            state.set_endpoint_catalog(&[remote_profile(), other_profile]);
            state.set_endpoint_status(&other_id, ClientEndpointStatus::Online);
            state.set_endpoint_snapshot(&other_id, Box::new(snapshot()));
            state.set_endpoint_status(&remote_id, status);
            state.sidebar_collapsed = sidebar_collapsed;

            for collapsed in [true, false] {
                let frame = state.compose(100, 28).expect("three machine frame");
                let machine = state
                    .hits
                    .machines
                    .iter()
                    .find(|hit| hit.endpoint_id == remote_id)
                    .expect("remote machine")
                    .rect;
                let column = machine.x + u16::from(!sidebar_collapsed);
                let buffer = frame.to_ratatui_buffer().expect("frame buffer");
                assert_eq!(
                    buffer[(column, machine.y)].symbol(),
                    if collapsed { "▾" } else { "▸" }
                );
                let outcome = state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column,
                    row: machine.y,
                    modifiers: KeyModifiers::empty(),
                })]);
                assert!(
                    outcome.actions.is_empty(),
                    "collapse must not switch machines"
                );
                assert!(outcome.requests.is_empty());
                assert!(outcome.repaint);
                assert_eq!(state.active_endpoint_id, ClientEndpointId::Local);
                assert_eq!(state.snapshot.as_ref().unwrap().boot_id, "boot-1");
                assert_eq!(
                    state
                        .snapshot
                        .as_ref()
                        .unwrap()
                        .focused_workspace_id
                        .as_deref(),
                    Some("ws_1")
                );
                assert_eq!(state.collapsed_endpoints.contains(&remote_id), collapsed);
                assert!(!state.collapsed_endpoints.contains(&ClientEndpointId::Local));
                assert!(!state.collapsed_endpoints.contains(&other_id));
                assert!(state.endpoint_error.is_none());

                state.compose(100, 28).expect("toggled machine frame");
                assert_eq!(
                    state
                        .hits
                        .workspaces
                        .iter()
                        .any(|hit| hit.endpoint_id == remote_id),
                    !collapsed
                );
                for endpoint_id in [&ClientEndpointId::Local, &other_id] {
                    assert!(state
                        .hits
                        .workspaces
                        .iter()
                        .any(|hit| &hit.endpoint_id == endpoint_id));
                }
            }
        }
    }
}

#[test]
fn context_menu_lookup_ignores_inactive_endpoint_workspaces() {
    let (mut state, endpoint_id) = state_with_remote();
    state.compose(100, 28).expect("combined endpoint frame");
    let remote = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id == endpoint_id)
        .expect("remote workspace")
        .rect;
    let local = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id.is_local())
        .expect("local workspace")
        .rect;

    assert_eq!(
        state.active_endpoint_workspace_at((remote.x, remote.y)),
        None
    );
    assert_eq!(
        state.active_endpoint_workspace_at((local.x, local.y)),
        Some("ws_1".into())
    );
}

#[test]
fn future_surface_waits_for_its_exact_snapshot_revision() {
    let (mut state, _) = state_with_remote();
    let mut future = surface();
    future.projection_revision = 2;
    future.surface_revision = 2;
    state.set_pane_surface(future);
    assert_eq!(
        state
            .pane_surface
            .as_ref()
            .map(|surface| surface.projection_revision),
        Some(1)
    );
    assert_eq!(
        state
            .pending_pane_surface
            .as_ref()
            .map(|surface| surface.projection_revision),
        Some(2)
    );

    let mut next = snapshot();
    next.revision = 2;
    state.set_snapshot(Box::new(next));
    assert_eq!(
        state
            .pane_surface
            .as_ref()
            .map(|surface| surface.projection_revision),
        Some(2)
    );
    assert!(state.pending_pane_surface.is_none());
}

#[test]
fn inactive_endpoint_snapshot_cache_never_regresses_revision() {
    let (mut state, endpoint_id) = state_with_remote();
    let mut newest = snapshot();
    newest.boot_id = "remote-boot".into();
    newest.revision = 3;
    newest.workspaces[0].label = "newest".into();
    state.set_endpoint_snapshot(&endpoint_id, Box::new(newest));
    let mut delayed = snapshot();
    delayed.boot_id = "remote-boot".into();
    delayed.revision = 2;
    delayed.workspaces[0].label = "delayed".into();

    state.set_endpoint_snapshot(&endpoint_id, Box::new(delayed));

    let label = state
        .endpoints
        .iter()
        .find(|endpoint| endpoint.endpoint_id == endpoint_id)
        .and_then(|endpoint| endpoint.snapshot.as_deref())
        .and_then(|snapshot| snapshot.workspaces.first())
        .map(|workspace| workspace.label.as_str());
    assert_eq!(label, Some("newest"));
}

#[test]
fn new_connection_generation_accepts_a_lower_same_boot_projection_revision() {
    let (mut state, endpoint_id) = state_with_remote();
    let mut previous = snapshot();
    previous.boot_id = "shared-server-boot".into();
    previous.revision = 9;
    previous.workspaces[0].label = "old connection".into();
    state.cache_endpoint_snapshot_inactive_for_generation(&endpoint_id, 4, Box::new(previous));
    let mut reconnected = snapshot();
    reconnected.boot_id = "shared-server-boot".into();
    reconnected.revision = 1;
    reconnected.workspaces[0].label = "new connection".into();

    state.cache_endpoint_snapshot_inactive_for_generation(&endpoint_id, 5, Box::new(reconnected));

    let endpoint = state
        .endpoints
        .iter()
        .find(|endpoint| endpoint.endpoint_id == endpoint_id)
        .expect("remote endpoint");
    assert_eq!(endpoint.snapshot_generation, Some(5));
    assert_eq!(endpoint.snapshot.as_ref().unwrap().revision, 1);
    assert_eq!(
        endpoint.snapshot.as_ref().unwrap().workspaces[0].label,
        "new connection"
    );
}

#[test]
fn reconnect_same_endpoint_accepts_new_generation_surface_revision() {
    for previous_revision in [9, 1] {
        let (mut state, endpoint_id) = state_with_remote();
        let mut previous = snapshot();
        previous.boot_id = "shared-server-boot".into();
        previous.revision = previous_revision;
        state.cache_endpoint_snapshot_inactive_for_generation(&endpoint_id, 4, Box::new(previous));
        assert!(state.activate_endpoint_projection(&endpoint_id));
        let mut previous_surface = surface();
        previous_surface.boot_id = "shared-server-boot".into();
        previous_surface.projection_revision = previous_revision;
        previous_surface.surface_revision = 9;
        state.set_pane_surface(previous_surface.clone());
        previous_surface.projection_revision += 1;
        state.set_pane_surface(previous_surface);
        assert!(state.pending_pane_surface.is_some());
        state.agent_scroll = 7;

        state.mark_endpoint_disconnected(&endpoint_id);
        let mut reconnected = snapshot();
        reconnected.boot_id = "shared-server-boot".into();
        reconnected.revision = 1;
        state.cache_endpoint_snapshot_inactive_for_generation(
            &endpoint_id,
            5,
            Box::new(reconnected),
        );
        assert_eq!(state.snapshot.as_ref().unwrap().revision, previous_revision);
        assert_eq!(state.pane_surface.as_ref().unwrap().surface_revision, 9);

        state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Online);
        assert!(state.activate_endpoint_projection(&endpoint_id));
        assert!(state.compose(106, 20).is_none());
        let mut reconnected_surface = surface();
        reconnected_surface.boot_id = "shared-server-boot".into();
        reconnected_surface.projection_revision = 1;
        reconnected_surface.surface_revision = 1;
        state.set_pane_surface(reconnected_surface);

        assert_eq!(state.snapshot.as_ref().unwrap().revision, 1);
        assert_eq!(state.pane_surface.as_ref().unwrap().projection_revision, 1);
        assert_eq!(state.pane_surface.as_ref().unwrap().surface_revision, 1);
        assert!(state.pending_pane_surface.is_none());
        assert_eq!(state.agent_scroll, 7);
        assert!(state.compose(106, 20).is_some());
    }
}

#[test]
fn reconnect_snapshot_waits_for_coherent_activation_before_replacing_projection() {
    let (mut state, endpoint_id) = state_with_remote();
    assert!(state.activate_endpoint_projection(&endpoint_id));
    assert_eq!(state.snapshot.as_deref().unwrap().boot_id, "remote-boot");

    state.mark_endpoint_disconnected(&endpoint_id);
    let mut replacement = snapshot();
    replacement.boot_id = "replacement-boot".into();
    state.cache_endpoint_snapshot(&endpoint_id, Box::new(replacement));
    assert_eq!(state.snapshot.as_deref().unwrap().boot_id, "remote-boot");

    state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Online);
    assert!(state.activate_endpoint_projection(&endpoint_id));
    assert_eq!(
        state.snapshot.as_deref().unwrap().boot_id,
        "replacement-boot"
    );
}

#[test]
fn disconnected_active_endpoint_freezes_surface_and_marks_cached_ui_stale() {
    use crate::api::schema::AgentStatus;
    use crate::config::{AgentSidebarToken, StatusIndicatorStyle};

    let (mut state, endpoint_id) = state_with_remote();
    state.config.status_indicators = StatusIndicatorStyle::Symbols;
    state.config.agents.rows = vec![vec![
        AgentSidebarToken::StateIcon,
        AgentSidebarToken::Machine,
        AgentSidebarToken::Agent,
    ]];
    let endpoint = state
        .endpoints
        .iter_mut()
        .find(|endpoint| endpoint.endpoint_id == endpoint_id)
        .expect("remote endpoint");
    endpoint.snapshot.as_mut().expect("remote snapshot").agents =
        vec![agent("remote agent", AgentStatus::Blocked, 1)];
    assert!(state.activate_endpoint_projection(&endpoint_id));
    let mut remote_surface = surface();
    remote_surface.boot_id = "remote-boot".into();
    state.set_pane_surface(remote_surface);
    state.pending_integration_installs = 2;

    state.mark_endpoint_disconnected(&endpoint_id);
    let frame = state.compose(100, 28).expect("frozen endpoint frame");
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

    assert_eq!(state.pending_integration_installs, 0);
    assert_eq!(
        state.endpoint_status(&endpoint_id),
        Some(ClientEndpointStatus::Reconnecting)
    );
    assert!(text.contains("◐ reconnecting"), "frame: {text}");
    assert!(text.contains("Build · remote agent"), "frame: {text}");
    assert!(
        text.contains("LIVE"),
        "frozen surface should remain: {text}"
    );
    assert!(state.hits.panes.is_empty());
    assert!(frame.cursor.is_none());
    let buffer = frame.to_ratatui_buffer().expect("frame should reconstruct");
    let stale_icon = buffer
        .content()
        .iter()
        .find(|cell| cell.symbol() == "×")
        .expect("stale blocked icon");
    assert_eq!(stale_icon.fg, state.config.palette.overlay0);
}

#[cfg(unix)]
#[test]
fn graphics_scope_qualifies_colliding_boot_ids_by_endpoint() {
    let (mut state, endpoint_id) = state_with_remote();
    let local_scope = state.graphics_scope().to_owned();
    let mut remote = snapshot();
    remote.boot_id = "boot-1".into();
    state.set_endpoint_snapshot(&endpoint_id, Box::new(remote));
    assert!(state.activate_endpoint_projection(&endpoint_id));
    let remote_scope = state.graphics_scope();
    assert_ne!(local_scope, remote_scope);
    assert!(remote_scope.starts_with("ssh:0123456789abcdef0123456789abcdef:"));
}

#[cfg(unix)]
#[test]
fn local_direct_graphics_accept_server_ids_across_endpoint_switches_and_restarts() {
    use crate::kitty_graphics::surface::{direct_upload_control, host_image_id};
    use crate::protocol::{SurfaceGraphicsAssetKey, SurfaceGraphicsFormat, SurfaceGraphicsSource};

    let (mut state, remote_id) = state_with_remote();
    let asset = SurfaceGraphicsAssetKey {
        source: SurfaceGraphicsSource::PaneLayer {
            pane_id: "pane_1".into(),
            layer_id: "primary".into(),
        },
        image_width: 2,
        image_height: 2,
        format: SurfaceGraphicsFormat::Rgba,
        data_len: 16,
        data_fingerprint: 17,
    };
    let (server_image_id, _) = direct_upload_control("boot-1", &asset);
    assert_eq!(
        host_image_id(state.graphics_scope(), &asset),
        server_image_id
    );
    assert!(state.trust_direct_graphics_asset(&asset, server_image_id));
    assert!(!state.trust_direct_graphics_asset(&asset, server_image_id + 1));

    let mut remote = snapshot();
    remote.boot_id = "boot-1".into();
    state.set_endpoint_snapshot(&remote_id, Box::new(remote));
    assert!(state.activate_endpoint_projection(&remote_id));
    assert!(!state.trust_direct_graphics_asset(&asset, server_image_id));
    assert!(state.activate_endpoint_projection(&ClientEndpointId::Local));
    assert!(state.trust_direct_graphics_asset(&asset, server_image_id));

    let mut restarted = snapshot();
    restarted.boot_id = "replacement-boot".into();
    state.set_snapshot(Box::new(restarted));
    let (restarted_image_id, _) = direct_upload_control("replacement-boot", &asset);
    assert!(!state.trust_direct_graphics_asset(&asset, server_image_id));
    assert_eq!(
        host_image_id(state.graphics_scope(), &asset),
        restarted_image_id
    );
    assert!(state.trust_direct_graphics_asset(&asset, restarted_image_id));
}

#[test]
fn navigator_uses_machine_parents_only_for_federated_clients() {
    let (mut state, _) = state_with_remote();
    state.open_navigator_overlay();
    let ClientShellOverlay::Navigator(navigator) = state.overlay.as_ref().expect("navigator")
    else {
        panic!("expected navigator");
    };
    let rows =
        render::client_navigator_rows(&state.endpoints, &state.active_endpoint_id, navigator);
    let machines = rows
        .iter()
        .filter(|row| matches!(row.target, ClientNavigatorTarget::Machine { .. }))
        .collect::<Vec<_>>();
    assert_eq!(
        machines
            .iter()
            .map(|row| row.label.as_str())
            .collect::<Vec<_>>(),
        vec![super::super::local_endpoint_label(), "Build"]
    );
    let local_prefix = format!("{} ·", super::super::local_endpoint_label());
    assert!(rows.iter().all(|row| {
        matches!(row.target, ClientNavigatorTarget::Machine { .. })
            || (!row.label.contains(&local_prefix) && !row.label.contains("Build ·"))
    }));
    assert!(rows.iter().all(|row| match row.target {
        ClientNavigatorTarget::Machine { .. } => row.depth == 0 && row.status.is_none(),
        ClientNavigatorTarget::Workspace { .. } => row.depth == 1 && row.status.is_none(),
        ClientNavigatorTarget::Pane { .. } => row.depth == 2 && row.status.is_some(),
    }));
    assert_eq!(rows.iter().filter(|row| row.current).count(), 1);

    let frame = state.compose(106, 30).expect("federated navigator");
    for (rect, target) in &state.hits.navigator_rows {
        let expected = match target {
            ClientNavigatorTarget::Machine { .. } => " ",
            ClientNavigatorTarget::Workspace { .. } => "   ",
            ClientNavigatorTarget::Pane { .. } => "   └─ ",
        };
        let prefix = frame.cells[rect.y as usize * frame.width as usize + rect.x as usize..]
            .iter()
            .take(expected.chars().count())
            .map(|cell| cell.symbol.as_str())
            .collect::<String>();
        assert_eq!(prefix, expected, "{target:?}");
    }

    let mut local = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    local.set_snapshot(Box::new(snapshot()));
    local.set_pane_surface(surface());
    let frame = local.compose(100, 28).expect("local-only sidebar");
    assert!(local.hits.machines.is_empty());
    assert!(!frame
        .cells
        .chunks(frame.width as usize)
        .map(|row| {
            row.iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
        .contains(" machines"));
    local.open_navigator_overlay();
    let ClientShellOverlay::Navigator(navigator) = local.overlay.as_ref().expect("navigator")
    else {
        panic!("expected navigator");
    };
    let rows =
        render::client_navigator_rows(&local.endpoints, &local.active_endpoint_id, navigator);
    assert!(rows
        .iter()
        .all(|row| !matches!(row.target, ClientNavigatorTarget::Machine { .. })));
    assert!(rows.iter().all(|row| match row.target {
        ClientNavigatorTarget::Workspace { .. } => row.depth == 0,
        ClientNavigatorTarget::Pane { .. } => row.depth == 1,
        ClientNavigatorTarget::Machine { .. } => false,
    }));
}

#[test]
fn navigator_keeps_saved_machine_visible_before_metadata_arrives() {
    let (mut state, endpoint_id) = state_with_remote();
    let endpoint = state
        .endpoints
        .iter_mut()
        .find(|endpoint| endpoint.endpoint_id == endpoint_id)
        .expect("saved remote endpoint");
    endpoint.snapshot = None;
    endpoint.status = ClientEndpointStatus::Connecting;
    state.open_navigator_overlay();
    let ClientShellOverlay::Navigator(navigator) = state.overlay.as_ref().expect("navigator")
    else {
        panic!("expected navigator");
    };

    let rows =
        render::client_navigator_rows(&state.endpoints, &state.active_endpoint_id, navigator);

    assert!(rows.iter().any(|row| {
        matches!(
            &row.target,
            ClientNavigatorTarget::Machine { endpoint_id: target } if target == &endpoint_id
        ) && row.label == "Build"
            && row.stale
    }));
    assert!(!rows.iter().any(|row| match &row.target {
        ClientNavigatorTarget::Machine { .. } => false,
        ClientNavigatorTarget::Workspace {
            endpoint_id: target,
            ..
        }
        | ClientNavigatorTarget::Pane {
            endpoint_id: target,
            ..
        } => target == &endpoint_id,
    }));
}

#[test]
fn navigator_machine_selection_opens_its_remembered_view() {
    let (mut state, endpoint_id) = state_with_remote();
    state.open_navigator_overlay();
    let selected = {
        let ClientShellOverlay::Navigator(navigator) = state.overlay.as_ref().expect("navigator")
        else {
            panic!("expected navigator");
        };
        render::client_navigator_rows(&state.endpoints, &state.active_endpoint_id, navigator)
            .into_iter()
            .find(|row| {
                matches!(
                    &row.target,
                    ClientNavigatorTarget::Machine { endpoint_id: target } if target == &endpoint_id
                )
            })
            .map(|row| row.target)
            .expect("remote machine row")
    };
    if let Some(ClientShellOverlay::Navigator(navigator)) = state.overlay.as_mut() {
        navigator.selected = Some(selected);
    }

    let mut outcome = ClientShellInput::default();
    state.accept_navigator_selection(&mut outcome);

    assert!(matches!(
        outcome.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id: activated,
            target: None,
        }] if activated == &endpoint_id
    ));
    assert!(state.overlay.is_none());
}

#[test]
fn navigator_foreign_pane_selection_activates_its_endpoint() {
    let (mut state, endpoint_id) = state_with_remote();
    state.open_navigator_overlay();
    let selected = {
        let ClientShellOverlay::Navigator(navigator) = state.overlay.as_ref().expect("navigator")
        else {
            panic!("expected navigator");
        };
        render::client_navigator_rows(&state.endpoints, &state.active_endpoint_id, navigator)
            .iter()
            .find(|row| {
                matches!(
                    &row.target,
                    ClientNavigatorTarget::Pane {
                        endpoint_id: target_endpoint,
                        pane_id,
                    } if target_endpoint == &endpoint_id && pane_id == "pane_1"
                )
            })
            .map(|row| row.target.clone())
            .expect("remote pane row")
    };
    if let Some(ClientShellOverlay::Navigator(navigator)) = state.overlay.as_mut() {
        navigator.selected = Some(selected);
    }
    let mut local = snapshot();
    let mut inserted = local.workspaces[0].clone();
    inserted.workspace_id = "ws_2".into();
    inserted.focused = false;
    local.workspaces.push(inserted);
    state.set_snapshot(Box::new(local));

    let mut outcome = ClientShellInput::default();
    state.accept_navigator_selection(&mut outcome);

    assert!(matches!(
        outcome.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id: activated,
            target: Some(ClientEndpointFocusTarget::Pane(pane_id)),
        }] if activated == &endpoint_id && pane_id == "pane_1"
    ));
    assert!(state.overlay.is_none());
}

#[test]
fn mobile_foreign_agent_and_workspace_targets_activate_their_endpoint() {
    use crate::api::schema::AgentStatus;

    let (mut state, endpoint_id) = state_with_remote();
    state
        .endpoints
        .iter_mut()
        .find(|endpoint| endpoint.endpoint_id == endpoint_id)
        .expect("remote endpoint")
        .snapshot
        .as_mut()
        .expect("remote snapshot")
        .agents = vec![agent("remote agent", AgentStatus::Working, 2)];
    state.mode = ClientShellMode::Navigate;
    state.compose(44, 30).expect("mobile switcher");
    let remote_agent = state
        .hits
        .mobile_targets
        .iter()
        .find_map(|(rect, target)| {
            matches!(
                target,
                ClientMobileTarget::Agent {
                    endpoint_id: target_endpoint,
                    pane_id,
                } if target_endpoint == &endpoint_id && pane_id == "pane_1"
            )
            .then_some(*rect)
        })
        .expect("remote agent target");
    let click = |rect: Rect| {
        RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x,
            row: rect.y,
            modifiers: KeyModifiers::empty(),
        })
    };
    let outcome = state.handle_raw_events(vec![click(remote_agent)]);
    assert!(matches!(
        outcome.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id: activated,
            target: Some(ClientEndpointFocusTarget::Pane(pane_id)),
        }] if activated == &endpoint_id && pane_id == "pane_1"
    ));

    state.mode = ClientShellMode::Navigate;
    state.compose(44, 30).expect("mobile switcher");
    let remote_workspace = state
        .hits
        .mobile_targets
        .iter()
        .find_map(|(rect, target)| {
            matches!(
                target,
                ClientMobileTarget::Workspace {
                    endpoint_id: target_endpoint,
                    workspace_id,
                } if target_endpoint == &endpoint_id && workspace_id == "ws_1"
            )
            .then_some(*rect)
        })
        .expect("remote workspace target");
    let outcome = state.handle_raw_events(vec![click(remote_workspace)]);
    assert!(matches!(
        outcome.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id: activated,
            target: Some(ClientEndpointFocusTarget::Workspace(workspace_id)),
        }] if activated == &endpoint_id && workspace_id == "ws_1"
    ));
}

#[test]
fn cached_offline_navigator_and_mobile_targets_are_dimmed_and_disabled() {
    use crate::api::schema::AgentStatus;

    let (mut state, endpoint_id) = state_with_remote();
    state
        .endpoints
        .iter_mut()
        .find(|endpoint| endpoint.endpoint_id == endpoint_id)
        .expect("remote endpoint")
        .snapshot
        .as_mut()
        .expect("remote snapshot")
        .agents = vec![agent("remote agent", AgentStatus::Blocked, 2)];
    state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Reconnecting);

    state.open_navigator_overlay();
    let selected = {
        let ClientShellOverlay::Navigator(navigator) = state.overlay.as_ref().expect("navigator")
        else {
            panic!("expected navigator");
        };
        let rows =
            render::client_navigator_rows(&state.endpoints, &state.active_endpoint_id, navigator);
        let machine = rows
            .iter()
            .find(|row| {
                matches!(
                    &row.target,
                    ClientNavigatorTarget::Machine { endpoint_id: target } if target == &endpoint_id
                )
            })
            .expect("cached remote machine row");
        assert!(machine.stale);
        let row = rows
            .iter()
            .find(|row| {
                matches!(
                    &row.target,
                    ClientNavigatorTarget::Pane {
                        endpoint_id: target_endpoint,
                        pane_id,
                    } if target_endpoint == &endpoint_id && pane_id == "pane_1"
                )
            })
            .expect("cached remote pane row");
        assert!(row.stale);
        assert!(!row.meta.contains("reconnecting"));
        row.target.clone()
    };
    if let Some(ClientShellOverlay::Navigator(navigator)) = state.overlay.as_mut() {
        navigator.selected = Some(selected);
    }
    let mut navigator_outcome = ClientShellInput::default();
    state.accept_navigator_selection(&mut navigator_outcome);
    assert!(navigator_outcome.actions.is_empty());
    assert!(matches!(
        state.overlay,
        Some(ClientShellOverlay::Navigator(_))
    ));

    state.overlay = None;
    state.mode = ClientShellMode::Navigate;
    let frame = state.compose(44, 30).expect("offline mobile switcher");
    let mobile_target = state
        .hits
        .mobile_targets
        .iter()
        .find_map(|(rect, target)| {
            matches!(
                target,
                ClientMobileTarget::Workspace {
                    endpoint_id: target_endpoint,
                    workspace_id,
                } if target_endpoint == &endpoint_id && workspace_id == "ws_1"
            )
            .then_some(*rect)
        })
        .expect("cached remote workspace target");
    let buffer = frame.to_ratatui_buffer().expect("mobile frame buffer");
    assert_eq!(
        buffer[(mobile_target.x, mobile_target.y)].fg,
        state.config.palette.overlay0
    );
    let outcome = state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: mobile_target.x,
        row: mobile_target.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(outcome.actions.is_empty());
    assert_eq!(state.mode, ClientShellMode::Navigate);
    assert_eq!(state.active_endpoint_id, ClientEndpointId::Local);
}

#[test]
fn focus_agent_index_uses_online_aggregate_rows() {
    use crate::api::schema::AgentStatus;

    let (mut state, endpoint_id) = state_with_remote();
    state
        .endpoints
        .iter_mut()
        .find(|endpoint| endpoint.endpoint_id == endpoint_id)
        .expect("remote endpoint")
        .snapshot
        .as_mut()
        .expect("remote snapshot")
        .agents = vec![agent("remote agent", AgentStatus::Working, 2)];
    let focus_agent =
        |index| crate::input::KeybindMatch::Action(crate::input::KeybindAction::FocusAgent(index));

    assert!(state.indexed_navigation_target_exists(&focus_agent(0)));
    assert!(!state.indexed_navigation_target_exists(&focus_agent(1)));

    state.set_endpoint_status(&endpoint_id, ClientEndpointStatus::Reconnecting);
    assert!(!state.indexed_navigation_target_exists(&focus_agent(0)));
}

#[test]
fn workspace_drag_rejects_foreign_endpoint_slots() {
    let (mut state, endpoint_id) = state_with_remote();
    state.compose(100, 28).expect("aggregate sidebar");
    let local = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id.is_local())
        .expect("local workspace")
        .rect;
    let remote = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id == endpoint_id)
        .expect("remote workspace")
        .rect;
    let mouse = |kind, rect: Rect| {
        RawInputEvent::Mouse(MouseEvent {
            kind,
            column: rect.x.saturating_add(1),
            row: rect.y,
            modifiers: KeyModifiers::empty(),
        })
    };

    state.handle_raw_events(vec![mouse(MouseEventKind::Down(MouseButton::Left), local)]);
    state.handle_raw_events(vec![mouse(MouseEventKind::Drag(MouseButton::Left), remote)]);

    assert!(state.chrome_drag.is_none());
}

#[test]
fn collapsed_aggregate_workspace_status_uses_its_status_color() {
    use crate::api::schema::AgentStatus;

    let (mut state, endpoint_id) = state_with_remote();
    state
        .endpoints
        .iter_mut()
        .find(|endpoint| endpoint.endpoint_id == endpoint_id)
        .expect("remote endpoint")
        .snapshot
        .as_mut()
        .expect("remote snapshot")
        .workspaces[0]
        .agent_status = AgentStatus::Blocked;
    state.sidebar_collapsed = true;

    let frame = state.compose(100, 28).expect("collapsed aggregate sidebar");
    let workspace = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id == endpoint_id)
        .expect("remote workspace")
        .rect;
    let buffer = frame.to_ratatui_buffer().expect("frame buffer");
    assert_eq!(
        buffer[(workspace.x.saturating_add(2), workspace.y)].fg,
        state.config.palette.red
    );
}

#[test]
fn navigator_workspace_arrows_cross_machine_headings_without_activating_them() {
    let (mut state, endpoint_id) = state_with_remote();
    state.open_navigator_overlay();
    for (key, expected_endpoint) in [
        (KeyCode::Right, endpoint_id),
        (KeyCode::Left, ClientEndpointId::Local),
    ] {
        let outcome = state.handle_raw_events(vec![RawInputEvent::Key(
            crate::input::TerminalKey::new(key, KeyModifiers::empty()),
        )]);
        assert!(outcome.actions.is_empty());
        let Some(ClientShellOverlay::Navigator(navigator)) = &state.overlay else {
            panic!("navigator");
        };
        assert_eq!(
            navigator.selected,
            Some(ClientNavigatorTarget::Pane {
                endpoint_id: expected_endpoint,
                pane_id: "pane_1".into(),
            })
        );
    }
}

#[test]
fn navigator_foreign_workspace_heading_keeps_the_workspace_target() {
    let (mut state, endpoint_id) = state_with_remote();
    state.open_navigator_overlay();
    let selected = {
        let ClientShellOverlay::Navigator(navigator) = state.overlay.as_ref().expect("navigator")
        else {
            panic!("expected navigator");
        };
        render::client_navigator_rows(&state.endpoints, &state.active_endpoint_id, navigator)
            .iter()
            .find(|row| {
                matches!(
                    &row.target,
                    ClientNavigatorTarget::Workspace {
                        endpoint_id: target_endpoint,
                        workspace_id,
                    } if target_endpoint == &endpoint_id && workspace_id == "ws_1"
                )
            })
            .map(|row| row.target.clone())
            .expect("remote workspace heading")
    };
    if let Some(ClientShellOverlay::Navigator(navigator)) = state.overlay.as_mut() {
        navigator.selected = Some(selected);
    }

    let mut outcome = ClientShellInput::default();
    state.accept_navigator_selection(&mut outcome);

    assert!(matches!(
        outcome.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id: activated,
            target: Some(ClientEndpointFocusTarget::Workspace(workspace_id)),
        }] if activated == &endpoint_id && workspace_id == "ws_1"
    ));
}

#[test]
fn machine_sidebar_button_connects_disabled_and_disconnects_online_remote() {
    let (mut state, id) = state_with_remote();
    state.set_endpoint_status(&id, ClientEndpointStatus::Disabled);
    state.collapsed_endpoints.insert(id.clone());

    let frame = state.compose(120, 40).expect("composed disabled remote");
    let text = frame
        .frame
        .cells
        .chunks(usize::from(frame.frame.width))
        .map(|row| row.iter().map(|c| c.symbol.as_str()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("[connect]"),
        "expected [connect] button in sidebar"
    );

    assert!(click_machine(&mut state, &id, true));
    assert_eq!(
        state.take_machine_connection_toggles(),
        vec![(id.clone(), true)]
    );
    assert!(state.take_machine_retries().is_empty());
    assert!(!state.collapsed_endpoints.contains(&id));
    assert_eq!(
        state.endpoint_status(&id),
        Some(ClientEndpointStatus::Connecting)
    );

    state.set_endpoint_status(&id, ClientEndpointStatus::Online);
    let online_frame = state.compose(120, 40).expect("composed online remote");
    let online_text = online_frame
        .frame
        .cells
        .chunks(usize::from(online_frame.frame.width))
        .map(|row| row.iter().map(|c| c.symbol.as_str()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        online_text.contains("[disconnect] ●"),
        "expected [disconnect] button on online remote"
    );
    let badge = state
        .hits
        .machines
        .iter()
        .find(|hit| hit.endpoint_id == id)
        .expect("online machine hit")
        .status_badge;
    let w = usize::from(online_frame.frame.width);
    let disconnect_cell =
        &online_frame.frame.cells[usize::from(badge.y) * w + usize::from(badge.x)];
    let dot_cell = &online_frame.frame.cells
        [usize::from(badge.y) * w + usize::from(badge.right().saturating_sub(1))];
    assert_eq!(
        disconnect_cell.fg,
        crate::protocol::color_to_u32(state.config.palette.subtext0)
    );
    assert_eq!(
        dot_cell.fg,
        crate::protocol::color_to_u32(state.config.palette.green)
    );

    assert!(click_machine(&mut state, &id, true));
    assert_eq!(
        state.take_machine_connection_toggles(),
        vec![(id.clone(), false)]
    );
    assert!(state.take_machine_retries().is_empty());
}

#[test]
fn tab_bar_colors_tab_title_heading_for_local_and_remote_sessions() {
    let mut config = Config::default();
    config.ui.show_agent_status_on_tabs = true;
    config.ui.show_terminal_title_on_tabs = true;
    config.ui.show_endpoint_indicator_on_tabs = true;
    config.ui.show_tab_numbers_on_tabs = true;
    config.ui.tab_padding = 0;
    config.ui.new_tab_button = false;

    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let mut snap = snapshot();
    snap.tabs = vec![
        ClientShellTab {
            tab_id: "tab_1".into(),
            workspace_id: "ws_1".into(),
            number: 1,
            label: "local".into(),
            custom_label: true,
            focused: true,
            zoomed: false,
            agent_status: AgentStatus::Idle,
        },
        ClientShellTab {
            tab_id: "tab_2".into(),
            workspace_id: "ws_1".into(),
            number: 2,
            label: "second".into(),
            custom_label: true,
            focused: false,
            zoomed: false,
            agent_status: AgentStatus::Working,
        },
    ];
    state.set_snapshot(Box::new(snap.clone()));
    state.set_pane_surface(surface());

    let local_frame = state.compose(100, 28).expect("local frame");
    let w = usize::from(local_frame.frame.width);
    let tab1 = state.hits.tabs[0].rect;
    let tab2 = state.hits.tabs[1].rect;
    let active_bg = crate::protocol::color_to_u32(state.config.palette.panel_bg);
    let local_text = crate::protocol::color_to_u32(state.config.palette.text);
    let active_sub = crate::protocol::color_to_u32(state.config.palette.overlay1);
    let inactive_sub = crate::protocol::color_to_u32(state.config.palette.overlay0);
    let remote_yellow = crate::protocol::color_to_u32(state.config.palette.yellow);
    let inactive_bg = crate::protocol::color_to_u32(state.config.palette.surface0);

    let tab1_icon = &local_frame.frame.cells[usize::from(tab1.y) * w + usize::from(tab1.x)];
    assert_eq!(tab1_icon.symbol, "○");
    assert_eq!(tab1_icon.bg, active_bg);
    assert_eq!(tab1_icon.fg, local_text);
    let tab1_num = &local_frame.frame.cells[usize::from(tab1.y) * w + usize::from(tab1.x + 2)];
    assert_eq!(tab1_num.symbol, "1");
    assert_eq!(tab1_num.fg, local_text);
    assert_eq!(tab1_num.bg, active_bg);
    let tab1_name = &local_frame.frame.cells[usize::from(tab1.y) * w + usize::from(tab1.x + 4)];
    assert_eq!(tab1_name.symbol, "l");
    assert_eq!(tab1_name.fg, local_text);
    assert_eq!(tab1_name.bg, active_bg);
    let tab1_sub = &local_frame.frame.cells[usize::from(tab1.y + 1) * w + usize::from(tab1.x)];
    assert_eq!(tab1_sub.bg, active_bg);
    assert_eq!(tab1_sub.fg, active_sub);

    let tab2_icon = &local_frame.frame.cells[usize::from(tab2.y) * w + usize::from(tab2.x)];
    assert_eq!(tab2_icon.symbol, "●");
    assert_eq!(
        tab2_icon.fg,
        crate::protocol::color_to_u32(state.config.palette.yellow)
    );
    assert_eq!(tab2_icon.bg, inactive_bg);
    let tab2_num = &local_frame.frame.cells[usize::from(tab2.y) * w + usize::from(tab2.x + 2)];
    assert_eq!(tab2_num.symbol, "2");
    assert_eq!(tab2_num.fg, local_text);
    let tab2_name = &local_frame.frame.cells[usize::from(tab2.y) * w + usize::from(tab2.x + 4)];
    assert_eq!(tab2_name.symbol, "s");
    assert_eq!(tab2_name.fg, local_text);
    assert_eq!(tab2_name.bg, inactive_bg);
    let tab2_sub = &local_frame.frame.cells[usize::from(tab2.y + 1) * w + usize::from(tab2.x)];
    assert_eq!(tab2_sub.bg, inactive_bg);
    assert_eq!(tab2_sub.fg, inactive_sub);

    state.set_remote_client(true);
    let remote_client_frame = state.compose(100, 28).expect("remote client frame");
    let r1_icon = &remote_client_frame.frame.cells[usize::from(tab1.y) * w + usize::from(tab1.x)];
    assert_eq!(r1_icon.bg, active_bg);
    assert_eq!(r1_icon.fg, local_text);
    let r1_num =
        &remote_client_frame.frame.cells[usize::from(tab1.y) * w + usize::from(tab1.x + 2)];
    assert_eq!(r1_num.symbol, "1");
    assert_eq!(r1_num.fg, local_text);
    assert_eq!(r1_num.bg, active_bg);
    let r1_name =
        &remote_client_frame.frame.cells[usize::from(tab1.y) * w + usize::from(tab1.x + 4)];
    assert_eq!(r1_name.symbol, "l");
    assert_eq!(r1_name.fg, remote_yellow);
    assert_eq!(r1_name.bg, active_bg);
    let r1_sub =
        &remote_client_frame.frame.cells[usize::from(tab1.y + 1) * w + usize::from(tab1.x)];
    assert_eq!(r1_sub.bg, active_bg);
    assert_eq!(r1_sub.fg, active_sub);

    let r2_num =
        &remote_client_frame.frame.cells[usize::from(tab2.y) * w + usize::from(tab2.x + 2)];
    assert_eq!(r2_num.symbol, "2");
    assert_eq!(r2_num.fg, local_text);
    let r2_name =
        &remote_client_frame.frame.cells[usize::from(tab2.y) * w + usize::from(tab2.x + 4)];
    assert_eq!(r2_name.symbol, "s");
    assert_eq!(r2_name.fg, remote_yellow);
    assert_eq!(r2_name.bg, inactive_bg);

    state.set_remote_client(false);
    let profile = remote_profile();
    let remote_id = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&remote_id, ClientEndpointStatus::Online);
    state.set_endpoint_snapshot_for_generation(&remote_id, 2, Box::new(snap));
    assert!(state.activate_endpoint_projection(&remote_id));
    state.set_pane_surface(surface());
    let federated_remote_frame = state.compose(100, 28).expect("federated remote frame");
    let rtab1 = state.hits.tabs[0].rect;
    let rtab2 = state.hits.tabs[1].rect;
    let fr1_num =
        &federated_remote_frame.frame.cells[usize::from(rtab1.y) * w + usize::from(rtab1.x + 2)];
    assert_eq!(fr1_num.bg, active_bg);
    assert_eq!(fr1_num.fg, local_text);
    let fr1_name =
        &federated_remote_frame.frame.cells[usize::from(rtab1.y) * w + usize::from(rtab1.x + 4)];
    assert_eq!(fr1_name.bg, active_bg);
    assert_eq!(fr1_name.fg, remote_yellow);
    let fr2_num =
        &federated_remote_frame.frame.cells[usize::from(rtab2.y) * w + usize::from(rtab2.x + 2)];
    assert_eq!(fr2_num.fg, local_text);
    let fr2_name =
        &federated_remote_frame.frame.cells[usize::from(rtab2.y) * w + usize::from(rtab2.x + 4)];
    assert_eq!(fr2_name.fg, remote_yellow);
    assert_eq!(fr2_name.bg, inactive_bg);
}

#[test]
fn all_tabs_sidebar_toggle_switches_between_current_and_all_machines() {
    let mut config = Config::default();
    config.ui.show_agent_status_on_tabs = true;
    config.ui.show_terminal_title_on_tabs = true;
    config.ui.show_endpoint_indicator_on_tabs = true;
    config.ui.tab_padding = 0;
    config.ui.new_tab_button = false;

    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    let mut local_snap = snapshot();
    local_snap.workspaces.push(ClientShellWorkspace {
        workspace_id: "ws_2".into(),
        active_tab_id: "tab_local_ws2".into(),
        new_workspace_cwd: "/tmp/local2".into(),
        number: 2,
        label: "local-2".into(),
        custom_label: false,
        focused: false,
        branch: None,
        git_ahead_behind: None,
        tokens: Vec::new(),
        worktree: None,
        agent_status: AgentStatus::Idle,
    });
    local_snap.tabs = vec![
        ClientShellTab {
            tab_id: "tab_1".into(),
            workspace_id: "ws_1".into(),
            number: 1,
            label: "loc1".into(),
            custom_label: false,
            focused: true,
            zoomed: false,
            agent_status: AgentStatus::Idle,
        },
        ClientShellTab {
            tab_id: "tab_1b".into(),
            workspace_id: "ws_1".into(),
            number: 2,
            label: "loc1b".into(),
            custom_label: false,
            focused: false,
            zoomed: false,
            agent_status: AgentStatus::Idle,
        },
        ClientShellTab {
            tab_id: "tab_local_ws2".into(),
            workspace_id: "ws_2".into(),
            number: 1,
            label: "loc2".into(),
            custom_label: false,
            focused: false,
            zoomed: false,
            agent_status: AgentStatus::Idle,
        },
    ];
    local_snap.agents = vec![ClientShellAgent {
        pane_id: "pane_1".into(),
        workspace_id: "ws_1".into(),
        tab_id: "tab_1".into(),
        focused: true,
        agent: Some("claude".into()),
        display_agent: Some("claude".into()),
        name: None,
        title: None,
        terminal_title: Some("local-title".into()),
        terminal_title_stripped: Some("local-title".into()),
        agent_status: AgentStatus::Idle,
        state_change_seq: 1,
        state_labels: Vec::new(),
        tokens: Vec::new(),
    }];

    let mut remote_snap = snapshot();
    remote_snap.boot_id = "remote-boot".into();
    remote_snap.focused_tab_id = Some("tab_1".into());
    remote_snap.tabs = vec![
        ClientShellTab {
            tab_id: "tab_1".into(),
            workspace_id: "ws_1".into(),
            number: 1,
            label: "rem1".into(),
            custom_label: false,
            focused: true,
            zoomed: false,
            agent_status: AgentStatus::Working,
        },
        ClientShellTab {
            tab_id: "tab_2".into(),
            workspace_id: "ws_1".into(),
            number: 2,
            label: "rem2".into(),
            custom_label: false,
            focused: false,
            zoomed: false,
            agent_status: AgentStatus::Idle,
        },
    ];
    remote_snap.agents = vec![ClientShellAgent {
        pane_id: "pane_r1".into(),
        workspace_id: "ws_1".into(),
        tab_id: "tab_1".into(),
        focused: true,
        agent: Some("codex".into()),
        display_agent: Some("codex".into()),
        name: None,
        title: None,
        terminal_title: Some("remote-title".into()),
        terminal_title_stripped: Some("remote-title".into()),
        agent_status: AgentStatus::Working,
        state_change_seq: 1,
        state_labels: Vec::new(),
        tokens: Vec::new(),
    }];

    let profile = remote_profile();
    let remote_id = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_snapshot(&ClientEndpointId::Local, Box::new(local_snap));
    state.set_endpoint_status(&remote_id, ClientEndpointStatus::Online);
    state.cache_endpoint_snapshot(&remote_id, Box::new(remote_snap));
    state.set_pane_surface(surface());

    let off_frame = state.compose(120, 28).expect("default off frame");
    let off_row0: String = off_frame
        .frame
        .cells
        .iter()
        .take(usize::from(off_frame.frame.width))
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(off_row0.contains("[all tabs]"), "row0: {off_row0}");
    assert_eq!(state.hits.tabs.len(), 2);
    assert!(state.hits.tabs.iter().all(|hit| hit.endpoint_id.is_local()));
    let toggle = state.hits.tab_bar_scope_toggle;
    assert_eq!(toggle.width, 10);
    assert_eq!(
        off_frame.frame.cells[usize::from(toggle.x)].bg,
        crate::protocol::color_to_u32(state.config.palette.surface0)
    );

    let hover_on =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Moved,
            column: toggle.x,
            row: toggle.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(hover_on.repaint);
    assert!(state.tab_bar_scope_toggle_hovered);
    let hover_repeat =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Moved,
            column: toggle.x + 1,
            row: toggle.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(!hover_repeat.repaint);

    let clicked =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: toggle.x,
            row: toggle.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(clicked.repaint);
    assert!(state.tab_bar_all_machines);

    let on_frame = state.compose(140, 28).expect("all tabs on frame");
    let w = usize::from(on_frame.frame.width);
    assert_eq!(
        on_frame.frame.cells[usize::from(toggle.x)].bg,
        crate::protocol::color_to_u32(state.config.palette.accent)
    );
    assert_eq!(state.hits.tabs.len(), 5);
    assert_eq!(
        state
            .hits
            .tabs
            .iter()
            .map(|hit| (&hit.endpoint_id, hit.tab_id.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (&ClientEndpointId::Local, "tab_1"),
            (&ClientEndpointId::Local, "tab_1b"),
            (&ClientEndpointId::Local, "tab_local_ws2"),
            (&remote_id, "tab_1"),
            (&remote_id, "tab_2"),
        ]
    );

    let active_bg = crate::protocol::color_to_u32(state.config.palette.panel_bg);
    let local_heading = crate::protocol::color_to_u32(state.config.palette.text);
    let remote_heading = crate::protocol::color_to_u32(state.config.palette.yellow);
    let inactive_bg = crate::protocol::color_to_u32(state.config.palette.surface0);
    for (idx, hit) in state.hits.tabs.iter().enumerate() {
        let first = &on_frame.frame.cells[usize::from(hit.rect.y) * w + usize::from(hit.rect.x)];
        assert_eq!(first.bg, if idx == 0 { active_bg } else { inactive_bg });
        let slot_cell =
            &on_frame.frame.cells[usize::from(hit.rect.y) * w + usize::from(hit.rect.x + 2)];
        assert_eq!(slot_cell.fg, local_heading);
        let heading =
            &on_frame.frame.cells[usize::from(hit.rect.y) * w + usize::from(hit.rect.x + 4)];
        assert_eq!(
            heading.fg,
            if hit.endpoint_id.is_local() {
                local_heading
            } else {
                remote_heading
            }
        );
    }
    let row1: String = on_frame.frame.cells[w..w * 2]
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(row1.contains("local-title"), "row1: {row1}");
    assert!(row1.contains("remote-title"), "row1: {row1}");

    let remote_hit = state.hits.tabs[3].rect;
    let right_click =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Right),
            column: remote_hit.x + 1,
            row: remote_hit.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(state.overlay.is_none());
    assert!(right_click.actions.is_empty());

    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: remote_hit.x + 1,
        row: remote_hit.y,
        modifiers: KeyModifiers::empty(),
    })]);
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: remote_hit.x + 3,
        row: remote_hit.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(state.chrome_drag.is_none());
    let click_remote =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: remote_hit.x + 1,
            row: remote_hit.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(matches!(
        click_remote.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id,
            target: Some(ClientEndpointFocusTarget::Tab(tab_id)),
        }] if endpoint_id == &remote_id && tab_id == "tab_1"
    ));

    let local_first = state.hits.tabs[0].rect;
    let local_second = state.hits.tabs[1].rect;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: local_first.x + 1,
        row: local_first.y,
        modifiers: KeyModifiers::empty(),
    })]);
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: local_second.right().saturating_sub(1),
        row: local_second.y,
        modifiers: KeyModifiers::empty(),
    })]);
    assert!(matches!(
        state.chrome_drag,
        Some(ClientChromeDrag::Tab {
            ref tab_id,
            insert_index: Some(2),
            ..
        }) if tab_id == "tab_1"
    ));
    let drop_local =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: local_second.right().saturating_sub(1),
            row: local_second.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(matches!(
        drop_local.actions.as_slice(),
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(
                &request.method,
                crate::api::schema::Method::TabMove(params)
                    if params.tab_id == "tab_1" && params.insert_index == 2
            )
    ));

    let mut switch_outcome = ClientShellInput::default();
    state.record_binding(
        crate::input::KeybindMatch::Action(crate::input::KeybindAction::SwitchTab(3)),
        &mut switch_outcome,
    );
    assert!(matches!(
        switch_outcome.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id,
            target: Some(ClientEndpointFocusTarget::Tab(tab_id)),
        }] if endpoint_id == &remote_id && tab_id == "tab_1"
    ));

    let mut prev_outcome = ClientShellInput::default();
    state.record_binding(
        crate::input::KeybindMatch::Action(crate::input::KeybindAction::PreviousTab),
        &mut prev_outcome,
    );
    assert!(matches!(
        prev_outcome.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id,
            target: Some(ClientEndpointFocusTarget::Tab(tab_id)),
        }] if endpoint_id == &remote_id && tab_id == "tab_2"
    ));

    state.set_endpoint_status(&remote_id, ClientEndpointStatus::Reconnecting);
    let stale_frame = state.compose(140, 28).expect("stale remote frame");
    assert_eq!(state.hits.tabs.len(), 5);
    let stale_hit = state.hits.tabs[3].rect;
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: stale_hit.x + 1,
        row: stale_hit.y,
        modifiers: KeyModifiers::empty(),
    })]);
    let stale_click =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: stale_hit.x + 1,
            row: stale_hit.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(stale_click.actions.is_empty());
    assert_eq!(state.take_machine_retries(), vec![remote_id.clone()]);
    drop(stale_frame);

    state.set_endpoint_status(&remote_id, ClientEndpointStatus::Disabled);
    state.compose(140, 28).expect("disabled remote frame");
    assert_eq!(state.hits.tabs.len(), 3);

    state.sidebar_width = 18;
    let narrow_frame = state.compose(120, 28).expect("narrow sidebar frame");
    let narrow_row0: String = narrow_frame
        .frame
        .cells
        .iter()
        .take(18)
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(narrow_row0.contains(" machines"), "narrow: {narrow_row0}");
    assert!(narrow_row0.contains("[all]"), "narrow: {narrow_row0}");
    assert_eq!(state.hits.tab_bar_scope_toggle.width, 5);
}

#[test]
fn all_tabs_toggle_persists_and_resizes_when_single_tab_bar_visibility_changes() {
    let prefs_path =
        std::env::temp_dir().join(format!("herdr-all-tabs-prefs-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&prefs_path);

    let mut config = Config::default();
    config.ui.hide_tab_bar_when_single_tab = true;
    let shell_config =
        ClientShellConfig::from_config(&config).with_preferences_path(prefs_path.clone());
    let mut state = ClientShellState::new(shell_config);

    let profile = remote_profile();
    let remote_id = ClientEndpointId::Ssh(profile.id.clone());
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_snapshot(&ClientEndpointId::Local, Box::new(snapshot()));
    let mut remote_snap = snapshot();
    remote_snap.boot_id = "remote-boot".into();
    state.set_endpoint_status(&remote_id, ClientEndpointStatus::Online);
    state.cache_endpoint_snapshot(&remote_id, Box::new(remote_snap));
    state.set_pane_surface(surface());

    assert_eq!(state.layout(120, 28).tab_bar.height, 0);
    state.compose(120, 28).expect("hidden single tab bar");
    assert!(state.hits.tabs.is_empty());
    let toggle = state.hits.tab_bar_scope_toggle;
    assert!(toggle.width > 0);

    let enable =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: toggle.x,
            row: toggle.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(enable.repaint);
    assert!(enable.resize);
    assert!(state.tab_bar_all_machines);
    assert_eq!(state.layout(120, 28).tab_bar.height, 1);

    let restored = ClientShellState::new(
        ClientShellConfig::from_config(&config).with_preferences_path(prefs_path.clone()),
    );
    assert!(restored.tab_bar_all_machines);

    state.set_pane_surface(surface());
    state.compose(120, 28).expect("visible all tabs bar");
    assert_eq!(state.hits.tabs.len(), 2);
    let disable =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: state.hits.tab_bar_scope_toggle.x,
            row: state.hits.tab_bar_scope_toggle.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(disable.repaint);
    assert!(disable.resize);
    assert!(!state.tab_bar_all_machines);
    assert_eq!(state.layout(120, 28).tab_bar.height, 0);

    let restored_off = ClientShellState::new(
        ClientShellConfig::from_config(&config).with_preferences_path(prefs_path.clone()),
    );
    assert!(!restored_off.tab_bar_all_machines);
    let _ = std::fs::remove_file(&prefs_path);
}

#[test]
fn all_tabs_numbers_tabs_uniquely_and_aligns_backtick_switch_tab_with_stale_endpoints() {
    let mut config = Config::default();
    config.keys.prefix = crate::config::BindingConfig::one("backtick");
    config.ui.show_agent_status_on_tabs = true;
    config.ui.show_endpoint_indicator_on_tabs = true;
    config.ui.show_tab_numbers_on_tabs = true;
    config.ui.tab_padding = 0;
    config.ui.new_tab_button = false;

    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));

    let mut local_snap = snapshot();
    local_snap.workspaces.push(ClientShellWorkspace {
        workspace_id: "ws_2".into(),
        active_tab_id: "tab_local_ws2".into(),
        new_workspace_cwd: "/tmp/local2".into(),
        number: 2,
        label: "local-2".into(),
        custom_label: false,
        focused: false,
        branch: None,
        git_ahead_behind: None,
        tokens: Vec::new(),
        worktree: None,
        agent_status: AgentStatus::Idle,
    });
    local_snap.tabs = vec![
        ClientShellTab {
            tab_id: "tab_1".into(),
            workspace_id: "ws_1".into(),
            number: 1,
            label: "1 dotfiles".into(),
            custom_label: true,
            focused: true,
            zoomed: false,
            agent_status: AgentStatus::Idle,
        },
        ClientShellTab {
            tab_id: "tab_2".into(),
            workspace_id: "ws_1".into(),
            number: 2,
            label: "w".into(),
            custom_label: true,
            focused: false,
            zoomed: false,
            agent_status: AgentStatus::Idle,
        },
        ClientShellTab {
            tab_id: "tab_local_ws2".into(),
            workspace_id: "ws_2".into(),
            number: 1,
            label: "1".into(),
            custom_label: false,
            focused: false,
            zoomed: false,
            agent_status: AgentStatus::Idle,
        },
    ];

    let mut stale_snap = snapshot();
    stale_snap.boot_id = "stale-boot".into();
    stale_snap.tabs = vec![ClientShellTab {
        tab_id: "tab_stale".into(),
        workspace_id: "ws_1".into(),
        number: 1,
        label: "1 box".into(),
        custom_label: true,
        focused: true,
        zoomed: false,
        agent_status: AgentStatus::Idle,
    }];

    let mut remote_snap = snapshot();
    remote_snap.boot_id = "remote-boot".into();
    remote_snap.focused_tab_id = Some("tab_1".into());
    remote_snap.tabs = vec![
        ClientShellTab {
            tab_id: "tab_1".into(),
            workspace_id: "ws_1".into(),
            number: 1,
            label: "1 quant-swing".into(),
            custom_label: true,
            focused: true,
            zoomed: false,
            agent_status: AgentStatus::Working,
        },
        ClientShellTab {
            tab_id: "tab_2".into(),
            workspace_id: "ws_1".into(),
            number: 2,
            label: "herdr".into(),
            custom_label: true,
            focused: false,
            zoomed: false,
            agent_status: AgentStatus::Idle,
        },
        ClientShellTab {
            tab_id: "tab_3".into(),
            workspace_id: "ws_1".into(),
            number: 3,
            label: "2026 notes".into(),
            custom_label: true,
            focused: false,
            zoomed: false,
            agent_status: AgentStatus::Idle,
        },
    ];

    let stale_profile = SavedSshEndpoint {
        id: ProfileId::parse("fedcba9876543210fedcba9876543210").unwrap(),
        label: "box".into(),
        target: "dev@box.example".into(),
        session: "default".into(),
        enabled: true,
    };
    let remote_profile = remote_profile();
    let stale_id = ClientEndpointId::Ssh(stale_profile.id.clone());
    let remote_id = ClientEndpointId::Ssh(remote_profile.id.clone());

    state.set_endpoint_catalog(&[stale_profile, remote_profile]);
    state.set_endpoint_snapshot(&ClientEndpointId::Local, Box::new(local_snap));
    state.set_endpoint_status(&stale_id, ClientEndpointStatus::Reconnecting);
    state.cache_endpoint_snapshot(&stale_id, Box::new(stale_snap));
    state.set_endpoint_status(&remote_id, ClientEndpointStatus::Online);
    state.cache_endpoint_snapshot(&remote_id, Box::new(remote_snap));
    state.set_pane_surface(surface());

    let off_frame = state
        .compose(160, 28)
        .expect("single-workspace numbered frame");
    let off_row0: String = off_frame
        .frame
        .cells
        .iter()
        .take(usize::from(off_frame.frame.width))
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(off_row0.contains("1 dotfiles"), "off_row0: {off_row0}");
    assert!(off_row0.contains("2 w"), "off_row0: {off_row0}");
    assert!(!off_row0.contains("1 1 dotfiles"), "off_row0: {off_row0}");
    assert!(
        !state.indexed_navigation_target_exists(&crate::input::KeybindMatch::Action(
            crate::input::KeybindAction::SwitchTab(2),
        ))
    );

    state.tab_bar_all_machines = true;
    let on_frame = state.compose(200, 28).expect("all-tabs numbered frame");
    let on_row0: String = on_frame
        .frame
        .cells
        .iter()
        .take(usize::from(on_frame.frame.width))
        .map(|cell| cell.symbol.as_str())
        .collect();
    for expected in [
        "1 dotfiles",
        "2 w",
        "○ 3",
        "4 box",
        "5 quant-swing",
        "6 herdr",
        "7 2026 notes",
    ] {
        assert!(
            on_row0.contains(expected),
            "expected {expected:?} in on_row0: {on_row0}"
        );
    }
    assert!(!on_row0.contains("1 quant-swing"), "on_row0: {on_row0}");
    assert!(!on_row0.contains("5 1 quant-swing"), "on_row0: {on_row0}");
    assert!(!on_row0.contains("1 box"), "on_row0: {on_row0}");

    assert!(
        state.indexed_navigation_target_exists(&crate::input::KeybindMatch::Action(
            crate::input::KeybindAction::SwitchTab(6),
        ))
    );
    assert!(
        !state.indexed_navigation_target_exists(&crate::input::KeybindMatch::Action(
            crate::input::KeybindAction::SwitchTab(7),
        ))
    );

    let press_backtick_digit = |state: &mut ClientShellState, digit: char| {
        state.handle_raw_events(vec![
            RawInputEvent::Key(
                crossterm::event::KeyEvent::new(KeyCode::Char('`'), KeyModifiers::NONE).into(),
            ),
            RawInputEvent::Key(
                crossterm::event::KeyEvent::new(KeyCode::Char(digit), KeyModifiers::NONE).into(),
            ),
        ])
    };

    let stale_switch = press_backtick_digit(&mut state, '4');
    assert!(stale_switch.actions.is_empty());
    assert_eq!(state.take_machine_retries(), vec![stale_id.clone()]);

    let remote_first = press_backtick_digit(&mut state, '5');
    assert!(matches!(
        remote_first.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id,
            target: Some(ClientEndpointFocusTarget::Tab(tab_id)),
        }] if endpoint_id == &remote_id && tab_id == "tab_1"
    ));

    let remote_third = press_backtick_digit(&mut state, '7');
    assert!(matches!(
        remote_third.actions.as_slice(),
        [ClientShellAction::ActivateEndpoint {
            endpoint_id,
            target: Some(ClientEndpointFocusTarget::Tab(tab_id)),
        }] if endpoint_id == &remote_id && tab_id == "tab_3"
    ));

    state.reveal_focused_tab = false;
    assert!(state.activate_endpoint_projection(&remote_id));
    assert!(state.reveal_focused_tab);
}

#[test]
fn agents_and_i9_sidebar_sections_toggle_persist_and_fit_minimum_width() {
    let prefs_path = std::env::temp_dir().join(format!(
        "herdr-sidebar-sections-prefs-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&prefs_path);

    let mut config = Config::default();
    config.ui.sidebar_width = 18;
    let shell_config =
        ClientShellConfig::from_config(&config).with_preferences_path(prefs_path.clone());
    let mut state = ClientShellState::new(shell_config);
    state.set_endpoint_snapshot(&ClientEndpointId::Local, Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.enable_i9_metrics();
    assert!(
        state.apply_i9_metrics_update(super::super::I9MetricsUpdate::System(
            super::super::i9_metrics::I9SystemMetrics {
                load1: 0.43,
                cores: 32,
                memory_bytes: super::super::i9_metrics::MetricAmount {
                    used: 16.0 * 1024.0 * 1024.0 * 1024.0,
                    total: 92.0 * 1024.0 * 1024.0 * 1024.0,
                },
                disk_bytes: super::super::i9_metrics::MetricAmount {
                    used: 1086.0 * 1024.0 * 1024.0 * 1024.0,
                    total: 1965.0 * 1024.0 * 1024.0 * 1024.0,
                },
                cpu_celsius: super::super::i9_metrics::MetricAmount {
                    used: 37.0,
                    total: 100.0,
                },
            },
        ))
    );
    assert!(
        state.apply_i9_metrics_update(super::super::I9MetricsUpdate::Gpu(
            super::super::i9_metrics::I9GpuMetrics {
                watts: super::super::i9_metrics::MetricAmount {
                    used: 11.0,
                    total: 380.0,
                },
                gpu_celsius: Some(super::super::i9_metrics::MetricAmount {
                    used: 36.0,
                    total: 88.0,
                }),
            },
        ))
    );

    let frame = state.compose(100, 32).expect("sidebar with i9 and agents");
    let rows: Vec<String> = frame
        .cells
        .chunks(frame.width as usize)
        .map(|row| {
            row[..17]
                .iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
        })
        .collect();
    assert!(rows
        .iter()
        .any(|row| row.starts_with(" ld  37°C ") && row.ends_with(" 1%")));
    assert!(rows
        .iter()
        .any(|row| row.starts_with(" mem  16G ") && row.ends_with("17%")));
    assert!(rows
        .iter()
        .any(|row| row.starts_with(" dsk 1.1T ") && row.ends_with("55%")));
    assert!(rows
        .iter()
        .any(|row| row.starts_with(" gpu 36°C ") && row.ends_with(" 3%")));
    assert!(state.hits.agents_section_toggle.width > 0);
    assert!(state.hits.i9_metrics_toggle.width > 0);
    assert!(state.hits.agents_section_toggle.y < state.hits.i9_metrics_toggle.y);
    assert_eq!(
        state.hits.sidebar_section_divider.y + 1,
        state.hits.agents_section_toggle.y
    );
    assert!(state.hits.agent_body.bottom() <= state.hits.i9_metrics_toggle.y);
    assert!(state.hits.sidebar_section_divider.height == 1);
    assert!(state.hits.new_workspace.right() <= state.hits.global_launcher.x);

    let target_divider_row = 16u16;
    let divider = state.hits.sidebar_section_divider;
    state.handle_raw_events(vec![
        RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: divider.x + 2,
            row: divider.y,
            modifiers: KeyModifiers::empty(),
        }),
        RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: divider.x + 2,
            row: target_divider_row,
            modifiers: KeyModifiers::empty(),
        }),
        RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: divider.x + 2,
            row: target_divider_row,
            modifiers: KeyModifiers::empty(),
        }),
    ]);
    state.compose(100, 32).expect("after section divider drag");
    assert_eq!(state.hits.sidebar_section_divider.y, target_divider_row);

    state.agents_section_toggle_hovered = true;
    let collapse_agents =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: state.hits.agents_section_toggle.x,
            row: state.hits.agents_section_toggle.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(collapse_agents.repaint);
    assert!(state.agents_section_collapsed);
    assert!(!state.agents_section_toggle_hovered);

    state.i9_metrics_toggle_hovered = true;
    let collapse_i9 =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: state.hits.i9_metrics_toggle.x,
            row: state.hits.i9_metrics_toggle.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(collapse_i9.repaint);
    assert!(state.i9_metrics_collapsed);
    assert!(!state.i9_metrics_toggle_hovered);

    assert!(
        !state.apply_i9_metrics_update(super::super::I9MetricsUpdate::Gpu(
            super::super::i9_metrics::I9GpuMetrics {
                watts: super::super::i9_metrics::MetricAmount {
                    used: 38.0,
                    total: 380.0,
                },
                gpu_celsius: Some(super::super::i9_metrics::MetricAmount {
                    used: 42.0,
                    total: 88.0,
                }),
            },
        ))
    );
    assert!(
        state.apply_i9_metrics_update(super::super::I9MetricsUpdate::Gpu(
            super::super::i9_metrics::I9GpuMetrics {
                watts: super::super::i9_metrics::MetricAmount {
                    used: 350.0,
                    total: 380.0,
                },
                gpu_celsius: Some(super::super::i9_metrics::MetricAmount {
                    used: 82.0,
                    total: 88.0,
                }),
            },
        ))
    );

    let (collapsed_ws, collapsed_div, collapsed_agents) =
        super::super::sidebar::collapsed_sidebar_sections(Rect::new(0, 0, 4, 5), false);
    assert_eq!(collapsed_ws.height, 4);
    assert_eq!(collapsed_div, None);
    assert!(collapsed_agents.is_empty());

    let collapsed_frame = state.compose(100, 32).expect("collapsed sections frame");
    assert_eq!(state.hits.sidebar_section_divider.height, 0);
    assert!(state.hits.agent_body.is_empty());
    assert!(state.hits.agents_section_toggle.y < state.hits.i9_metrics_toggle.y);
    let collapsed_i9_row: String = collapsed_frame
        .cells
        .chunks(collapsed_frame.width as usize)
        .nth(state.hits.i9_metrics_toggle.y as usize)
        .unwrap()[..17]
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(collapsed_i9_row.starts_with(" ▸ i9"));
    assert!(collapsed_i9_row.ends_with("● «"));

    let restored = ClientShellState::new(
        ClientShellConfig::from_config(&config).with_preferences_path(prefs_path.clone()),
    );
    assert!(restored.agents_section_collapsed);
    assert!(restored.i9_metrics_collapsed);
    let _ = std::fs::remove_file(&prefs_path);
}

#[test]
fn m4_sidebar_section_renders_below_i9_toggles_persists_and_patches() {
    let mut config = Config::default();
    config.ui.sidebar_width = 24;
    let prefs_path = std::env::temp_dir().join(format!(
        "herdr-m4-sidebar-prefs-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&prefs_path);

    let mut state = ClientShellState::new(
        ClientShellConfig::from_config(&config).with_preferences_path(prefs_path.clone()),
    );
    state.set_endpoint_snapshot(&ClientEndpointId::Local, Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.enable_i9_metrics();
    state.enable_m4_metrics();
    assert!(
        state.apply_m4_metrics_update(super::super::M4MetricsUpdate::Sample(
            super::super::m4_metrics::M4MetricsSample {
                load1: 1.6,
                cores: 16,
                memory_bytes: Some(super::super::i9_metrics::MetricAmount {
                    used: 32.0 * 1024.0 * 1024.0 * 1024.0,
                    total: 128.0 * 1024.0 * 1024.0 * 1024.0,
                }),
                disk_bytes: Some(super::super::i9_metrics::MetricAmount {
                    used: 300.0 * 1024.0 * 1024.0 * 1024.0,
                    total: 1000.0 * 1024.0 * 1024.0 * 1024.0,
                }),
                cpu_celsius: Some(super::super::i9_metrics::MetricAmount {
                    used: 48.0,
                    total: 100.0,
                }),
                gpu_util_pct: Some(25.0),
                gpu_celsius: Some(super::super::i9_metrics::MetricAmount {
                    used: 42.0,
                    total: 100.0,
                }),
            }
        ))
    );

    let frame = state.compose(100, 56).expect("i9 + m4 frame");
    assert!(state.hits.i9_metrics_toggle.width > 0);
    assert!(state.hits.m4_metrics_toggle.width > 0);
    assert_eq!(
        state.hits.i9_metrics_toggle.y + 6,
        state.hits.m4_metrics_toggle.y
    );

    let row_text = |f: &FrameData, y: u16| -> String {
        f.cells.chunks(f.width as usize).nth(y as usize).unwrap()[..23]
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect()
    };
    let m4_header_y = state.hits.m4_metrics_toggle.y;
    let expected_local_header = format!(" ▾ {}", state.m4_metrics.title());
    assert!(row_text(&frame, m4_header_y).starts_with(&expected_local_header));
    assert!(row_text(&frame, m4_header_y + 1).contains("ld  48°C"));
    assert!(row_text(&frame, m4_header_y + 2).contains("mem  32G"));
    assert!(row_text(&frame, m4_header_y + 3).contains("dsk 300G"));
    assert!(row_text(&frame, m4_header_y + 4).contains("gpu 42°C"));

    assert!(
        state.apply_m4_metrics_update(super::super::M4MetricsUpdate::Sample(
            super::super::m4_metrics::M4MetricsSample {
                load1: 3.2,
                cores: 16,
                memory_bytes: Some(super::super::i9_metrics::MetricAmount {
                    used: 32.0 * 1024.0 * 1024.0 * 1024.0,
                    total: 128.0 * 1024.0 * 1024.0 * 1024.0,
                }),
                disk_bytes: Some(super::super::i9_metrics::MetricAmount {
                    used: 300.0 * 1024.0 * 1024.0 * 1024.0,
                    total: 1000.0 * 1024.0 * 1024.0 * 1024.0,
                }),
                cpu_celsius: Some(super::super::i9_metrics::MetricAmount {
                    used: 55.0,
                    total: 100.0,
                }),
                gpu_util_pct: Some(25.0),
                gpu_celsius: Some(super::super::i9_metrics::MetricAmount {
                    used: 42.0,
                    total: 100.0,
                }),
            }
        ))
    );
    let patch = state.compose_m4_metrics_patch(100, 56).expect("m4 patch");
    assert_eq!(patch.rows.len(), 7);
    let patched_load: String = patch.rows[2]
        .cells
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect();
    assert!(patched_load.contains("ld  55°C"));

    let toggle = state.hits.m4_metrics_toggle;
    let outcome =
        state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: toggle.x,
            row: toggle.y,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(state.m4_metrics_collapsed);
    assert_eq!(outcome.ui_sound, Some(crate::sound::UiSound::Toggle));

    let collapsed_frame = state.compose(100, 56).expect("collapsed m4 frame");
    let collapsed_m4_row = row_text(&collapsed_frame, state.hits.m4_metrics_toggle.y);
    let expected_collapsed_header = format!(" ▸ {}", state.m4_metrics.title());
    assert!(collapsed_m4_row.starts_with(&expected_collapsed_header));
    assert!(collapsed_m4_row.ends_with("● «"));

    let restored = ClientShellState::new(
        ClientShellConfig::from_config(&config).with_preferences_path(prefs_path.clone()),
    );
    assert!(!restored.i9_metrics.enabled);
    assert!(restored.m4_metrics_collapsed);
    let _ = std::fs::remove_file(&prefs_path);
}
