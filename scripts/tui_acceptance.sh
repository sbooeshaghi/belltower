#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

free_port() {
  python3 - "$@" <<'PY'
import socket
sock = socket.socket()
sock.bind(("127.0.0.1", 0))
print(sock.getsockname()[1])
sock.close()
PY
}

wait_for_url() {
  local url="$1"
  local label="$2"
  for _ in $(seq 1 240); do
    if curl -fsS "$url" >/dev/null 2>&1; then
      return 0
    fi
    sleep 0.25
  done
  printf 'Timed out waiting for %s at %s\n' "$label" "$url" >&2
  return 1
}

capture_tmux() {
  local session="$1"
  tmux capture-pane -t "$session" -p -S -
}

# tmux can resize its grid before updating the PTY. A key sent in between
# is handled at the old dimensions and can mask a missing resize event.
wait_for_pty_size() {
  local tty
  tty=$(tmux display-message -p -t "$1" '#{pane_tty}')
  for _ in $(seq 1 100); do
    if [[ "$(stty size < "$tty")" == "$2 $3" ]]; then
      return 0
    fi
    sleep 0.05
  done
  printf 'PTY never received size %s x %s\n' "$2" "$3" >&2
  return 1
}

wait_for_pane_text() {
  local session="$1"
  local needle="$2"
  for _ in $(seq 1 120); do
    if capture_tmux "$session" | grep -Fq "$needle"; then
      return 0
    fi
    sleep 0.25
  done
  printf 'Timed out waiting for pane text: %s\n' "$needle" >&2
  capture_tmux "$session" >&2 || true
  return 1
}

wait_for_pane_text_any() {
  local session="$1"
  shift
  local pane
  local needle
  for _ in $(seq 1 120); do
    pane="$(capture_tmux "$session")"
    for needle in "$@"; do
      if grep -Fq "$needle" <<<"$pane"; then
        return 0
      fi
    done
    sleep 0.25
  done
  printf 'Timed out waiting for pane text matching any expected value:\n' >&2
  printf '  %s\n' "$@" >&2
  capture_tmux "$session" >&2 || true
  return 1
}

wait_for_provider_hold() {
  # A local echo in the composer can precede the server claiming the turn.
  local log="$1" prompt="$2"
  for _ in $(seq 1 200); do
    if grep -Fq "holding $prompt" "$log"; then
      return 0
    fi
    sleep 0.05
  done
  printf 'The provider never received %s.\n' "$prompt" >&2
  return 1
}

send_line() {
  local session="$1"
  local text="$2"
  tmux send-keys -t "$session" -l "$text"
  tmux send-keys -t "$session" Enter
}

run_tmux_smoke() {
  if ! command -v tmux >/dev/null 2>&1; then
    printf 'ERROR: TUI tmux acceptance was requested but tmux is not installed.\n' >&2
    return 1
  fi

  tui_acceptance_bins="$(mktemp -d "${TMPDIR:-/tmp}/belltower-tui-bins.XXXXXX")"
  trap 'rm -rf "$tui_acceptance_bins"' EXIT
  python3 scripts/build_acceptance_binaries.py "$tui_acceptance_bins"
  BT_SERVER_BIN="$tui_acceptance_bins/bt-server" python3 deploy/routed-host/with_account.py \
    bash "$root/scripts/tui_acceptance.sh" signed-tmux
}

