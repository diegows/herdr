use super::*;
use crate::api::schema::Method;
use crossterm::event::{MouseButton, MouseEventKind};

fn state(working: bool, suspended: usize) -> ClientShellState {
    let mut projected = snapshot();
    if working {
        projected.agents.push(
            serde_json::from_value(serde_json::json!({
                "pane_id": "pane_1", "workspace_id": "ws_1", "tab_id": "tab_1",
                "name": null, "agent": "claude", "title": null, "display_agent": null,
                "agent_status": "working", "custom_status": null, "state_labels": [],
                "tokens": [], "focused": true, "state_change_seq": 1
            }))
            .expect("agent"),
        );
    }
    projected.suspended_tabs = (1..=suspended)
        .map(|number| crate::protocol::ClientShellSuspendedTab {
            tab_id: format!("old_{number}"),
            workspace_label: "client-shell".into(),
            label: format!("parked-{number}"),
            agent: Some("claude".into()),
            suspended_at_ms: number as u64,
        })
        .collect();
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(projected));
    state.set_pane_surface(surface());
    state.compose(106, 40).unwrap();
    state
}

fn mouse(state: &mut ClientShellState, button: MouseButton, rect: Rect) -> ClientShellInput {
    state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(button),
        column: rect.x + 1,
        row: rect.y,
        modifiers: KeyModifiers::empty(),
    })])
}

fn methods(outcome: &ClientShellInput) -> Vec<&Method> {
    outcome
        .actions
        .iter()
        .filter_map(|action| match action {
            ClientShellAction::Endpoint { request, .. } => Some(&request.method),
            _ => None,
        })
        .collect()
}

fn suspend_by_key(state: &mut ClientShellState) -> ClientShellInput {
    let mut outcome = ClientShellInput::default();
    state.record_binding(
        crate::input::KeybindMatch::Action(crate::input::KeybindAction::SuspendTab),
        &mut outcome,
    );
    outcome
}

#[test]
fn suspended_tabs_sit_below_the_agents_newest_first() {
    let mut state = state(true, 3);
    let text = frame_rows(&state.compose(106, 40).unwrap()).join("\n");
    assert!(text.contains("suspended (3)"));
    let ids = state
        .hits
        .suspended_tabs
        .iter()
        .map(|(_, _, tab_id)| tab_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["old_3", "old_2", "old_1"]);
    let top = state.hits.suspended_tabs[0].0.y;
    assert!(state
        .hits
        .agents
        .iter()
        .all(|(rect, _)| rect.bottom() < top));
}

#[test]
fn a_long_list_leaves_room_for_the_agents() {
    let mut state = state(true, 60);
    let text = frame_rows(&state.compose(106, 40).unwrap()).join("\n");
    assert!(text.contains("more"));
    assert!(!state.hits.agents.is_empty());
}

#[test]
fn clicking_a_suspended_tab_focuses_it() {
    let mut state = state(false, 1);
    let row = state.hits.suspended_tabs[0].0;
    let outcome = mouse(&mut state, MouseButton::Left, row);
    assert!(matches!(
        methods(&outcome).as_slice(),
        [Method::TabFocus(target)] if target.tab_id == "old_1"
    ));
}

#[test]
fn a_suspended_tab_can_be_removed_from_its_menu() {
    let mut state = state(false, 1);
    let row = state.hits.suspended_tabs[0].0;
    mouse(&mut state, MouseButton::Right, row);
    state.compose(106, 40).unwrap();
    let remove = state.hits.context_menu_rows[1].0;
    let outcome = mouse(&mut state, MouseButton::Left, remove);
    assert!(matches!(
        methods(&outcome).as_slice(),
        [Method::TabDiscardSuspended(target)] if target.tab_id == "old_1"
    ));
}

#[test]
fn suspending_asks_first_only_while_the_agent_works() {
    let mut idle = state(false, 0);
    let outcome = suspend_by_key(&mut idle);
    assert!(matches!(
        methods(&outcome).as_slice(),
        [Method::TabSuspend(target)] if target.tab_id == "tab_1"
    ));

    let mut working = state(true, 0);
    assert!(methods(&suspend_by_key(&mut working)).is_empty());
    let text = frame_rows(&working.compose(106, 40).unwrap()).join("\n");
    assert!(text.contains("Suspend tab?"));
    let accepted = working.handle_input_bytes(b"\r");
    assert!(methods(&accepted)
        .iter()
        .any(|method| matches!(method, Method::TabSuspend(target) if target.tab_id == "tab_1")));
    assert!(!methods(&accepted)
        .iter()
        .any(|method| matches!(method, Method::TabClose(_))));
}

#[test]
fn right_click_on_an_agent_offers_to_suspend_its_tab() {
    let mut state = state(true, 0);
    let row = state
        .hits
        .agents
        .first()
        .map(|(rect, _)| *rect)
        .or_else(|| state.hits.endpoint_agents.first().map(|(rect, _, _)| *rect))
        .expect("agent row");
    mouse(&mut state, MouseButton::Right, row);
    let Some(ClientShellOverlay::ContextMenu(menu)) = state.overlay.as_ref() else {
        panic!("tab menu");
    };
    assert!(menu
        .items()
        .iter()
        .any(|item| item.action == ClientContextMenuAction::Suspend));
}
