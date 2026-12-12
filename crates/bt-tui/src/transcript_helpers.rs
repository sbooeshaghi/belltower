use super::*;

pub(crate) fn operator_command_print_key(command: &RecordedOperatorCommand) -> String {
    format!(
        "command:{:?}:{}:{}:{}:{}",
        command.seq_id,
        command.occurred_at.unix_timestamp_nanos(),
        command.command_type,
        command.raw_input,
        command.output
    )
}

pub(crate) fn message_text_content(message: &Message, role: Role) -> Option<String> {
    if message.role != role {
        return None;
    }

    let actual = message
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.trim_end_matches(['\n', '\r'])),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    (!actual.is_empty()).then_some(actual)
}

pub(crate) fn normalized_error_signature(message: &str) -> String {
    let mut current = message.trim();
    loop {
        let lower = current.to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("send failed: ")
            .map(|_| &current["send failed: ".len()..])
            .or_else(|| {
                lower
                    .strip_prefix("send task failed: ")
                    .map(|_| &current["send task failed: ".len()..])
            })
            .or_else(|| {
                lower
                    .strip_prefix("background update failed: ")
                    .map(|_| &current["background update failed: ".len()..])
            })
        {
            current = rest.trim();
            continue;
        }

        let Some(wrapper_end) = lower.find(": ") else {
            break;
        };
        let prefix = &lower[..wrapper_end];
        if prefix.contains("error") || prefix.contains("failed") {
            current = current[wrapper_end + 2..].trim();
            continue;
        }
        break;
    }

    current
        .trim_end_matches(" [retryable]")
        .trim()
        .to_ascii_lowercase()
}

pub(crate) fn errors_look_equivalent(existing: &str, incoming: &str) -> bool {
    let existing = normalized_error_signature(existing);
    let incoming = normalized_error_signature(incoming);
    existing == incoming || existing.contains(&incoming) || incoming.contains(&existing)
}
