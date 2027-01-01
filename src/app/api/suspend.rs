//! Suspend a tab: close its processes, keep it listed, reopen it on focus.

use crate::api::schema::{ResponseResult, SuspendedTabInfo, TabTarget};
use crate::app::state::Mode;
use crate::app::App;
use crate::persist::{SessionSnapshot, SuspendedTab};

use super::responses::{encode_error, encode_success};

impl App {
    pub(super) fn handle_tab_suspend(&mut self, id: String, target: TabTarget) -> String {
        let not_found = |id: String| {
            encode_error(
                id,
                "tab_not_found",
                format!("tab {} not found", target.tab_id),
            )
        };
        let Some((ws_idx, tab_idx)) = self.parse_tab_id(&target.tab_id) else {
            return not_found(id);
        };
        let (Some(tab_id), Some(info)) = (
            self.public_tab_id(ws_idx, tab_idx),
            self.tab_info(ws_idx, tab_idx),
        ) else {
            return not_found(id);
        };
        let workspace_label = self.workspace_info(ws_idx).label;
        let Some(workspace) = crate::persist::capture_single_tab(
            &self.state.workspaces[ws_idx],
            tab_idx,
            &self.state.terminals,
            &self.terminal_runtimes,
        ) else {
            return not_found(id);
        };
        let agent = workspace.tabs.iter().find_map(|tab| {
            tab.panes.values().find_map(|pane| {
                pane.agent_session
                    .as_ref()
                    .map(|session| session.agent.clone())
                    .or_else(|| {
                        pane.agent_resume
                            .as_ref()
                            .map(|resume| resume.agent.clone())
                    })
            })
        });
        let suspended_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);

