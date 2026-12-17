-- Read dispatch and restart state after the local workspace fork. Historical
-- inspection and export read the unfiltered tables.
CREATE VIEW IF NOT EXISTS controller_events AS
    SELECT e.* FROM events e WHERE NOT EXISTS (SELECT 1 FROM workspace_fork_boundary b
        WHERE b.session_id=e.session_id AND e.seq_id<=b.seq_id);
CREATE VIEW IF NOT EXISTS controller_mailbox AS
    SELECT p.* FROM related_session_message_projection p WHERE NOT EXISTS (SELECT 1 FROM workspace_fork_boundary b
        WHERE b.session_id=p.session_id AND coalesce(p.source_seq,0)<=b.seq_id);
CREATE VIEW IF NOT EXISTS controller_approvals AS
    SELECT p.* FROM approval_projection p WHERE NOT EXISTS (SELECT 1 FROM workspace_fork_boundary b
        WHERE b.session_id=p.session_id AND coalesce(p.requested_seq_id,0)<=b.seq_id);
CREATE VIEW IF NOT EXISTS controller_tools AS
    SELECT p.* FROM tool_run_projection p WHERE NOT EXISTS (SELECT 1 FROM workspace_fork_boundary b
        WHERE b.session_id=p.session_id AND coalesce(p.requested_seq_id,0)<=b.seq_id);
CREATE VIEW IF NOT EXISTS controller_queue AS
    SELECT p.* FROM queued_message_projection p WHERE NOT EXISTS (SELECT 1 FROM workspace_fork_boundary b
        WHERE b.session_id=p.session_id AND coalesce(p.source_seq,0)<=b.seq_id);
CREATE VIEW IF NOT EXISTS controller_steers AS
    SELECT p.* FROM steer_projection p WHERE NOT EXISTS (SELECT 1 FROM workspace_fork_boundary b
        WHERE b.session_id=p.session_id AND coalesce(p.source_seq,0)<=b.seq_id);
