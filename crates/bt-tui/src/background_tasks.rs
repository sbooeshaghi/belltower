use super::*;
use tokio::sync::mpsc::error::TryRecvError;

impl ChatApp {
    pub(super) async fn poll_background(&mut self) -> Result<(), Box<dyn Error>> {
        self.poll_event_stream_background().await;
        self.poll_send_completion().await?;
        self.poll_message_submission_completion().await?;
        // A failed queue read must not strand a draft on disconnect.
        if self.pending_session_load.is_none() {
            self.refresh_queue_cache(false).await?;
        }
        self.poll_session_load_completion().await?;
        self.poll_command_completion().await?;
        self.poll_approval_completion().await?;
        Ok(())
    }

    async fn poll_event_stream_background(&mut self) {
        if self.pending_session_load.is_none() {
            self.ensure_event_stream();
        }

        // Keep keyboard input responsive during large replays.
        for _ in 0..EVENT_STREAM_CAPACITY {
            let Some(stream) = self.event_stream.as_mut() else {
                break;
            };
            match stream.events.try_recv() {
                Ok(event) => {
                    if event.seq_id > self.last_event_id {
                        self.stream_retry_attempt = 0;
                    }
                    self.apply_stream_event(event);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let stream = self.event_stream.take().expect("polled an open stream");
                    match stream.task.await {
                        Ok(Ok(())) => {}
                        Ok(Err(message)) => self.show_error(message),
                        Err(error) => self.show_error(format!("event stream task failed: {error}")),
                    }
                    self.schedule_stream_retry();
                    break;
                }
            }
        }
    }

    async fn poll_session_load_completion(&mut self) -> Result<(), Box<dyn Error>> {
        if !self
            .pending_session_load
            .as_ref()
            .is_some_and(|handle| handle.is_finished())
        {
            return Ok(());
        }

        let handle = self
            .pending_session_load
            .take()
            .expect("pending session load exists");
        match handle.await {
            Ok(Ok(loaded)) => {
                self.apply_loaded_session(loaded, "Resumed").await?;
            }
            Ok(Err(error)) => {
                self.pending_resume_command_raw_input = None;
                self.show_error(format!("session switch failed: {error}"));
                self.status = format!("Ready. {} messages loaded.", self.messages.len());
                self.ensure_event_stream();
            }
            Err(error) => {
                self.pending_resume_command_raw_input = None;
                self.show_error(format!("session switch task failed: {error}"));
                self.status = format!("Ready. {} messages loaded.", self.messages.len());
                self.ensure_event_stream();
            }
        }

        Ok(())
    }

    pub(super) async fn poll_send_completion(&mut self) -> Result<(), Box<dyn Error>> {
        if !self
            .pending_send
            .as_ref()
            .is_some_and(|handle| handle.is_finished())
        {
            return Ok(());
        }

        let handle = self.pending_send.take().expect("pending send exists");
        self.pending_send_started_at = None;
        let was_shell_command = self.pending_shell_command.take().is_some();

        let outcome = match handle.await {
            Ok(Ok(PendingSendCompletion::MessageSubmitted(result))) => {
                match self.finish_submission(result) {
                    None => return Ok(()),
                    Some(Ok(response)) => {
                        return self
                            .apply_message_submission_outcome(response, None, true)
                            .await;
                    }
                    Some(Err(message)) => Err(message),
                }
            }
            Ok(Ok(PendingSendCompletion::Ack)) => Ok(()),
            Ok(Err(error)) => Err(format!("send failed: {error}")),
            Err(error) => Err(format!("send task failed: {error}")),
        };
        match outcome {
            Ok(()) => {
                self.status = format!("Ready. {} messages loaded.", self.messages.len());
                if self.last_metadata_refresh.elapsed() >= METADATA_REFRESH_INTERVAL {
                    self.refresh_metadata().await?;
                }
                if was_shell_command {
                    self.active_turn.live = false;
                    self.clear_live_turn_boundary();
                    self.clear_live_turn_items();
                    if let Some(inspection) = self.queue_inspection.as_mut()
                        && matches!(inspection.runtime_state, SessionRuntimeState::Working)
                        && !inspection.cancel_requested
                        && inspection.pending_steer_count == 0
                        && inspection.queued_messages.is_empty()
                        && inspection.pending_approvals.is_empty()
                        && inspection.pending_inputs.is_empty()
                    {
                        inspection.runtime_state = SessionRuntimeState::Idle;
                    }
                    self.request_queue_refresh_now();
                } else if self.cancel_requested {
                    self.cancel_requested = false;
                    self.show_notice("Turn cancelled.");
                } else if !self.active_turn.live && !self.runtime_busy_for_controls() {
                    self.clear_task_status();
                }
            }
            Err(message) => {
                // An acknowledgement can fail after the journal already
                // delivered the user's message and part of the model reply.
                if self.active_turn.pending_user_message_id.is_some()
                    || was_shell_command
                    || !self.pending_inputs.is_empty()
                {
                    self.active_turn.live = false;
                    self.clear_live_turn_items();
                    self.remove_optimistic_user_message();
                    self.clear_task_status();
                }
                self.cancel_requested = false;
                self.show_error(message);
                self.request_transcript_refresh(None);
            }
        }

        Ok(())
    }

