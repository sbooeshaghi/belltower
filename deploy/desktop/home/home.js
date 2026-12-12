const el = id => document.getElementById(id);
const send = (action, value = "", extra = {}) => window.webkit.messageHandlers.desktop.postMessage({action, value, ...extra});
let entries = [], info = {}, opening = "";
let autoOpen = true, preferred = "";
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
    !hosts.some(host => host.route === row.route && !host.online));
  const entry = available.find(row => row.key === preferred) || available[0];
  if (!entry) return;
  autoOpen = false;
  requestingDefault = true;
  send("compose",entry.key);
}
window.showPage = (next, automatic = false, key = "") => {
  if (next === "new" || next === "join") {
    formOrigin = el("directory-page").hidden ? "home" : "directory";
    el(next+"-page").querySelector(".back").textContent = formOrigin === "directory" ? "← Hosts" : "← Home";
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
    el("create").textContent = el("home-note").value ? "Create and review draft" : "Create container";
  }
  if (next === "join") { el("join-form").reset(); el("link").focus(); }
  if (next === "home") { el("home-note").focus({preventScroll:true}); openDefault(); }
};
window.completeLocalDraft = text => { if (el("home-note").value === text) el("home-note").value = ""; };
window.showError = message => { el("error").textContent = message; el("error").hidden = false; };
window.joinError = message => { window.showPage("join"); window.showError(message); };
window.showDirectory = (next, signedOut = false, owned = []) => {
  hosts = owned;
  entries = next.map(row => {
    const machine = hosts.find(h => h.route === row.route);
    const name = row.name === 'Personal' ? machine?.name || 'Connected host'
      : machine && machine.name !== row.name ? machine.name + ' · ' + row.name : row.name;
    return {...row,name,offline:machine?.online === false};
  }).sort((a,b) => (b.opened || 0) - (a.opened || 0));
  const selector = el("home-destination");
  selector.replaceChildren(new Option("This Mac",""));
  const otherHosts = hosts.filter(h => !entries.some(row => row.route === h.route));
  for (const row of [...entries,...otherHosts]) {
    const offline = row.offline || row.online === false;
    const option = new Option(row.name + (offline ? ' · Offline' : ''), row.key || row.route);
    option.disabled = offline;
    selector.append(option);
  }
  if (signedOut) selector.append(new Option('Sign in to find your hosts…','signin'));
  selector.append(new Option("Join via link…","join"),new Option("New container…","new"),new Option("Manage hosts…","directory"));
  el('remote-account').hidden = !signedOut;
  el('home-signin').hidden = !signedOut;
  const machines = el('owned-hosts');
  machines.replaceChildren();
  if (otherHosts.length) {
    const heading = document.createElement('h2'); heading.textContent = 'Remote hosts'; machines.append(heading);
  }
  for (const host of otherHosts) {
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
    row.disabled = entry.offline;
    row.setAttribute("aria-label", entry.name + ", owner " + entry.ownerName);
    row.onclick = () => send("switch", entry.key);
    const label = document.createElement("strong"); label.textContent = entry.name;
    const owner = document.createElement("span"); owner.className = "owner"; owner.textContent = entry.ownerName;
    const arrow = document.createElement("span"); arrow.className = "arrow"; arrow.textContent = "›"; arrow.setAttribute("aria-hidden", "true");
    const text = document.createElement("span"); text.append(label);
    if (entry.offline) {
      const state = document.createElement("small");
      state.textContent = "Offline"; text.append(state);
    } else if (entry.device) {
      const state = document.createElement("small");
      state.textContent = entry.sharing ? "Shared via OpenSci" : "Sharing off";
      text.append(state);
    }
    row.append(text, owner, arrow);
    return row;
  };
  const list = el("workspace-list"); list.replaceChildren();
  for (const [device, label] of [[true,"On this Mac"], [false,"Connected hosts"]]) {
    const group = entries.filter(entry => Boolean(entry.device) === device);
    if (!group.length) continue;
    const head = document.createElement("div"); head.className = "column-heads";
    for (const title of [label, "Owner"]) {
      const column = document.createElement("span"); column.textContent = title; head.append(column);
    }
    list.append(head, ...group.map(rowFor));
  }
  window.setOpening(opening);
  el("directory").hidden = !entries.length;
  el("empty").hidden = entries.length > 0 || hosts.length > 0;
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
el("private-chat").onclick = () => send("private");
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
el("home-signin").onclick = el("account-signin").onclick = () => send("signin");
el("create-form").onsubmit = event => {
  event.preventDefault();
  const name = el("name").value.trim();
  send("create", name || "Container "+(entries.filter(e => e.device).length + 1), {draft:el("home-note").value});
};
el("join-form").onsubmit = event => {
  event.preventDefault();
  const link = el("link").value.trim();
  el("link").value = ""; // An invitation is single-use.
  send("join", link);
};
const stages = {
  new: ["Start hosting", "Docker isolates shared work from your personal files. Private chats work without it."],
  existing: ["Start hosting", "Start or reconnect this Mac’s existing host."],
  external: ["Open host", "This Mac’s host is online."],
  local: ["Open host", "This Mac is ready."],
  preparing: ["Preparing…", "Preparing the container. The first start may take several minutes."],
  connecting: ["Starting…", "Starting the host on this Mac."],
  approval: ["Approve with ORCID", "Match this code when you approve this Mac."],
  online: ["Open host", "This Mac’s host is online."],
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
  openDefault();
};
for (const id of ["stop","engine","log"]) el(id).onclick = () => send(id);
el("host").onclick = () => send(info.stage === "approval" ? "approve" : ["local","online","external"].includes(info.stage) ? "open" : "start");
window.showDirectory([]);
send("ready");
