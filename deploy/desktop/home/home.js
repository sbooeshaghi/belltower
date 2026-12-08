const el = (id) => document.getElementById(id);
const send = (action, value = "") =>
  window.webkit.messageHandlers.desktop.postMessage({ action, value });
let stage = "";
const states = {
  new: [
    "Start hosting",
    "This Mac runs the tools and keeps the workspace files and session traces.",
  ],
  existing: ["Open my workspace", "A workspace is already set up on this Mac."],
  external: [
    "Open my workspace",
    "Your existing host is serving this workspace.",
  ],
  preparing: [
    "Preparing runtime…",
    "Preparing the workspace runtime in Docker. A first installation can take several minutes.",
  ],
  connecting: ["Connecting…", "Connecting this Mac to OpenSci."],
  approval: [
    "Approve with ORCID",
    "Match this code when OpenSci asks you to approve this computer.",
  ],
  online: [
    "Open my workspace",
    "Invite collaborators from the workspace menu.",
  ],
  stopped: [
    "Start hosting",
    "The host is stopped. Its workspace files and traces are saved.",
  ],
  error: ["Try again", "Could not start hosting."],
};
window.showHost = (info) => {
  stage = info.stage;
  const [label, detail] = states[stage] || states.error;
  el("status").textContent = info.message || detail;
  el("host").textContent = label;
  el("host").disabled = ["preparing", "connecting"].includes(stage);
  const open = ["existing", "external", "online"].includes(stage);
  el("keys").hidden = !open;
  el("stop").hidden =
    !info.managed || !["approval", "online", "connecting"].includes(stage);
  el("indicator").textContent =
    stage === "online" || stage === "external" ? "Online" : "";
  el("indicator").hidden = !el("indicator").textContent;
  el("code").hidden = stage !== "approval";
  el("code").textContent = info.code || "";
  el("engine").hidden = !["new", "stopped", "error"].includes(stage);
  el("log").hidden = stage !== "error" && stage !== "preparing";
  el("recent").hidden = !info.recent;
  el("resume").hidden = stage !== "existing";
};
for (const id of ["stop", "engine", "log", "keys", "recent"])
  el(id).onclick = () => send(id);
el("resume").onclick = () => send("start");
el("host").onclick = () =>
  send(
    stage === "approval"
      ? "approve"
      : ["existing", "external", "online"].includes(stage)
        ? "open"
        : "start",
  );
el("join").onsubmit = (e) => {
  e.preventDefault();
  el("error").hidden = true;
  send("join", el("link").value.trim());
};
window.joinError = (message) => {
  el("error").textContent = message;
  el("error").hidden = false;
  el("link").focus();
};
send("ready");