        let response = self.handle_tab_close(id, target);
        if self.parse_tab_id(&tab_id).is_some() {
            // Refused or waiting for a confirmation: the tab is still open.
            return response;
        }
        self.state.suspended_tabs.retain(|tab| tab.tab_id != tab_id);
        self.state.suspended_tabs.push(SuspendedTab {
            tab_id,
            label: info.label,
            workspace_label,
            agent,
            suspended_at_ms,
            workspace,
        });
        self.save_suspended_tabs();
        response
    }

    pub(super) fn handle_tab_discard_suspended(&mut self, id: String, target: TabTarget) -> String {
        let before = self.state.suspended_tabs.len();
        self.state
            .suspended_tabs
            .retain(|tab| tab.tab_id != target.tab_id);
        if self.state.suspended_tabs.len() == before {
            return encode_error(
                id,
                "tab_not_found",
                format!("suspended tab {} not found", target.tab_id),
            );
        }
        self.save_suspended_tabs();
        encode_success(id, ResponseResult::Ok {})
    }

    pub(super) fn handle_tab_list_suspended(&mut self, id: String) -> String {
        encode_success(
            id,
            ResponseResult::SuspendedTabList {
                tabs: self
                    .state
                    .suspended_tabs
                    .iter()
                    .map(|tab| SuspendedTabInfo {
                        tab_id: tab.tab_id.clone(),
                        workspace_id: tab.workspace_id().to_owned(),
                        workspace_label: tab.workspace_label.clone(),
                        label: tab.label.clone(),
                        agent: tab.agent.clone(),
                        suspended_at_ms: tab.suspended_at_ms,
                    })
                    .collect(),
            },
        )
    }

    /// A suspended tab exists nowhere else, so do not wait for the next save.
    fn save_suspended_tabs(&mut self) {
        self.state.session_dirty = false;
        self.save_session_now();
    }

    /// Reopens the suspended tab behind this public id, in its old workspace or,
    /// when that one is gone, in a new workspace with the same id and name.
    /// Returns whether the id is an open tab now.
    pub(crate) fn resume_suspended_tab(&mut self, tab_id: &str) -> bool {
        let Some(position) = self
            .state
            .suspended_tabs
            .iter()
            .position(|tab| tab.tab_id == tab_id)
        else {
            return false;
        };
        let workspace_id = self.state.suspended_tabs[position]
            .workspace_id()
            .to_owned();
        // Ids of its suspended neighbours stay reserved in a recreated workspace.
        let (next_tab, next_pane) = self
            .state
            .suspended_tabs
            .iter()
            .filter(|tab| tab.workspace_id() == workspace_id)
            .fold((1, 1), |(tab_number, pane_number), tab| {
                (
                    tab_number.max(tab.workspace.next_public_tab_number),
                    pane_number.max(tab.workspace.next_public_pane_number),
                )
            });
        let mut suspended = self.state.suspended_tabs.remove(position);
        suspended.workspace.next_public_tab_number = next_tab;
        suspended.workspace.next_public_pane_number = next_pane;
        let snapshot = SessionSnapshot::single_workspace(suspended.workspace);
        let (rows, cols) = self.state.new_pane_size(crate::ui::NewPanePlacement::Alone);
        let (workspaces, terminals, runtimes) = crate::persist::restore(
            &snapshot,
            None,
            rows,
            cols,
            self.state.pane_scrollback_limit_bytes,
            &self.state.default_shell,
            self.state.shell_mode,
            true,
            self.event_tx.clone(),
            self.render_notify.clone(),
            self.render_dirty.clone(),
        );
        let Some(mut restored) = workspaces.into_iter().next() else {
            if let Some(workspace) = snapshot.workspaces.into_iter().next() {
                suspended.workspace = workspace;
                self.state.suspended_tabs.insert(position, suspended);
            }
            return false;
        };
        self.state.terminals.extend(terminals);
        for (terminal_id, runtime) in runtimes {
            self.terminal_runtimes.insert(terminal_id, runtime);
        }
        let pane_ids = restored.tabs[0].layout.pane_ids();
        let existing = self
            .state
            .workspaces
            .iter()
            .position(|workspace| workspace.id == workspace_id);
        let (ws_idx, tab_idx) = match existing {
            Some(ws_idx) => {
                let workspace = &mut self.state.workspaces[ws_idx];
                workspace.next_public_tab_number = workspace.next_public_tab_number.max(next_tab);
                workspace.next_public_pane_number =
                    workspace.next_public_pane_number.max(next_pane);
                workspace
                    .public_pane_numbers
                    .extend(restored.public_pane_numbers.drain());
                workspace.tabs.push(restored.tabs.remove(0));
                (ws_idx, workspace.tabs.len() - 1)
            }
            None => {
                self.state.workspaces.push(restored);
                self.refresh_restored_workspace_git_metadata();
                (self.state.workspaces.len() - 1, 0)
            }
        };
        for pane_id in pane_ids {
            self.state.remove_alias_shadowed_by_new_pane(pane_id);
        }
        self.state.switch_workspace_tab(ws_idx, tab_idx);
        self.state.mode = Mode::Terminal;
        self.save_suspended_tabs();
        if existing.is_some() {
            self.emit_tab_created_events(ws_idx, tab_idx);
        } else {
            self.emit_workspace_open_events(ws_idx);
        }
        self.parse_tab_id(tab_id).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{exiting_test_command, shutdown_test_runtimes};
    use super::*;
    use crate::config::{Config, ShellModeConfig};
    use crate::workspace::Workspace;

    fn app() -> App {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(
            &Config::default(),
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        app.state.default_shell = exiting_test_command().into();
        app.state.shell_mode = ShellModeConfig::NonLogin;
        app
    }

    fn open(app: &mut App, tabs: usize) {
        let mut workspace = Workspace::test_new("work");
        for number in 2..=tabs {
            workspace.test_add_tab(Some(&format!("tab {number}")));
        }
        app.state.workspaces = vec![workspace];
        app.state.active = Some(0);
        app.state.selected = 0;
        app.state.ensure_test_terminals();
        for terminal in app.state.terminals.values_mut() {
            terminal.cwd = std::env::temp_dir();
        }
    }

    fn give_claude_session(app: &mut App, tab_idx: usize) {
        let tab = &app.state.workspaces[0].tabs[tab_idx];
        let terminal_id = tab.terminal_id(tab.root_pane).unwrap().clone();
        app.state
            .terminals
            .get_mut(&terminal_id)
            .unwrap()
            .persisted_agent_session = Some(crate::agent_resume::PersistedAgentSession {
            source: "herdr:claude".into(),
            agent: "claude".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id(
                "11111111-2222-3333-4444-555555555555",
            )
            .unwrap(),
        });
    }

    fn suspend(app: &mut App, tab_id: &str) -> String {
        app.handle_tab_suspend(
            "req".into(),
            TabTarget {
                tab_id: tab_id.into(),
            },
        )
    }

    #[tokio::test]
    async fn suspend_closes_the_tab_and_focus_reopens_it_with_its_session() {
        let mut app = app();
        open(&mut app, 2);
        give_claude_session(&mut app, 1);
        let tab_id = app.public_tab_id(0, 1).unwrap();
        let root = app.state.workspaces[0].tabs[1].root_pane;
        let pane_number = app.state.workspaces[0].public_pane_number(root);

        suspend(&mut app, &tab_id);

        assert_eq!(app.state.workspaces[0].tabs.len(), 1);
        assert!(app.parse_tab_id(&tab_id).is_none());
        assert_eq!(app.state.suspended_tabs.len(), 1);
        assert_eq!(app.state.suspended_tabs[0].label, "tab 2");
        assert_eq!(app.state.suspended_tabs[0].agent.as_deref(), Some("claude"));

        app.handle_tab_focus(
            "req".into(),
            TabTarget {
                tab_id: tab_id.clone(),
            },
        );

        assert!(app.state.suspended_tabs.is_empty());
        assert_eq!(app.parse_tab_id(&tab_id), Some((0, 1)));
        let workspace = &app.state.workspaces[0];
        assert_eq!(workspace.active_tab, 1);
        let root = workspace.tabs[1].root_pane;
        assert_eq!(workspace.public_pane_number(root), pane_number);
        let terminal_id = workspace.tabs[1].terminal_id(root).unwrap();
        let terminal = &app.state.terminals[terminal_id];
        assert_eq!(
            crate::worktree::canonical_or_original(&terminal.cwd),
            crate::worktree::canonical_or_original(&std::env::temp_dir())
        );
        // The server loop types the resume command once the pane has a size.
        let plan = terminal.pending_agent_resume_plan.as_ref().unwrap();
        assert!(plan
            .argv
            .contains(&"11111111-2222-3333-4444-555555555555".to_owned()));
        assert!(app.has_pending_agent_resumes());
        shutdown_test_runtimes(&mut app);
    }

    #[tokio::test]
    async fn suspended_tabs_survive_their_workspace_and_a_restart() {
        let mut app = app();
        open(&mut app, 2);
        let workspace_id = app.public_workspace_id(0);
        let first = app.public_tab_id(0, 0).unwrap();
        let second = app.public_tab_id(0, 1).unwrap();
        suspend(&mut app, &first);
        suspend(&mut app, &second);
        assert!(app.state.workspaces.is_empty());
        assert_eq!(app.state.suspended_tabs.len(), 2);

        let saved = serde_json::to_string(&app.state.suspended_tabs).unwrap();
        app.state.suspended_tabs = serde_json::from_str(&saved).unwrap();

        assert!(app.resume_suspended_tab(&first));
        assert!(app.resume_suspended_tab(&second));
        assert_eq!(app.state.workspaces.len(), 1);
        assert_eq!(app.public_workspace_id(0), workspace_id);
        assert_eq!(app.parse_tab_id(&first), Some((0, 0)));
        assert_eq!(app.parse_tab_id(&second), Some((0, 1)));
        let workspace = &app.state.workspaces[0];
        let mut pane_numbers = workspace.public_pane_numbers.values().collect::<Vec<_>>();
        pane_numbers.sort();
        pane_numbers.dedup();
        assert_eq!(pane_numbers.len(), 2);
        shutdown_test_runtimes(&mut app);
    }

    #[tokio::test]
    async fn a_new_tab_never_takes_the_id_of_a_suspended_one() {
        let mut app = app();
        open(&mut app, 2);
        let suspended = app.public_tab_id(0, 1).unwrap();
        suspend(&mut app, &suspended);
        app.state.workspaces[0].test_add_tab(Some("new"));
        assert_ne!(app.public_tab_id(0, 1).unwrap(), suspended);
        app.state.ensure_test_terminals();
        assert!(app.resume_suspended_tab(&suspended));
        assert_eq!(app.parse_tab_id(&suspended), Some((0, 2)));
        shutdown_test_runtimes(&mut app);
    }

    #[test]
    fn discard_forgets_the_tab_and_unknown_ids_change_nothing() {
        let mut app = app();
        open(&mut app, 2);
        let tab_id = app.public_tab_id(0, 1).unwrap();
        suspend(&mut app, &tab_id);
        let target = |tab_id: &str| TabTarget {
            tab_id: tab_id.into(),
        };
        assert!(app
            .handle_tab_discard_suspended("req".into(), target("w999:t9"))
            .contains("tab_not_found"));
        assert_eq!(app.state.suspended_tabs.len(), 1);
        app.handle_tab_discard_suspended("req".into(), target(&tab_id));
        assert!(app.state.suspended_tabs.is_empty());
        assert!(!app.resume_suspended_tab(&tab_id));
    }
}