    pub(super) async fn poll_message_submission_completion(
        &mut self,
    ) -> Result<(), Box<dyn Error>> {
        let mut remaining = VecDeque::new();
        while let Some(pending) = self.pending_message_submissions.pop_front() {
            if !pending.handle.is_finished() {
                remaining.push_back(pending);
                continue;
            }

            let PendingMessageSubmission {
                preview, handle, ..
            } = pending;
            match handle.await {
                Ok(result) => {
                    let optimistic =
                        self.active_turn.pending_user_message_id == Some(result.message_id);
                    match self.finish_submission(result) {
                        Some(Ok(response)) => {
                            self.apply_message_submission_outcome(
                                response,
                                Some(&preview),
                                optimistic,
                            )
                            .await?
                        }
                        Some(Err(message)) => self.show_error(message),
                        None => {}
                    }
                }
                Err(error) => {
                    self.show_error(format!(
                        "message submission task failed for `{preview}`: {error}"
                    ));
                }
            }
        }
        self.pending_message_submissions = remaining;
        Ok(())
    }

    pub(super) async fn apply_message_submission_outcome(
        &mut self,
        response: SendMessageResponse,
        preview: Option<&str>,
        optimistic: bool,
    ) -> Result<(), Box<dyn Error>> {
        self.request_queue_refresh();
        if response.session_id != self.session_id || response.branch_id != self.branch_id {
            return Ok(());
        }
        self.status = format!("Ready. {} messages loaded.", self.messages.len());
        if self.last_metadata_refresh.elapsed() >= METADATA_REFRESH_INTERVAL {
            self.refresh_metadata().await?;
        }

        match response.outcome {
            SendMessageOutcome::Dispatched => {
                if self.cancel_requested {
                    self.cancel_requested = false;
                    self.show_notice("Turn cancelled.");
                } else if let Some(preview) = preview {
                    self.show_notice(format!("Submitted `{preview}`."));
                }
            }
            SendMessageOutcome::Queued { position } => {
                if optimistic {
                    self.active_turn.live = false;
                    self.clear_live_turn_boundary();
                    self.clear_live_turn_items();
                    self.remove_optimistic_user_message();
                    self.clear_task_status();
                }
                let _ = preview;
                let _ = position;
            }
        }

        Ok(())
    }

    async fn poll_approval_completion(&mut self) -> Result<(), Box<dyn Error>> {
        if !self
            .pending_approval
            .as_ref()
            .is_some_and(|handle| handle.is_finished())
        {
            return Ok(());
        }

        let handle = self
            .pending_approval
            .take()
            .expect("pending approval exists");
        self.pending_approval_started_at = None;
        let action = self.pending_approval_context.take();

        match handle.await {
            Ok(Ok(())) => {
                self.request_queue_refresh();
                if self.last_metadata_refresh.elapsed() >= METADATA_REFRESH_INTERVAL {
                    self.refresh_metadata().await?;
                }
            }
            Ok(Err(error)) => {
                self.active_turn.live = false;
                self.clear_live_turn_items();
                self.restore_pending_tool_after_failed_approval(action.as_ref());
                self.clear_task_status();
                self.show_error(format!("approval failed: {error}"));
            }
            Err(error) => {
                self.active_turn.live = false;
                self.clear_live_turn_items();
                self.restore_pending_tool_after_failed_approval(action.as_ref());
                self.clear_task_status();
                self.show_error(format!("approval task failed: {error}"));
            }
        }

        Ok(())
    }

    fn restore_pending_tool_after_failed_approval(
        &mut self,
        action: Option<&PendingApprovalAction>,
    ) {
        if let Some(action) = action {
            self.resolving_tools.remove(&action.pending.call_id);
            self.upsert_pending_tool(
                action.pending.call_id.clone(),
                action.pending.tool_name.clone(),
                action.pending.detail.clone(),
            );
        }
    }
}
