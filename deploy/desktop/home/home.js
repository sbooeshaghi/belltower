const el = id => document.getElementById(id);
const send = (action, value = "", extra = {}) => window.webkit.messageHandlers.desktop.postMessage({action, value, ...extra});
let entries = [], info = {}, needsSignIn = false, opening = "";
let autoOpen = true, preferred = "", joinedReady = false;
let requestingDefault = false, formOrigin = "home";
let hosts = [];

function stayOnHome() {
  autoOpen = false;
  if (requestingDefault || opening) send("stay");
  requestingDefault = false;
}

function openDefault() {
  if (!autoOpen || opening || !info.stage || el("home-page").hidden) return;
  const available = entries.filter(row => row.device ? info.local :
    joinedReady && !hosts.some(host => host.route === row.route && !host.online));
  const entry = available.find(row => row.key === preferred) || available[0];
  if (!entry) return;
  autoOpen = false;
  requestingDefault = true;
  send("compose",entry.key);
}
window.showPage = (next, automatic = false, key = "") => {
  if (next === "new" || next === "join") {
    formOrigin = el("directory-page").hidden ? "home" : "directory";
    el(next+"-page").querySelector(".back").textContent = formOrigin === "directory" ? "← Workspaces" : "← Home";
  }
  const settings = next === "directory" || next === "host";
  el("home-settings-nav").hidden = !settings;
  for (const button of el("home-settings-nav").querySelectorAll("[data-page]")) {
    if (button.dataset.page === next) button.setAttribute("aria-current","page"); else button.removeAttribute("aria-current");
  }
  autoOpen = next === "home" && automatic && !el("home-note").value;
  requestingDefault = false;
  preferred = key;
  for (const name of ["home", "directory", "new", "join", "host"]) el(name + "-page").hidden = name !== next;
  el("error").hidden = true;
  if (settings) el(next === "directory" ? "workspaces-title" : "host-title").focus({preventScroll:true});
  if (next === "new") {
    el("create-form").reset(); el("name").focus();
    el("create").textContent = el("home-note").value ? "Create and review draft" : "Create workspace";
  }
  if (next === "join") { el("join-form").reset(); el("link").focus(); }
  if (next === "home") { el("home-note").focus({preventScroll:true}); openDefault(); }
};
window.completeLocalDraft = text => { if (el("home-note").value === text) el("home-note").value = ""; };
window.showError = message => { el("error").textContent = message; el("error").hidden = false; };
window.joinError = message => { window.showPage("join"); window.showError(message); };
function emptyState() {
  el("directory").hidden = !entries.length;
  el("previous").hidden = needsSignIn || !info.canResume || entries.length > 0 || Boolean(info.local);
  el("empty").hidden = entries.length > 0 || hosts.length > 0;
  el("empty").textContent = "Start on this Mac. No account needed.";
}
window.showDirectory = (next, signedOut = false, verifiedJoined = false, owned = []) => {
  hosts = owned;
  entries = next.slice().sort((a, b) => (b.opened || 0) - (a.opened || 0));
  needsSignIn = signedOut;
  joinedReady = verifiedJoined;
  const selector = el("home-destination");
  selector.replaceChildren(new Option("This Mac",""));
  for (const row of entries.filter(row => row.device || !hosts.some(host => host.route === row.route)))
    selector.append(new Option(row.name+" · "+row.ownerName,row.key));
  for (const host of hosts.filter(h => !entries.some(e => e.device && e.route === h.route))) {
    const group = document.createElement('optgroup'); group.label = host.name;
    const known = entries.filter(row => row.route === host.route);
    if (known.length && host.online) {
      for (const row of known) group.append(new Option(row.name,row.key));
    } else group.append(new Option(host.online ? 'Open workspace' : 'Offline',host.route));
    selector.append(group);
  }
  if (signedOut) selector.append(new Option('Sign in to find your hosts…','signin'));
  selector.append(new Option("Join via link…","join"),new Option("New workspace…","new"),new Option("All workspaces…","directory"));
  el('remote-account').hidden = !signedOut;
  el('home-signin').hidden = !signedOut;
  const machines = el('owned-hosts');
  machines.replaceChildren();
  if (hosts.length) {
    const heading = document.createElement('h2'); heading.textContent = 'Remote hosts'; machines.append(heading);
  }
  for (const host of hosts) {
    const button = document.createElement('button'); button.type = 'button';
    button.className = 'workspace-row host-row';
    const name = document.createElement('span'), state = document.createElement('small');
    name.textContent = host.name; state.textContent = host.online ? 'Online' : 'Offline';
    button.append(name,state); button.disabled = !host.online;
    button.onclick = () => send('ownedHost',host.route); machines.append(button);
  }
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
    row.append(text, owner, arrow);
    return row;
  };
  const list = el("workspace-list"); list.replaceChildren();
  for (const [device, label] of [[true,"On this Mac"], [false,"Joined"]]) {
    const group = entries.filter(entry => Boolean(entry.device) === device);
    if (!group.length) continue;
    const head = document.createElement("div"); head.className = "column-heads";
    for (const title of [label, "Owner"]) {
      const column = document.createElement("span"); column.textContent = title; head.append(column);
    }
    list.append(head, ...group.map(rowFor));
  }
  window.setOpening(opening);
  emptyState();
  openDefault();
};
window.setOpening = key => {
  opening = key;
  for (const row of el("workspace-list").children) {
    if (key && row.dataset.key === key) row.setAttribute("aria-busy", "true");
    else row.removeAttribute("aria-busy");
  }
  const entry = key && entries.find(item => item.key === key);
  el("opening-status").textContent = entry ? "Opening " + entry.name + "…" : "";
};
el("new-workspace").onclick = () => window.showPage("new");
el("directory-join").onclick = () => window.showPage("join");
el("home-note").oninput = el("home-note").oncompositionstart = stayOnHome;
el("home-page").addEventListener("pointerdown", stayOnHome);
el("home-page").addEventListener("keydown", stayOnHome);
el("home-destination").onchange = event => {
  const key = event.target.value; event.target.value = ""; autoOpen = false;
  if (["join","new","directory"].includes(key)) window.showPage(key);
  else if (key === 'signin') send('signin');
  else if (hosts.some(host => host.route === key)) send('ownedHost',key);
  else if (key) send("compose",key);
};
el("local-draft").onsubmit = event => {
  event.preventDefault();
  send("localChat", "", {draft:el("home-note").value});
};
el("home-note").addEventListener("keydown", event => {
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
    event.preventDefault(); el("local-draft").requestSubmit();
  }
});
for (const button of document.querySelectorAll(".back")) button.onclick = () => {
  if (button.closest("#new-page,#join-page") && formOrigin === "directory") window.showPage("directory");
  else send("home");
};
for (const button of el("home-settings-nav").querySelectorAll("[data-page]")) button.onclick = () => window.showPage(button.dataset.page);
el("previous").onclick = () => send("resume");
el("home-signin").onclick = el("account-signin").onclick = () => send("signin");
el("create-form").onsubmit = event => {
  event.preventDefault();
  const name = el("name").value.trim();
  if (name) send("create", name, {draft:el("home-note").value});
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
  openDefault();
};
for (const id of ["stop","engine","log"]) el(id).onclick = () => send(id);
el("host").onclick = () => send(info.stage === "approval" ? "approve" : ["local","online","external"].includes(info.stage) ? "open" : "start");
window.showDirectory([]);
send("ready");
