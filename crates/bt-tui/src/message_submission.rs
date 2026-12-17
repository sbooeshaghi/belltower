//! A transport failure cannot tell us whether the host admitted the message.
use super::*;

#[derive(Debug)]
pub(super) struct SubmissionResult {
    message_id: bt_core::MessageId,
    response: Result<SendMessageResponse, bt_client::ClientError>,
}

impl ChatApp {
    pub(super) fn start_send_text(&mut self, text: String) {
        let session_id = self.session_id;
        let branch_id = self.branch_id;
        let preview = truncate_detail(&text);
        let retry = self
            .unconfirmed_messages
            .values()
            .find(|(session, request)| {
                *session == session_id
                    && request.branch_id == branch_id
                    && request.message.text_parts().eq([text.as_str()])
            });
        // Repeated Enter must not race another POST of this ID. A stream
        // event can clear the optimistic ID before the HTTP task completes.
        if let Some((_, request)) = retry {
            let id = request.message.message_id;
            if self.pending_send_message_id == Some(id)
                || self
                    .pending_message_submissions
                    .iter()
                    .any(|pending| pending.message_id == id)
            {
                self.show_notice("Waiting for confirmation of this message.");
                return;
            }
        }
        // A receipt for work already dispatched need not produce another
        // stream event. Never start an optimistic turn for a retry.
        let background = retry.is_some()
            || self.turn_is_busy()
            || self.active_turn.live
            || self.cancel_requested;
        let request = match retry {
            Some((_, request)) => request.clone(),
            None => {
                let request = SendMessageRequest {
                    branch_id,
                    message: Message::text(Role::User, text),
                };
                // Keep the request through retries and session switches, even
                // if the in-flight HTTP task is cancelled before it replies.
                self.unconfirmed_messages
                    .insert(request.message.message_id, (session_id, request.clone()));
                request
            }
        };
        let message_id = request.message.message_id;
        let client = self.client.clone();
        let send = async move {
            SubmissionResult {
                message_id,
                response: client.send_message(session_id, &request).await,
            }
        };
        if background {
            self.pending_message_submissions
                .push_back(PendingMessageSubmission {
                    message_id,
                    branch_id,
                    preview,
                    handle: tokio::spawn(send),
                });
            return;
        }
        self.pending_shell_command = None;
        self.mark_live_turn_start();
        self.active_turn.live = true;
        self.active_turn.pending_user_message_id = Some(message_id);
        self.set_task_status(
            "Working",
            Some(format!(
                "{} ({})",
                self.connection_id,
                self.effective_model()
            )),
        );
        self.pending_send = Some(tokio::spawn(async move {
            Ok(PendingSendCompletion::MessageSubmitted(send.await))
        }));
        self.pending_send_started_at = Some(Instant::now());
        self.pending_send_message_id = Some(message_id);
    }

    pub(super) fn finish_submission(
        &mut self,
        result: SubmissionResult,
    ) -> Option<Result<SendMessageResponse, String>> {
        let id = result.message_id;
        let (session_id, request) = self.unconfirmed_messages.get(&id)?;
        let error = match result.response {
            Ok(response) => {
                self.unconfirmed_messages.remove(&id);
                return Some(Ok(response));
            }
            Err(error) => error,
        };
        let dropped = error.code() == Some("message_dropped");
        let current = self.session_id == *session_id && self.branch_id == request.branch_id;
        let text = request
            .message
            .text_parts()
            .next()
            .unwrap_or_default()
            .to_owned();
        if dropped {
            self.unconfirmed_messages.remove(&id);
        }
        if !current {
            return Some(Err(format!(
                "Message on another branch was not confirmed. {error}"
            )));
        }
        if self.messages.iter().any(|message| message.message_id == id) {
            self.unconfirmed_messages.remove(&id);
            return Some(Err("Message recorded. The host's reply was lost.".into()));
        }
        let draft = self
            .bottom_shell
            .chat_before_question
            .as_mut()
            .or(self.bottom_shell.menu_draft.as_mut())
            .unwrap_or(&mut self.composer);
        let restore = if draft.input.is_empty() {
            draft.input = text;
            draft.cursor = draft.input.len();
            if !self.pending_approvals.is_empty() {
                self.bottom_shell.prompt_selection = None;
            }
            "Draft restored."
        } else {
            draft.kill_buffer = text;
            "Ctrl+Y inserts the previous message in chat."
        };
        Some(Err(if dropped {
            format!("The queued message was dropped. {restore} Send again to start a new request.")
        } else {
            format!("Delivery unconfirmed. {restore} Send the same text here to retry. {error}")
        }))
    }
}
