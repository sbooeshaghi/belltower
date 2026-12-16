// Evaluated only in the router's main workspace document. Use the same
// authenticated transport as the chat, including for local workspace creation.
const device = location.pathname === "/workspace";
// Reuse the exact module the router loaded, including its in-memory session.
const revision = document.querySelector('script[src$="/bootstrap.mjs"]')?.getAttribute("src")
  ?.match(/^\/connect\/ui\/[a-f0-9]{64}\//)?.[0];
const transport = await import(device ? "/workspace/live.mjs" : (revision || "/connect/") + "assets/live.mjs");
const connected = transport.workspacePath === location.pathname;
if (device && connected && document.getElementById("app")?.hidden &&
    document.querySelector('script[type="module"][src="/workspace/app.mjs"]')) {
  // A dependency can fail before the chat installs its ready/error handlers.
  try { await import("/workspace/app.mjs"); }
  catch { throw new Error("Could not load the chat. Select the host to retry."); }
}
if (!connected && !checkAccount) return {waiting: true};
const signal = AbortSignal.timeout(8000);
const account = device ? null : fetch("/connect/desktop/account", {cache: "no-store", redirect: "error", signal});
const requestedSpace = new URL(location.href).searchParams.get("space");
const query = new URLSearchParams();
if (requestedSpace) query.set("space",requestedSpace);
if (requestedSpace && restoreTask) query.set("task",restoreTask);
const currentPath = "/api/workspace" + (requestedSpace ? "?" + query : "");
const previousClient = connected && !createName
  ? transport.liveClient(null, null) : null;
// Check the current login and host permissions concurrently. Discard the
// speculative read if this page belongs to a different account.
const workspace = previousClient?.json(currentPath, undefined, signal);
workspace?.catch(() => {});
const identity = await account;
if (identity?.status === 401) return {signedOut: true};
if (identity && !identity.ok) throw new Error("Could not verify the OpenSci account.");
let subject = identity ? (await identity.json()).subject : "";
if (!device && expectedSubject && expectedSubject !== subject) return {changedAccount: subject};
if (!connected) return {waiting: true, subject};
let api = previousClient || transport.liveClient(null, null);
let hosted, missing = false;
try {
  ({hosted} = await (workspace || api.json(currentPath, undefined, signal)));
} catch (error) {
  if (error.status !== 404 && error.status !== 403) throw error;
  missing = true;
  if (requestedSpace) {
    try { ({hosted} = await api.json("/api/workspace")); }
    catch (other) { if (other.status !== 404 && other.status !== 403) throw other; }
  }
}
if (device) {
  if (!hosted?.device) throw new Error("Reopen this folder on your Mac.");
  subject = hosted.account.subject;
} else if (hosted && (hosted.account.orcid || hosted.account.subject) !== subject) {
  throw new Error("Reconnect to verify your account.");
}
if (hosted) api = transport.liveClient(null, null, "", hosted.account.subject);
if (createName) {
  return {created: (await api.json("/api/spaces", {name: createName})).id};
}
const spaces = hosted?.spaces || [];
const names = new Map((hosted?.members || []).map(person => [person.subject, person.name]));
// Older hosts return an owner ID in the directory. One authorized roster read
// per unresolved owner is enough even when that person owns several workspaces.
const owners = new Map(spaces.filter(s => !hosted.host_owner && s.owner !== subject && !s.owner_name && !names.has(s.owner)).map(s => [s.owner, s.id]));
await Promise.all(Array.from(owners, async ([owner, id]) => {
  try {
    const result = await api.json("/api/workspace?space=" + encodeURIComponent(id));
    const person = result.hosted.members.find(member => member.subject === owner);
    if (person) names.set(owner, person.name);
  } catch { /* The directory still identifies the owner by ORCID. */ }
}));
let fallback;
if (restoreTask && hosted && !missing && hosted.visible_task !== restoreTask) {
  // CLI chats may not have been imported into the host directory yet.
  const {sessions} = await api.json("/w/" + hosted.space + "/chats?view=directory", undefined, signal);
  if (!sessions.some(session => session.session_id === restoreTask)) fallback = sessions[0]?.session_id || "";
}
return {subject, ready: document.getElementById("app")?.hidden === false,
  space: hosted?.space || "", members: (hosted?.members || []).map(member => member.subject),
  missing, ...(fallback === undefined ? {} : {fallback}),
  spaces: spaces.map(({id, name, owner, owner_name, sharing, native, host_folders, isolated, chat_only}) => ({id, name, owner:hosted.host_owner?.subject ?? owner, sharing:Boolean(sharing), chatOnly:Boolean(chat_only),
    native:Boolean(native), hostFolders:Boolean(host_folders), isolated:Boolean(isolated), hostName:hosted.host_name || '', canCreate:hosted.can_create ?? hosted.account.can_manage_provider_keys,
    ownerName: (hosted.host_owner?.subject ?? owner) === hosted.account.subject ? "You" : hosted.host_owner?.name || owner_name || names.get(owner) || owner}))};