run_signed_tmux() {
  # Isolate tmux from the operator's sockets, environment and existing sessions.
  unset TMUX
  local turns="${BELLTOWER_TUI_ACCEPTANCE_TURNS:-12}"
  local temp_dir
  # tmux appends /tmux-<uid>/default. A macOS TMPDIR can exhaust the
  # Unix socket path limit before the first terminal has even opened.
  temp_dir="$(mktemp -d /tmp/bt-tui.XXXXXXXX)"
  local config_dir="$temp_dir/config"
  local mock_port_file="$temp_dir/mock-provider.port"
  local mock_log="$temp_dir/mock-provider.log"
  local server_log="$temp_dir/bt-server.log"
  local tmux_session="bt-tui-acceptance-$$"
  local mock_pid=""
  local server_pid=""

  # Mirror teardown state into script-scoped variables so the EXIT trap handles
  # early returns and normal completion through the same exact-resource path.
  tui_acceptance_temp_dir="$temp_dir"
  tui_acceptance_tmux_session="$tmux_session"
  tui_acceptance_mock_pid=""
  tui_acceptance_server_pid=""

  cleanup() {
    if [[ -n "${tui_acceptance_tmux_session:-}" ]]; then
      tmux kill-session -t "$tui_acceptance_tmux_session" >/dev/null 2>&1 || true
    fi
    if [[ -n "${tui_acceptance_server_pid:-}" ]]; then
      kill "$tui_acceptance_server_pid" >/dev/null 2>&1 || true
      wait "$tui_acceptance_server_pid" 2>/dev/null || true
    fi
    if [[ -n "${tui_acceptance_mock_pid:-}" ]]; then
      kill "$tui_acceptance_mock_pid" >/dev/null 2>&1 || true
      wait "$tui_acceptance_mock_pid" 2>/dev/null || true
    fi
    if [[ -n "${tui_acceptance_temp_dir:-}" ]]; then
      rm -rf "$tui_acceptance_temp_dir"
    fi
  }
  trap cleanup EXIT

  export TMUX_TMPDIR="$temp_dir"
  ln -s "$BT_SERVER_BIN" "$temp_dir/bt-server"
  ln -s "$(dirname "$BT_SERVER_BIN")/bt-tui" "$temp_dir/bt-tui"
  mkdir -p "$config_dir"
  python3 scripts/tui_mock_provider.py --port-file "$mock_port_file" >"$mock_log" 2>&1 &
  mock_pid="$!"
  tui_acceptance_mock_pid="$mock_pid"
  for _ in $(seq 1 80); do
    [[ -s "$mock_port_file" ]] && break
    sleep 0.1
  done
  if [[ ! -s "$mock_port_file" ]]; then
    printf 'Mock provider did not publish a port.\n' >&2
    cat "$mock_log" >&2 || true
    return 1
  fi
  local mock_port
  mock_port="$(cat "$mock_port_file")"
  wait_for_url "http://127.0.0.1:${mock_port}/v1/models" "mock provider"

  local server_port
  server_port="$(free_port)"
  cat >"$config_dir/config.toml" <<EOF
[defaults]
default_connection = "local"

[context]
summary_connection = "local"

[models.backends.ollama]
base_url = "http://127.0.0.1:${mock_port}"

[models.backends.lm_studio]
enabled = false

[models.backends.llama_cpp]
enabled = false

[connections.local]
provider = "openai-compatible"
base_url = "http://127.0.0.1:${mock_port}/v1"
default_model = "bt-tui-mock"
auth_sources = []
model_fallbacks = ["bt-tui-mock", "bt-tui-mock-alt"]
discoverable_model_selectors = [{ kind = "exact", value = "bt-tui-mock" }, { kind = "exact", value = "bt-tui-mock-alt" }]
EOF

  BELLTOWER_CONFIG_DIR="$config_dir" BELLTOWER_TRUSTED_NATIVE=1 \
    "$temp_dir/bt-server" \
      --host 127.0.0.1 \
      --connection local \
      --port "$server_port" \
      --database "$temp_dir/belltower.sqlite" >"$server_log" 2>&1 &
  server_pid="$!"
  tui_acceptance_server_pid="$server_pid"
  if ! wait_for_url "http://127.0.0.1:${server_port}/health" "bt-server"; then
    printf '\n==> bt-server log\n' >&2
    cat "$server_log" >&2 || true
    return 1
  fi

  tmux new-session -d -s "$tmux_session" -x 100 -y 30
  send_line "$tmux_session" "printf 'pre-chat-%s\n' sentinel; seq 1 40"
  tmux send-keys -t "$tmux_session" \
    "cd \"$root\" && BELLTOWER_CONFIG_DIR=\"$config_dir\" \"$temp_dir/bt-tui\" --server \"http://127.0.0.1:${server_port}/\" chat --project-root \"$temp_dir\" --connection local" \
    Enter

  wait_for_pane_text "$tmux_session" "/ menu"
  wait_for_pane_text "$tmux_session" "Ask a question"

  tmux resize-window -t "$tmux_session" -y 12
  wait_for_pty_size "$tmux_session" 12 100
  tmux send-keys -t "$tmux_session" -l "resize-draft"
  wait_for_pane_text "$tmux_session" "› resize-draft"
  tmux resize-window -t "$tmux_session" -x 58
  wait_for_pty_size "$tmux_session" 12 58
  tmux send-keys -t "$tmux_session" -l " kept"
  wait_for_pane_text "$tmux_session" "› resize-draft kept"
  tmux resize-window -t "$tmux_session" -x 100 -y 30
  wait_for_pty_size "$tmux_session" 30 100
  tmux send-keys -t "$tmux_session" C-u
  wait_for_pane_text "$tmux_session" "Ask a question"
  wait_for_pane_text "$tmux_session" "pre-chat-sentinel"

  tmux send-keys -t "$tmux_session" -l "?"
  wait_for_pane_text "$tmux_session" "Keyboard shortcuts"
  tmux send-keys -t "$tmux_session" Escape
  wait_for_pane_text "$tmux_session" "/ menu"

  tmux send-keys -t "$tmux_session" -l "/"
  wait_for_pane_text "$tmux_session" "Choose a model for this chat"
  tmux send-keys -t "$tmux_session" Enter
  wait_for_pane_text "$tmux_session" "› /model"
  wait_for_pane_text_any "$tmux_session" "Current session model" "Configured default for local"
  tmux send-keys -t "$tmux_session" Escape
  wait_for_pane_text "$tmux_session" "Ask a question"

  tmux send-keys -t "$tmux_session" -l "first-unsent-draft [1,2]?"
  wait_for_pane_text "$tmux_session" "› first-unsent-draft [1,2]?"
  tmux send-keys -t "$tmux_session" C-o
  wait_for_pane_text "$tmux_session" "Choose a model for this chat"
  tmux send-keys -t "$tmux_session" Escape
  wait_for_pane_text "$tmux_session" "› first-unsent-draft [1,2]?"
  tmux send-keys -t "$tmux_session" C-t
  wait_for_pane_text "$tmux_session" "Ask a question"
  if capture_tmux "$tmux_session" | grep -Fq "first-unsent-draft"; then
    printf 'First session draft leaked into the new session.\n' >&2
    return 1
  fi
  tmux send-keys -t "$tmux_session" -l "second-unsent-draft"
  wait_for_pane_text "$tmux_session" "› second-unsent-draft"
  tmux send-keys -t "$tmux_session" C-n
  wait_for_pane_text "$tmux_session" "› first-unsent-draft"
  tmux send-keys -t "$tmux_session" C-p
  wait_for_pane_text "$tmux_session" "› second-unsent-draft"
  tmux send-keys -t "$tmux_session" C-u
  wait_for_pane_text "$tmux_session" "Ask a question"
  BELLTOWER_CONFIG_DIR="$config_dir" "$temp_dir/bt-tui" \
    --server "http://127.0.0.1:${server_port}/" sessions list \
    | python3 -c 'import json, sys; assert not json.load(sys.stdin)["sessions"], "Drafts created session activity"'

  send_line "$tmux_session" "/doctor"
  wait_for_pane_text "$tmux_session" "Doctor server=ok"
  send_line "$tmux_session" "/use local bt-tui-mock"
  wait_for_pane_text "$tmux_session" "Using local (bt-tui-mock)"

  for index in $(seq 1 "$turns"); do
    send_line "$tmux_session" "long-session-turn-${index}"
    wait_for_pane_text "$tmux_session" "Mock response for long-session-turn-${index}"
  done

  send_line "$tmux_session" "cancel-hold-turn"
  wait_for_provider_hold "$mock_log" "cancel-hold-turn"
  tmux send-keys -t "$tmux_session" Escape
  wait_for_pane_text_any \
    "$tmux_session" \
    "Cancellation requested for the current turn" \
    "Turn cancelled" \
    "Session cancelled"
  sleep 2.2
  if capture_tmux "$tmux_session" | grep -Fq "late-cancel-output-must-not-appear"; then
    printf 'Cancelled provider output appeared in the TUI transcript.\n' >&2
    return 1
  fi

  send_line "$tmux_session" "steer-hold-turn"
  wait_for_provider_hold "$mock_log" "steer-hold-turn"
  send_line "$tmux_session" "/steer steer-follow-up-token"
  wait_for_pane_text "$tmux_session" "Steering the current turn"
  wait_for_pane_text "$tmux_session" "Initial steer turn completed"
  wait_for_pane_text "$tmux_session" "Steered follow-up completed"

  send_line "$tmux_session" "approval please"
  wait_for_pane_text "$tmux_session" "approval: shell"
  tmux send-keys -t "$tmux_session" Enter
  wait_for_pane_text "$tmux_session" "Use ↑/↓"
  tmux send-keys -t "$tmux_session" Down Enter
  wait_for_pane_text "$tmux_session" "Tool result recorded in history."

  send_line "$tmux_session" "/inspect session"
  wait_for_pane_text "$tmux_session" "Tool calls:"
  local transcript
  transcript="$(capture_tmux "$tmux_session")"
  for line in "I will run the approved check." "Tool result recorded in history."; do
    if [[ "$(grep -Fc "$line" <<< "$transcript")" != 1 ]]; then
      printf 'Expected one visible copy of: %s\n' "$line" >&2
      return 1
    fi
  done
  send_line "$tmux_session" "/compact"
  wait_for_pane_text_any \
    "$tmux_session" \
    "Compacted branch" \
    "No context reduction was recorded"
  send_line "$tmux_session" "/export jsonl"
  wait_for_pane_text "$tmux_session" "› /export jsonl"
  tmux send-keys -t "$tmux_session" -l "$temp_dir/session.jsonl"
  tmux send-keys -t "$tmux_session" Enter
  wait_for_pane_text "$tmux_session" "Export jsonl"

  python3 - "$temp_dir/session.jsonl" <<'PY'
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
events = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
assert "late-cancel-output-must-not-appear" not in path.read_text()
users = [
    event["payload"]["MessageAppended"]["message"]
    for event in events
    if "MessageAppended" in event["payload"]
    and event["payload"]["MessageAppended"]["message"]["role"] == "User"
]
subject = "0000-0000-0000-0001"
assert users and all(message.get("participant") == subject for message in users)
steers = [e for e in events if "SessionSteered" in e["payload"]]
assert len(steers) == 1 and steers[0]["attributes"]["user.id"] == subject
resolution = next(e["payload"]["SessionSteersResolved"] for e in events if "SessionSteersResolved" in e["payload"])
assert resolution["steer_event_ids"] == [steers[0]["event_id"]]
assert resolution["combined_message"] == "steer-follow-up-token"
approval = next(e["payload"]["ToolApprovalResolved"] for e in events if "ToolApprovalResolved" in e["payload"])
assert approval["resolution"]["decision"]["Approved"]["decided_by"] == subject

cancel_seq = next(
    event["seq_id"]
    for event in events
    if "SessionCancelled" in event["payload"]
    and event["payload"]["SessionCancelled"]["reason"] == "cancelled from bt-tui"
)
finished = [
    event
    for event in events
    if "TurnFinished" in event["payload"]
    and event["payload"]["TurnFinished"]["status"] == "cancelled"
    and event["seq_id"] > cancel_seq
]
assert len(finished) == 1, finished
turn_id = finished[0]["payload"]["TurnFinished"]["turn_id"]
assert sum(
    1
    for event in events
    if "TurnFinished" in event["payload"]
    and event["payload"]["TurnFinished"]["turn_id"] == turn_id
) == 1
assert not any(
    event.get("turn_id") == turn_id
    and event["seq_id"] > cancel_seq
    and "MessageAppended" in event["payload"]
    and event["payload"]["MessageAppended"]["message"]["role"] == "Assistant"
    for event in events
)
PY

  printf '\n==> TUI tmux acceptance captured pane\n'
  capture_tmux "$tmux_session" | tail -n 80

  # The launcher uses --local-setup when it hands its private server URL to bt-tui.
  local explicit_pane
  explicit_pane="$(tmux display-message -p -t "$tmux_session" '#{pane_id}')"
  local local_pane
  local_pane="$(tmux new-window -d -P -F '#{pane_id}' -t "$tmux_session" -n local-defaults \
    "cd \"$root\" && BELLTOWER_CONFIG_DIR=\"$config_dir\" \"$temp_dir/bt-tui\" --server \"http://127.0.0.1:${server_port}/\" chat --project-root \"$temp_dir\" --local-setup --no-setup")"
  wait_for_pane_text "$local_pane" "Ask a question"
  send_line "$local_pane" "/defaults use local bt-tui-mock-alt"
  wait_for_pane_text "$local_pane" "Saved defaults connection=local model=bt-tui-mock-alt"
  send_line "$local_pane" "model-selection-existing-chat"
  wait_for_pane_text "$local_pane" "Model bt-tui-mock received model-selection-existing-chat."
  send_line "$local_pane" "/new"
  wait_for_pane_text "$local_pane" "• New chat"
  send_line "$local_pane" "model-selection-new-local-chat"
  wait_for_pane_text "$local_pane" "Model bt-tui-mock-alt received model-selection-new-local-chat."

  send_line "$explicit_pane" "/new"
  wait_for_pane_text "$explicit_pane" "• New chat"
  send_line "$explicit_pane" "model-selection-new-explicit-server-chat"
  wait_for_pane_text "$explicit_pane" "Model bt-tui-mock received model-selection-new-explicit-server-chat."
  printf '\n==> TUI fresh chat model defaults passed\n'
}

case "${1:-tmux}" in
  signed-tmux)
    run_signed_tmux
    ;;
  tmux)
    run_tmux_smoke
    ;;
  *)
    printf 'Usage: %s [tmux]\n' "$0" >&2
    exit 2
    ;;
esac
