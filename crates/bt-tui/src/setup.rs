//! Run host setup from an interactive chat without submitting or clearing its draft.
use super::*;

#[derive(Default)]
pub(super) struct ChatSetup {
    pub local: bool,
    pub active: bool,
    pub requested: Option<&'static str>,
    checked: Option<(ConnectionId, Option<String>)>,
}

pub(super) fn run(section: &str) -> Result<Option<(ConnectionId, String)>, Box<dyn Error>> {
    // Leave stdin and stdout attached to the user's terminal for prompts and masked secrets.
    let result = tempfile::NamedTempFile::new()?;
    let launcher = std::env::current_exe()?
        .with_file_name(format!("belltower{}", std::env::consts::EXE_SUFFIX));
    let mut command = std::process::Command::new(launcher);
    command
        .arg("setup")
        .env("BELLTOWER_CHAT_SETUP_RESULT", result.path());
    if !section.is_empty() {
        command.arg(section);
    }
    if !command.status()?.success() {
        return Err("Use /setup to try again".into());
    }
    if result.as_file().metadata()?.len() == 0 {
        return Ok(None);
    }
    Ok(Some(serde_json::from_reader(result.as_file())?))
}

impl ChatApp {
    pub(super) fn request_setup(&mut self, section: &'static str) {
        if self.setup.local {
            self.setup.requested = Some(section);
        } else {
            self.show_notice(
                "Open Settings on the workspace host to configure its providers and remote access.",
            );
        }
    }

    pub(super) async fn model_ready_to_send(&mut self) -> bool {
        let selection = (self.connection_id.clone(), self.connection_model.clone());
        if !self.setup.active || self.setup.checked.as_ref() == Some(&selection) {
            return true;
        }
        let inventory = self
            .client
            .connection_model_inventory(&self.connection_id)
            .await;
        let inventory = match inventory {
            Ok(response) => response
                .connections
                .into_iter()
                .find(|c| c.connection_id == self.connection_id),
            Err(error) => {
                self.show_notice(format!("Could not reach the model provider settings: {error}. Your message is still here."));
                return false;
            }
        };
        if let Some(inventory) = inventory
            && (inventory.is_ready()
                || (inventory.probe_ready
                    && inventory.readiness_state
                        == bt_core::ConnectionReadinessState::ConfiguredModelUnavailable
                    && inventory
                        .models
                        .iter()
                        .any(|model| self.connection_model.as_ref() == Some(&model.model_id))))
        {
            self.setup.checked = Some(selection);
            return true;
        }
        self.show_notice("A model provider is needed for this message. Your draft is saved here.");
        self.request_setup("model");
        false
    }

    /// Apply this invocation's explicit choice before accepting another Enter in the composer.
    pub(super) async fn finish_setup(
        &mut self,
        selection: Result<Option<(ConnectionId, String)>, String>,
    ) {
        self.setup.checked = None;
        let selection = match selection {
            Ok(choice) => choice,
            Err(error) => {
                self.show_notice(format!("Setup closed: {error}. Your draft is still here."));
                return;
            }
        };
        if let Some((connection, model)) = selection {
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
                Ok(response) => self.apply_session_metadata(response.session),
                Err(error) => {
                    self.show_notice(format!(
                        "Could not apply the model to this chat: {error}. Your draft is still here."
                    ));
                    return;
                }
            }
        }
        if !self.composer.input.is_empty() {
            self.show_notice("Your draft is ready to edit or send.");
        }
    }
}
