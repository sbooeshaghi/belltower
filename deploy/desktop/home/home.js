const el = id => document.getElementById(id);
const send = (action, value = "") => window.webkit.messageHandlers.desktop.postMessage({action, value});
let entries = [], info = {}, opening = "";
let autoOpen = false, preferred = "";
let requestingDefault = false, fromDirectory = false;
let hosts = [];

function stayOnHome() {
  autoOpen = false;
  if (requestingDefault || opening) send("stay");
  requestingDefault = false;
}

function openDefault() {
  if (!autoOpen || opening || !info.stage || el("directory-page").hidden) return;
  const available = entries.filter(row => row.device ? info.local :
    !hosts.some(host => host.route === row.route && !host.online));
  const entry = available.find(row => row.key === preferred) || available[0];
  if (!entry) return;
  autoOpen = false;
  requestingDefault = true;
  send("compose",entry.key);
}
window.showPage = (next, automatic = false, key = "", fromList = false) => {
  if (next === "new" || next === "join") {
    fromDirectory = fromList;
    el(next+"-page").querySelector(".back").textContent = fromDirectory ? "← Hosts" : "← Back to chat";
  }
  const settings = next === "directory" || next === "host";
  el("home-settings-nav").hidden = !settings;
  for (const button of el("home-settings-nav").querySelectorAll("[data-page]")) {
    if (button.dataset.page === next) button.setAttribute("aria-current","page"); else button.removeAttribute("aria-current");
  }
  autoOpen = next === "directory" && automatic;
  requestingDefault = false;
  preferred = key;
  for (const name of ["directory", "new", "join", "host"]) el(name + "-page").hidden = name !== next;
  el("error").hidden = true;
  if (settings) el(next === "directory" ? "workspaces-title" : "host-title").focus({preventScroll:true});
  if (next === "new") {
    el("create-form").reset(); el("name").focus();
  }
  if (next === "join") { el("join-form").reset(); el("link").focus(); }
  openDefault();
};
window.showError = message => { el("error").textContent = message; el("error").hidden = false; };
window.joinError = message => { window.showPage("join",false,"",fromDirectory); window.showError(message); };
window.showDirectory = (next, signedOut = false, owned = []) => {
  hosts = owned;
  entries = next.map(row => {
    const machine = hosts.find(h => h.route === row.route);
    const name = row.name === 'Personal' ? machine?.name || 'Connected host'
      : machine && machine.name !== row.name ? machine.name + ' · ' + row.name : row.name;
    const host = row.device ? 'This Mac' : machine?.name || row.hostName || 'Connected host';
    const place = row.hostFolders ? 'Host folders' : row.isolated ? 'Isolated folder'
      : row.native || row.name === 'Personal' ? 'Private' : row.name;
    return {...row,name,host,place,offline:row.online === false || machine?.online === false};
  }).sort((a,b) => (b.opened || 0) - (a.opened || 0));
  const otherHosts = hosts.filter(h => !entries.some(row => row.route === h.route));
  el('remote-account').hidden = !signedOut;
  const list = el('workspace-list'), machines = el('owned-hosts');
  list.replaceChildren();
  machines.replaceChildren();
  function addRow(body, entry, open) {
    const row = body.insertRow();
    row.className = 'workspace-row';
    row.dataset.key = entry.key || '';
    const button = document.createElement('button');
    button.type = 'button';
    button.textContent = entry.host;
    button.setAttribute('aria-label', [entry.host,entry.place,entry.ownerName].filter(Boolean).join(' · '));
    button.disabled = entry.offline;
    button.onclick = open;
    row.insertCell().append(button);
    const place = row.insertCell(), name = document.createElement('strong');
    name.textContent = entry.place || '—';
    place.append(name);
    if (entry.device) {
      const sharing = document.createElement('small');
      sharing.textContent = entry.sharing ? 'Shared via OpenSci' : 'Sharing off';
      place.append(sharing);
    }
    row.insertCell().textContent = entry.ownerName || '—';
    row.insertCell().textContent = entry.offline ? 'Offline' : 'Online';
  }
  for (const entry of entries) addRow(list, entry, () => send('switch',entry.key));
  for (const host of otherHosts) {
    addRow(machines,{host:host.name,ownerName:'You',offline:!host.online},() => send('ownedHost',host.route));
  }
  window.setOpening(opening);
  el("directory").hidden = !entries.length && !otherHosts.length;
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
el("new-workspace").onclick = () => window.showPage("new",false,"",true);
el("directory-join").onclick = () => window.showPage("join",false,"",true);
el("directory-page").addEventListener("pointerdown", stayOnHome);
el("directory-page").addEventListener("keydown", stayOnHome);
document.addEventListener("keydown", event => {
  if (event.key === "Escape" && !event.isComposing) {
    event.preventDefault();
    document.querySelector(":is(nav,section):not([hidden]) > .back")?.click();
  }
});
for (const button of document.querySelectorAll(".back")) button.onclick = () => {
  if (button.closest("#new-page,#join-page") && fromDirectory) window.showPage("directory");
  else send("home");
};
for (const button of el("home-settings-nav").querySelectorAll("[data-page]")) button.onclick = () => window.showPage(button.dataset.page);
el("account-signin").onclick = () => send("signin");
el("create-form").onsubmit = event => {
  event.preventDefault();
  const name = el("name").value.trim();
  send("create", name || "Folder "+(entries.filter(e => e.device).length + 1));
};
el("join-form").onsubmit = event => {
  event.preventDefault();
  const link = el("link").value.trim();
  el("link").value = ""; // An invitation is single-use.
  send("join", link);
};
const stages = {
  new: ["Start hosting", "Belltower prepares an isolated folder automatically for shared work."],
  existing: ["Start hosting", "Start or reconnect this Mac’s existing host."],
  external: ["Open host", "This Mac’s host is online."],
  local: ["Open host", "This Mac is ready."],
  preparing: ["Preparing…", "Preparing an isolated folder. The first start may take several minutes."],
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
  el("log").hidden = !["error","preparing"].includes(stage);
  el("stop").hidden = !info.managed || !["approval","online","connecting","local","error"].includes(stage);
  openDefault();
};
for (const id of ["stop","log"]) el(id).onclick = () => send(id);
el("host").onclick = () => send(info.stage === "approval" ? "approve" : ["local","online","external"].includes(info.stage) ? "open" : "start");
window.showDirectory([]);
send("ready");
