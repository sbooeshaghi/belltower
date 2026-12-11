// Evaluated only in the router's main workspace document. Use the same
// authenticated transport as the chat, including for local workspace creation.
const device = location.pathname === "/workspace";
const transport = await import(device ? "/workspace/live.mjs" : "/connect/assets/live.mjs");
const connected = transport.workspacePath === location.pathname;
if (device && connected && document.getElementById("app")?.hidden &&
    document.querySelector('script[type="module"][src="/workspace/app.mjs"]')) {
  // A dependency can fail before the chat installs its ready/error handlers.
  try { await import("/workspace/app.mjs"); }
  catch { throw new Error("Could not load the chat. Select the workspace to retry."); }
}
if (!connected && !checkAccount) return {waiting: true};
const account = device ? null : fetch("/connect/desktop/account", {cache: "no-store", redirect: "error"});
const requestedSpace = new URL(location.href).searchParams.get("space");
const currentPath = "/api/workspace" + (requestedSpace ? "?space=" + encodeURIComponent(requestedSpace) : "");
const previousClient = connected && expectedSubject && !createName
  ? transport.liveClient(null, null) : null;
function prefetch(path) {
  if (!previousClient) return null;
  const read = previousClient.json(path);
  // An account change discards these reads before the UI can use them.
  read.catch(() => {});
  return read;
}
const workspace = prefetch(currentPath);
const chats = requestedSpace && restoreTask ? prefetch("/w/" + requestedSpace + "/chats") : null;
const identity = await account;
if (identity?.status === 401) return {signedOut: true};
if (identity && !identity.ok) throw new Error("Could not verify the OpenSci account.");
let subject = identity ? (await identity.json()).subject : "";
if (!device && expectedSubject && expectedSubject !== subject) return {changedAccount: subject};
if (!connected) return {waiting: true, subject};
let api = previousClient || transport.liveClient(null, null);
let hosted, missing = false;
try {
  ({hosted} = await (workspace || api.json(currentPath)));
} catch (error) {
  if (error.status !== 404 && error.status !== 403) throw error;
  missing = true;
  if (requestedSpace) {
    try { ({hosted} = await api.json("/api/workspace")); }
    catch (other) { if (other.status !== 404 && other.status !== 403) throw other; }
  }
}
if (device) {
  if (!hosted?.device) throw new Error("Reopen this workspace on your Mac.");
  subject = hosted.account.subject;
} else if (hosted && (hosted.account.orcid || hosted.account.subject) !== subject) {
  throw new Error("Reconnect to verify your account.");
}
if (hosted) api = transport.liveClient(null, null, "", hosted.account.subject);
if (createName) {
  if (reuseOwnedSpace && device) {
    const owned = hosted.spaces.filter(space => space.owner === subject);
    const workspace = owned.find(space => space.id === hosted.space) || owned[0];
    if (workspace) return {created:workspace.id};
  }
  return {created: (await api.json("/api/spaces", {name: createName})).id};
}
const spaces = hosted?.spaces || [];
const names = new Map((hosted?.members || []).map(person => [person.subject, person.name]));
// Older hosts return an owner ID in the directory. One authorized roster read
// per unresolved owner is enough even when that person owns several workspaces.
const owners = new Map(spaces.filter(s => s.owner !== subject && !names.has(s.owner)).map(s => [s.owner, s.id]));
await Promise.all(Array.from(owners, async ([owner, id]) => {
  try {
    const result = await api.json("/api/workspace?space=" + encodeURIComponent(id));
    const person = result.hosted.members.find(member => member.subject === owner);
    if (person) names.set(owner, person.name);
  } catch { /* The directory still identifies the owner by ORCID. */ }
}));
let fallback;
if (restoreTask && hosted && !missing) {
  const {sessions} = await ((requestedSpace === hosted.space && chats) || api.json("/w/" + hosted.space + "/chats"));
  if (!sessions.some(session => session.session_id === restoreTask)) fallback = sessions[0]?.session_id || "";
}
return {subject, ready: document.getElementById("app")?.hidden === false,
  space: hosted?.space || "", members: (hosted?.members || []).map(member => member.subject),
  missing, ...(fallback === undefined ? {} : {fallback}),
  spaces: spaces.map(({id, name, owner, sharing}) => ({id, name, owner, sharing:Boolean(sharing),
    ownerName: owner === hosted.account.subject ? "You" : names.get(owner) || owner}))};
