//! The list of suspended tabs at the bottom of the sidebar.

use super::render::{put_right_text, put_text};
use super::*;

/// Divider and title.
const HEADER_ROWS: u16 = 2;
/// Left for the agent list, whatever the number of suspended tabs.
const MIN_AGENT_ROWS: u16 = 6;

/// Draws the section at the bottom of `area` and returns what is left above it.
/// Draws nothing without suspended tabs.
pub(super) fn render(
    buffer: &mut Buffer,
    area: Rect,
    endpoints: &[ClientShellEndpoint],
    config: &ClientShellConfig,
    hits: &mut ShellHitMap,
) -> Rect {
    hits.suspended_tabs.clear();
    let mut tabs = endpoints
        .iter()
        .filter_map(|endpoint| Some((endpoint, endpoint.snapshot.as_deref()?)))
        .flat_map(|(endpoint, snapshot)| {
            snapshot
                .suspended_tabs
                .iter()
                .map(move |tab| (endpoint, tab))
        })
        .collect::<Vec<_>>();
    let room = area.height.saturating_sub(MIN_AGENT_ROWS + HEADER_ROWS);
    if tabs.is_empty() || room == 0 || area.width == 0 {
        return area;
    }
    tabs.sort_by_key(|(_, tab)| std::cmp::Reverse(tab.suspended_at_ms));

    let palette = &config.palette;
    let rows = (tabs.len().min(usize::from(u16::MAX)) as u16).min(room);
    let section = Rect::new(
        area.x,
        area.bottom() - rows - HEADER_ROWS,
        area.width,
        rows + HEADER_ROWS,
    );
    put_text(
        buffer,
        section.x,
        section.y,
        section.width,
        &"─".repeat(usize::from(section.width)),
        Style::default().fg(palette.surface_dim),
    );
    put_text(
        buffer,
        section.x,
        section.y + 1,
        section.width,
        &format!(" suspended ({})", tabs.len()),
        Style::default()
            .fg(palette.text)
            .add_modifier(Modifier::BOLD),
    );
    let hidden = tabs.len() - usize::from(rows);
    let visible = usize::from(rows) - usize::from(hidden > 0);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    for (index, (endpoint, tab)) in tabs.iter().take(visible).enumerate() {
        let row = Rect::new(
            section.x,
            section.y + HEADER_ROWS + index as u16,
            section.width,
            1,
        );
        // The sidebar toggle sits in the last two columns of the bottom row.
        let age = format!(
            "{}  ",
            age_label(now_ms.saturating_sub(tab.suspended_at_ms))
        );
        let age_width = age.chars().count() as u16;
        let mut style = Style::default().fg(palette.text);
        if endpoint.status != ClientEndpointStatus::Online {
            style = style.add_modifier(Modifier::DIM);
        }
        put_text(
            buffer,
            row.x,
            row.y,
            row.width.saturating_sub(age_width + 1),
            &format!(" ‖ {}", tab.label),
            style,
        );
        put_right_text(buffer, row, row.y, &age, style);
        hits.suspended_tabs
            .push((row, endpoint.endpoint_id.clone(), tab.tab_id.clone()));
    }
    if hidden > 0 {
        put_text(
            buffer,
            section.x,
            section.bottom() - 1,
            section.width,
            &format!("   +{} more", tabs.len() - visible),
            Style::default().fg(palette.text),
        );
    }
    Rect::new(area.x, area.y, area.width, section.y - area.y)
}

fn age_label(elapsed_ms: u64) -> String {
    let minutes = elapsed_ms / 60_000;
    match minutes {
        0 => "now".into(),
        1..=59 => format!("{minutes}m"),
        60..=1_439 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1_440),
    }
}

impl ClientShellState {
    fn suspended_tab_at(&self, point: (u16, u16)) -> Option<(ClientEndpointId, String)> {
        self.hits
            .suspended_tabs
            .iter()
            .find(|(rect, _, _)| super::contains(*rect, point))
            .map(|(_, endpoint_id, tab_id)| (endpoint_id.clone(), tab_id.clone()))
    }

    pub(super) fn handle_suspended_tab_click(
        &mut self,
        point: (u16, u16),
        outcome: &mut ClientShellInput,
    ) -> bool {
        let Some((endpoint_id, tab_id)) = self.suspended_tab_at(point) else {
            return false;
        };
        // The server reopens a suspended tab when it gets the focus.
        self.focus_or_activate(endpoint_id, ClientEndpointFocusTarget::Tab(tab_id), outcome);
        outcome.repaint = true;
        true
    }

    pub(super) fn open_suspended_tab_context_menu(&mut self, x: u16, y: u16) -> bool {
        let Some((endpoint_id, tab_id)) = self.suspended_tab_at((x, y)) else {
            return false;
        };
        self.overlay = Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            target: ClientContextMenuTarget::SuspendedTab {
                removable: endpoint_id == self.active_endpoint_id,
                endpoint_id,
                tab_id,
            },
            x,
            y,
            highlighted: 0,
        }));
        true
    }

    /// Right-click on an agent of the active machine opens its tab's menu.
    pub(super) fn open_agent_tab_context_menu(&mut self, x: u16, y: u16) -> bool {
        let point = (x, y);
        let pane_id = self
            .hits
            .endpoint_agents
            .iter()
            .find(|(rect, endpoint_id, _)| {
                *endpoint_id == self.active_endpoint_id && super::contains(*rect, point)
            })
            .map(|(_, _, pane_id)| pane_id)
            .or_else(|| {
                self.hits
                    .agents
                    .iter()
                    .find(|(rect, _)| super::contains(*rect, point))
                    .map(|(_, pane_id)| pane_id)
            });
        let tab_id = pane_id.and_then(|pane_id| {
            self.snapshot
                .as_deref()?
                .agents
                .iter()
                .find(|agent| agent.pane_id == *pane_id)
                .map(|agent| agent.tab_id.clone())
        });
        let Some(tab_id) = tab_id else {
            return false;
        };
        self.open_tab_context_menu(tab_id, x, y);
        true
    }

    pub(super) fn request_tab_suspend(&mut self, tab_id: String, outcome: &mut ClientShellInput) {
        let working = self.snapshot.as_deref().is_some_and(|snapshot| {
            snapshot.agents.iter().any(|agent| {
                agent.tab_id == tab_id
                    && agent.agent_status == crate::api::schema::AgentStatus::Working
            })
        });
        if working {
            let target = self.snapshot.as_deref().and_then(|snapshot| {
                let tab = snapshot.tabs.iter().find(|tab| tab.tab_id == tab_id)?;
                Some((tab.workspace_id.clone(), tab.label.clone()))
            });
            if let Some((workspace_id, label)) = target {
                if let Some(workspace) =
                    self.navigation_target(&self.active_endpoint_id, &workspace_id)
                {
                    self.overlay = Some(ClientShellOverlay::ConfirmClose(
                        ClientConfirmCloseOverlay {
                            workspace_id,
                            close_group: false,
                            tab_target: Some(ClientTabCloseConfirmation {
                                pane_id: None,
                                tab_id,
                                workspace,
                            }),
                            suspend: true,
                            title: "Suspend tab?".to_owned(),
                            detail: format!("{label} — its agent is still working"),
                        },
                    ));
                    outcome.repaint = true;
                    return;
                }
            }
        }
        self.push_endpoint_method(
            crate::api::schema::Method::TabSuspend(crate::api::schema::TabTarget { tab_id }),
            outcome,
        );
    }
}
