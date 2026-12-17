//! Run host setup from an interactive chat without submitting or clearing its draft.
use super::*;
use bt_tui::SetupResult;

#[derive(Default)]
pub(super) struct ChatSetup {
    pub local: bool,
    pub no_prompt: bool,
    pub active: bool,
    pub requested: Option<&'static str>,
    checked: Option<(ConnectionId, Option<String>)>,
    checking: Option<ModelCheck>,
}

struct ModelCheck {
    selection: (ConnectionId, Option<String>),
    draft: String,
    task: JoinHandle<Result<Vec<ConnectionModelInventory>, String>>,
}

impl ChatSetup {
    pub(super) fn reset_selection(&mut self) -> bool {
        let pending = self.checking.is_some();
        self.cancel_check();
        self.checked = None;
        pending
    }

    pub(super) fn cancel_check(&mut self) {
        if let Some(check) = self.checking.take() {
            check.task.abort();
        }
    }
}

pub(super) fn run(
    section: &str,
    session: SessionId,
) -> Result<Option<SetupResult>, Box<dyn Error>> {
    // Leave stdin and stdout attached to the user's terminal for prompts and masked secrets.
    let result = tempfile::NamedTempFile::new()?;
    let launcher = std::env::current_exe()?
        .with_file_name(format!("belltower{}", std::env::consts::EXE_SUFFIX));
    let mut command = std::process::Command::new(launcher);
    command.env("BELLTOWER_CHAT_SETUP_RESULT", result.path());
    if matches!(section, "login" | "logout") {
        command.arg(section);
    } else if section == "invite" {
        command
            .args(["host", "invite"])
            .env("BELLTOWER_INVITE_CHAT", session.to_string());
    } else if section == "host" {
        command.args(["host", "manage"]);
    } else {
        command.arg("setup");
        if !section.is_empty() {
            command.arg(section);
        }
    }
    let _dialog = bt_tui::Dialog::enter()?;
    let success = command.status()?.success();
    if matches!(section, "login" | "host" | "invite") {
        eprintln!("Press Return to go back to chat.");
        std::io::stdin().read_line(&mut String::new())?;
        if !success {
            return Err(format!("Use /{section} to retry.").into());
        }
    } else if !success {
        return Err("Use /setup to try again".into());
    }
    if result.as_file().metadata()?.len() == 0 {
        return Ok(None);
    }
    Ok(Some(serde_json::from_reader(result.as_file())?))
}

impl ChatApp {
    pub(super) fn request_setup(&mut self, section: &'static str) {
        self.setup.cancel_check();
        if self.setup.local {
            self.setup.requested = Some(section);
        } else {
            self.show_notice(
                "Open Settings on the host to configure its providers and remote access.",
            );
        }
    }

    pub(super) fn model_ready_to_send(&mut self) -> bool {
        let selection = (self.connection_id.clone(), self.connection_model.clone());
        if !self.setup.active || self.setup.checked.as_ref() == Some(&selection) {
            return true;
        }
        if self.setup.checking.is_none() {
            let (client, id) = (self.client.clone(), self.connection_id.clone());
            self.setup.checking = Some(ModelCheck {
                selection,
                draft: self.composer.input.clone(),
                task: tokio::spawn(async move {
                    client
                        .connection_model_inventory(&id)
                        .await
                        .map(|r| r.connections)
                        .map_err(|e| e.to_string())
                }),
            });
            self.show_notice("Checking model… Edit your draft to cancel.");
        }
        false
    }

    /// A successful read can resume only the exact send the operator requested.
    pub(super) async fn poll_model_check(&mut self) -> bool {
        let Some(check) = &self.setup.checking else {
            return false;
        };
        if check.draft != self.composer.input
            || check.selection.0 != self.connection_id
            || check.selection.1 != self.connection_model
            || self.pending_session_load.is_some()
            || self.prompt_seq().is_some()
            || self.bottom_shell.menu_draft.is_some()
        {
            self.setup.cancel_check();
            return false;
        }
        if !check.task.is_finished() {
            return false;
        }
        let ModelCheck {
            selection, task, ..
        } = self.setup.checking.take().expect("checked task");
        let inventories = match task.await.map_err(|e| e.to_string()).and_then(|r| r) {
            Ok(inventories) => inventories,
            Err(error) => {
                self.show_notice(format!("Could not reach the model provider settings: {error}. Your message is still here."));
                return false;
            }
        };
        let ready = inventories.iter().any(|inventory| {
            if inventory.connection_id != self.connection_id {
                return false;
            }
            // The host probed its default. Validate an override against the
            // same connection's catalog and host-provided selectors.
            let Some(selected) = self
                .connection_model
                .as_deref()
                .filter(|id| *id != inventory.default_model)
            else {
                return inventory.readiness_state.allows_configured_model();
            };
            use bt_core::ConnectionReadinessState as Readiness;
            match inventory.readiness_state {
                Readiness::CatalogUnavailable => true,
                Readiness::Ready
                    if inventory.discovered_source.is_none() || inventory.models.is_empty() =>
                {
                    true
                }
                Readiness::Ready | Readiness::ConfiguredModelUnavailable => {
                    let connection = self.connections.iter().find(|c| {
                        c.id == inventory.connection_id && c.provider == inventory.provider
                    });
                    inventory.discoverable_models().into_iter().any(|id| {
                        connection
                            .map_or(id == selected, |c| c.matches_discovered_model(selected, id))
                    })
                }
                _ => false,
            }
        });
        self.merge_connection_model_inventories(inventories);
        if ready {
            self.clear_notice();
            self.setup.checked = Some(selection);
            return true;
        }
        if !self.setup.local {
            self.show_notice("Model unavailable on this host. Try /use to switch providers or contact the host owner.");
        } else if self.setup.no_prompt {
            self.show_notice("Model unavailable. Use /setup model to connect a provider.");
        } else {
            self.request_setup("model");
        }
        false
    }

    /// Apply this invocation's explicit choice before accepting another Enter in the composer.
    pub(super) async fn finish_setup(&mut self, selection: Result<Option<SetupResult>, String>) {
        self.setup.checked = None;
        let (connection, model) = match selection {
            Ok(Some(SetupResult::Model(connection, model))) => (connection, model),
            Ok(Some(SetupResult::Search(provider))) => {
                self.show_notice(format!("Web search preference set to {provider}."));
                return;
            }
            Ok(None) => {
                if !self.composer.input.is_empty() {
                    self.show_notice("Setup closed. Draft kept.");
                }
                return;
            }
            Err(error) => {
                self.show_notice(format!("Setup closed: {error}. Your draft is still here."));
                return;
            }
        };
        let request = UpdateSessionRequest {
            branch_id: self.branch_id,
            connection_id: Some(connection),
            model_id: Some(model),
            tool_mode: None,
            provider_endpoint: None,
            picker_retention: None,
            reset_model_to_default: false,
        };
        match self.client.update_session(self.session_id, &request).await {
            Ok(response) => {
                self.apply_session_metadata(response.session);
                self.show_notice(if self.composer.input.is_empty() {
                    "Model selected. Type a message to begin."
                } else {
                    "Model selected. Press Enter to send your draft."
                });
            }
            Err(error) => {
                self.show_notice(format!(
                    "Could not apply the model to this chat: {error}. Your draft is still here."
                ));
            }
        }
    }
}
