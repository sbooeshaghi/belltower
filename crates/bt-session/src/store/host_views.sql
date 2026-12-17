-- Read-only host directory contract. The gateway filters by its own access
-- database and can list stopped workers without interpreting journal events.
CREATE VIEW IF NOT EXISTS host_chat_directory AS
    SELECT s.session_id, COALESCE(t.title, s.display_name) AS display_name,
           s.updated_at, s.project_root,
           NOT EXISTS (SELECT 1 FROM events e WHERE e.session_id=s.session_id
                       AND e.event_kind='message.appended') AS empty
    FROM sessions s LEFT JOIN chat_titles t USING(session_id)
    WHERE s.parent_session_id IS NULL AND (s.display_name IS NOT NULL OR
          EXISTS (SELECT 1 FROM events e WHERE e.session_id=s.session_id));

CREATE VIEW IF NOT EXISTS host_message_activity AS
    SELECT e.session_id, e.seq_id, json_extract(m.content_json,'$.participant') AS participant
    FROM events e JOIN message_projection m USING(event_id)
    WHERE e.event_kind='message.appended' AND m.role='User';
