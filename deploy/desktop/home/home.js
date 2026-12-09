const el = id => document.getElementById(id);
const send = (action, value = "") => window.webkit.messageHandlers.desktop.postMessage({action, value});
let entries = [], info = {}, needsSignIn = false, opening = "";

window.showPage = next => {
  for (const name of ["home", "new", "join", "host"]) el(name + "-page").hidden = name !== next;
  el("error").hidden = true;
  if (next === "new") { el("create-form").reset(); el("name").focus(); }
  if (next === "join") { el("join-form").reset(); el("link").focus(); }
};
window.showError = message => { el("error").textContent = message; el("error").hidden = false; };
window.joinError = message => { window.showPage("join"); window.showError(message); };
function emptyState() {
  const signIn = needsSignIn && info.canResume;
  el("directory").hidden = !entries.length;
  el("previous").hidden = !info.canResume || (!signIn && (entries.length > 0 || info.local));
  el("previous").textContent = signIn ? "Sign in with ORCID" : "Open existing workspace";
  el("empty").hidden = entries.length > 0;
  el("empty").textContent = "Start on this Mac. No account needed.";
}
window.showDirectory = (next, signedOut = false) => {
  entries = next;
  needsSignIn = signedOut;
  window.renderWorkspaceRail(entries, "", true);
  const rows = entries.slice().sort((a, b) => (b.opened || 0) - (a.opened || 0));
  const rowFor = entry => {
    const row = document.createElement("button");
    row.type = "button"; row.className = "workspace-row";
    row.dataset.key = entry.key;
    row.setAttribute("aria-label", entry.name + ", owner " + entry.ownerName);
    row.onclick = () => send("switch", entry.key);
    const label = document.createElement("strong"); label.textContent = entry.name;
    const owner = document.createElement("span"); owner.className = "owner"; owner.textContent = entry.ownerName;
    const arrow = document.createElement("span"); arrow.className = "arrow"; arrow.textContent = "›"; arrow.setAttribute("aria-hidden", "true");
    const text = document.createElement("span"); text.append(label);
    if (entry.device) {
      const state = document.createElement("small");
      state.textContent = entry.sharing ? "Shared via OpenSci" : "Sharing off";
      text.append(state);
    }
    row.append(window.workspaceBadge(entry), text, owner, arrow);
    return row;
  };
  const list = el("workspace-list"); list.replaceChildren();
  for (const [device, label] of [[true,"On this Mac"], [false,"Joined"]]) {
    const group = rows.filter(entry => Boolean(entry.device) === device);
    if (!group.length) continue;
    const head = document.createElement("div"); head.className = "column-heads";
    for (const title of [label, "Owner"]) {
      const column = document.createElement("span"); column.textContent = title; head.append(column);
    }
    list.append(head, ...group.map(rowFor));
  }
  window.setOpening(opening);
  emptyState();
};
window.setOpening = key => {
  opening = key;
  window.setWorkspaceOpening(key);
  for (const row of el("workspace-list").children) {
    if (key && row.dataset.key === key) row.setAttribute("aria-busy", "true");
    else row.removeAttribute("aria-busy");
  }
  const entry = key && entries.find(item => item.key === key);
  el("opening-status").textContent = entry ? "Opening " + entry.name + "…" : "";
};
el("new-workspace").onclick = () => window.showPage("new");
el("join-workspace").onclick = () => window.showPage("join");
for (const button of document.querySelectorAll(".back")) button.onclick = () => send("home");
el("previous").onclick = () => send("resume");
el("create-form").onsubmit = event => {
  event.preventDefault();
  const name = el("name").value.trim();
  if (name) send("create", name);
  else { el("name").value = ""; el("name").reportValidity(); }
};
el("join-form").onsubmit = event => {
  event.preventDefault();
  const link = el("link").value.trim();
  el("link").value = ""; // An invitation is single-use.
  send("join", link);
};
const stages = {
  new: ["Start hosting", "Open Docker to host a workspace on this Mac."],
  existing: ["Start hosting", "Start or reconnect this Mac’s existing host."],
  external: ["Open workspace", "This Mac’s host is online."],
  local: ["Open workspace", "Workspaces are ready on this Mac."],
  preparing: ["Preparing…", "Preparing the workspace runtime. The first start may take several minutes."],
  connecting: ["Starting…", "Starting the workspace on this Mac."],
  approval: ["Approve with ORCID", "Match this code when you approve this Mac."],
  online: ["Open workspace", "This Mac’s host is online."],
  stopped: ["Start hosting", "Hosting is stopped. Your files and chats are saved."],
  error: ["Try again", "Could not start hosting."]
};
window.showHost = state => {
  info = state;
  const stage = info.stage, [label, detail] = stages[stage] || stages.error;
  el("status").textContent = info.message || detail;
  el("host").textContent = label;
  el("host").disabled = ["preparing","connecting"].includes(stage);
  el("create").disabled = false;
  el("code").hidden = stage !== "approval"; el("code").textContent = info.code || "";
  el("engine").hidden = !["new","stopped","error"].includes(stage);
  el("log").hidden = !["error","preparing"].includes(stage);
  el("stop").hidden = !info.managed || !["approval","online","connecting","local","error"].includes(stage);
  emptyState();
};
for (const id of ["stop","engine","log"]) el(id).onclick = () => send(id);
el("host").onclick = () => send(info.stage === "approval" ? "approve" : ["local","online","external"].includes(info.stage) ? "open" : "start");
window.showDirectory([]);
send("ready");
