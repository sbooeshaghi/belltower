import {composerCommands} from './composer.mjs';
import {chooseAudience} from './preview.mjs';
import {bindMentions, mentionOptions} from './mentions.mjs';
import {attachmentPreview, button, dropdown, element, showPicker} from './dom.mjs';
import {liveClient, ownedHosts, routerMessages, routerSubject, workspacePath, imageInput, messageId} from './live.mjs';

import {timestamp} from './thread.mjs';

function storedList(key) {
  try { const value = JSON.parse(localStorage.getItem(key)); return Array.isArray(value) ? value : undefined; } catch {}
}
function saveList(key, items) {
  try { localStorage.setItem(key,JSON.stringify(items)); } catch {}
}

export function chatSummary(s) {
  // Only the leaf goes into a cross-host directory.
  const folder = s.project_root === '/workspace' ? 'Chat folder' : s.folder || s.project_root?.split(/[\\/]/).filter(Boolean).at(-1) || '';
  return {kind:'chat',...(s.account_task ? {accountTask:true} : {}),humanCount:s.human_count || 1,agentCount:s.agent_count || 1,...(s.people_only ? {peopleOnly:true} : {}),id:s.session_id,title:s.display_name || 'New chat',folder,
    updated:timestamp(s.updated_at ?? s.created_at).getTime() || 0};
}

function conversationItems(listing,members,account) {
  const people = members.map(({subject,name}) => {
    const label = name && members.some(p => p.subject !== subject && p.name === name) ? name+' · '+subject : name || subject;
    return {kind:'dm',id:subject,self:subject === account,title:subject === account ? 'Saved messages' : label,updated:timestamp(listing.direct_updated?.[subject]).getTime() || 0};
  });
  return [...listing.sessions.filter(s => !s.empty).map(chatSummary),...people];
}

// Reuse the same authorized host summaries when the selected chat has no
// execution host. Validate all cached destinations before navigating.
export function cachedHostDirectory(subject, here = [], route = '') {
  const accountKey = encodeURIComponent(subject);
  const directory = [...here];
  const index = 'belltower.hosts.v1.'+accountKey+'.';
  if (route) saveList(index+route,here);
  if (route !== null) {
    try {
      for (const key of Object.keys(localStorage)) {
        const path = key.slice(index.length);
        if (!key.startsWith(index) || route === path || !/^\/connect\/[a-f0-9]{64}\/workspace$/.test(path)) continue;
        for (const e of storedList(key) || []) {
          if (e.route === path && e.key === path+'?space='+encodeURIComponent(e.id)) directory.push(e);
        }
      }
    } catch {}
  }
  for (const e of directory) {
    const suffix = accountKey+'.'+e.key;
    const ids = storedList('belltower.archived.'+suffix) || [];
    e.archived = ids.includes('*');
    e.archivedChats = ids;
    e.recent = storedList('belltower.recents.'+suffix) || [];
    e.catalog = storedList('belltower.conversations.'+suffix);
  }
  return directory;
}

// Collect only conversation names and activity from each workspace on this authenticated host.
// The selected workspace already has a chat poll. Other workspaces need no open message streams.
export function hostChatDirectory(hosted, listing, manage) {
  const desktop = navigator.userAgent.includes('BelltowerDesktop/2');
  const subject = hosted.account.subject, active = hosted.space;
  const client = liveClient(null,undefined,'',subject);
  const routed = /^\/connect\/[a-f0-9]{64}\/workspace$/;
  const account = routerSubject && (hosted.account.orcid || subject) === routerSubject && routed.test(workspacePath) ? routerSubject : null;
  const accountKey = encodeURIComponent(account || subject);
  const prefix = 'belltower.recents.'+accountKey+'.', cache = 'belltower.conversations.'+accountKey+'.';
  const here = hosted.spaces.map(space => ({key:workspacePath+'?space='+encodeURIComponent(space.id), route:workspacePath,
    id:space.id,chatOnly:Boolean(space.chat_only),name:space.name,native:space.native,hostFolders:space.host_folders,isolated:space.isolated,hostName:hosted.host_name,canCreate:hosted.can_create ?? hosted.account.can_manage_provider_keys,device:Boolean(hosted.device),sharing:space.sharing,
    ownerName:(hosted.host_owner?.subject ?? space.owner) === subject ? 'You' : hosted.host_owner?.name || space.owner_name || hosted.members.find(person => person.subject === space.owner)?.name || space.owner}));
  const directory = cachedHostDirectory(account || subject, here, !desktop && account ? workspacePath : null);
  let hosts = [], rooms = [];
  const archiveKey = 'belltower.archived.'+accountKey+'.';
  const current = here.find(e => e.id === active);
  // Only this host's own snapshots enter its DOM. The Mac combines other hosts in an isolated world.
  const snapshots = desktop && document.getElementById('host-conversations');
  const show = !desktop && window.mountChatDirectory({
    messages:routerMessages?.open,
    openHost(route) { if (hosts.some(h => h.route === route && h.online)) location.assign(route+'#new-chat'); },
    open(key,kind,id) {
      const entry = directory.find(e => e.key === key);
      if (!entry) return;
      const url = new URL(entry.route,location.origin);
      url.searchParams.set('space',entry.id);
      if (kind === 'chat') url.searchParams.set('task',id);
      if (kind === 'dm') url.hash = 'dm/'+encodeURIComponent(id);
      if (kind === 'new') url.hash = 'new-chat';
      location.assign(url);
    },
    manage, join:document.getElementById('draft-join')?.hidden ? null : () => document.getElementById('draft-join')?.click(),
    create:() => document.getElementById('draft-new-workspace')?.click(),
    archive(key,mode) {
      const entry = directory.find(e => e.key === key);
      if (!entry) return;
      entry.archived = mode === 'hide';
      entry.archivedChats = mode === 'chats' ? (entry.catalog || []).filter(i => i.kind === 'chat').map(i => i.id) : [];
      saveList(archiveKey+key,entry.archived ? ['*'] : entry.archivedChats);
      paint();
    },
    remember:(key,recent) => saveList(prefix+key,recent),
  });
  const paint = () => { if (show) show([...directory,{key:'account',catalog:rooms}],current.key,hosts); };
  if (show && routerMessages) routerMessages.watch(items => { rooms = items; paint(); });
  const published = new Map();
  function publish(entry,items) {
    const json = JSON.stringify(items);
    if (published.get(entry.id) === json) return;
    published.set(entry.id,json);
    entry.catalog = items;
    if (snapshots) {
      let row = [...snapshots.children].find(el => el.dataset.space === entry.id);
      if (!row) { row = document.createElement('span'); row.dataset.space = entry.id; snapshots.append(row); }
      row.textContent = json;
    } else { saveList(cache+entry.key,items); paint(); }
  }
  const update = live => publish(current,conversationItems(live,current.hostFolders ? [] : live.members || hosted.members,subject));
  update(listing);
  let loading = false;
  async function refresh() {
    if (loading || document.hidden) return;
    loading = true;
    try {
      await Promise.all(here.filter(e => e !== current).map(async e => {
        try {
          const list = await client.json('/w/'+encodeURIComponent(e.id)+'/chats?view=directory&activity_for='+encodeURIComponent(subject));
          const members = list.members || (await client.json('/api/workspace?space='+encodeURIComponent(e.id))).hosted.members;
          publish(e,conversationItems(list,e.hostFolders ? [] : members,subject));
        } catch (error) {
          if ([401,403,404].includes(error.status)) publish(e,[]);
        }
      }));
    } finally { loading = false; }
  }
  void refresh();
  setInterval(refresh,30000);
  document.addEventListener('visibilitychange',refresh);
  if (show) {
    window.addEventListener('storage',event => {
      for (const e of directory) {
        if (event.key === cache+e.key) e.catalog = storedList(event.key);
        else if (event.key === prefix+e.key) e.recent = storedList(event.key) || [];
        else continue;
        paint(); break;
      }
    });
    if (account) {
      const updateHosts = () => {
        if (!document.hidden) ownedHosts(directory).then(list => { hosts = list; paint(); }).catch(() => {});
      };
      updateHosts();
      setInterval(updateHosts, 30000);
      document.addEventListener('visibilitychange',updateHosts);
    }
  }
  return update;
}

// Browse the selected workspace without creating a chat or accessing another chat's history.
export const projectDialogHTML = `<dialog id="draft-project-dialog" class="project-picker" aria-label="Choose a folder">
    <header class="picker-search"><svg class="glyph" aria-hidden="true"><use href="#i-search"></use></svg>
      <input id="project-filter" type="search" aria-label="Search folders" placeholder="Search folders" autocomplete="off" spellcheck="false" autofocus>
      <button type="button" aria-label="Close folder picker">×</button></header>
    <div class="folder-location" id="project-location">
      <button type="button" aria-label="Parent folder" title="Parent folder">←</button><output></output>
      <button type="button" class="text-button">Use this folder</button></div>
    <ul aria-label="Folders"></ul><p role="status"></p>
    <footer><button type="button" class="text-button" hidden>More folders</button></footer>
    <div id="draft-environment" role="group" aria-label="Locations on this host" hidden></div>
    <button type="button" class="folder-choice" id="new-isolated" hidden><svg class="glyph" aria-hidden="true"><use href="#i-plus"></use></svg>New chat folder</button>
    <button type="button" class="folder-choice" id="local-folder" hidden><svg class="glyph" aria-hidden="true"><use href="#i-folder"></use></svg>Choose a folder on this Mac…</button>
    <small id="native-note" hidden>Host folders are private. Tools use your access to files.</small>
  </dialog>`;

export function projectPicker(dialog, projectBase, listProjects, choose) {
  const search = dialog.querySelector('input'), path = dialog.querySelector('output');
  const list = dialog.querySelector('ul'), status = dialog.querySelector('[role=status]');
  const [close, back, use, more] = dialog.querySelectorAll('button');
  function filter() {
    const term = search.value.trim().toLocaleLowerCase();
    for (const row of list.children) {
      const name = row.textContent.toLocaleLowerCase();
      row.hidden = !name.includes(term) || (name.startsWith('.') && !term.startsWith('.'));
    }
    if (list.childElementCount && !use.disabled) status.textContent = list.querySelector('li:not([hidden])') ? '' :
      term ? 'No matching folders here' : '';
  }
  search.oninput = filter;
  search.onkeydown = event => {
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      list.querySelector('li:not([hidden]) button')?.focus();
    }
  };
  let folder = '', cursor, revision = 0;
  dialog.onclose = () => { revision++; };
  async function load(next, append = false) {
    const current = ++revision;
    if (list.contains(document.activeElement) || document.activeElement === more || (document.activeElement === back && !next)) search.focus();
    if (!append) {
      folder = next; cursor = null; list.replaceChildren(); list.scrollTop = 0;
      if (search.value) {
        search.value = '';
        search.dispatchEvent(new Event('input')); // Reset the sandbox list as well.
      }
    }
    path.textContent = folder || path.dataset.root;
    path.title = projectBase+(folder ? '/'+folder : '');
    status.textContent = 'Loading folders…';
    use.disabled = more.disabled = true; more.hidden = true; back.hidden = !folder;
    try {
      const data = await listProjects(folder,append ? cursor : '');
      if (!dialog.open || current !== revision) return;
      for (const name of data.folders) {
        if (name === '.belltower' && !folder) continue;
        const row = element('li'), button = element('button',null,'folder-choice');
        const icon = dialog.querySelector('#local-folder svg').cloneNode(true);
        button.append(icon,element('span',name));
        button.type = 'button'; button.onclick = () => load(folder ? folder+'/'+name : name);
        row.append(button); list.append(row);
      }
      cursor = data.after;
      more.hidden = !cursor; more.disabled = false; use.disabled = false;
      status.textContent = folder && !list.children.length && !cursor ? 'No subfolders' : '';
      filter();
    } catch (error) {
      if (!dialog.open || current !== revision) return;
      status.textContent = error.message;
    }
  }
  close.onclick = () => dialog.close();
  dialog.onclick = event => {
    const rect = dialog.getBoundingClientRect();
    if (event.target === dialog && (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom)) dialog.close();
  };
  back.onclick = () => load(folder.split('/').slice(0,-1).join('/'));
  more.onclick = () => load(folder,true);
  use.onclick = () => { choose(folder); dialog.close(); };
  return (selected, anchor) => {
    search.value = '';
    showPicker(dialog, anchor);
    search.focus();
    if (listProjects) void load(selected);
  };
}

// A draft belongs to one authenticated workspace. No user text goes in the route.
export function newChatComposer({hosted, personal, modelOnly=false, hostFolders=false, sandbox=false, projectBase = '/workspace', workspaceActions = {}, storageKey, name, refresh, create, resume, post, opened, enterToSend, listProjects, connection, pickModel, configure, editLimits, reasoningOptions, setEffort}) {
  const panel = element('main', null, 'workspace new-conversation');
  panel.id = 'chat-draft'; panel.hidden = true;
  panel.setAttribute('aria-labelledby', 'draft-title');
  panel.innerHTML = `<div class="draft-welcome"><h1 id="draft-title">What are you working on?</h1>
    <button id="draft-direct" type="button" class="control" aria-controls="chats" hidden>
      <svg class="glyph" viewBox="0 0 24 24" aria-hidden="true"><path d="M21 13a5 5 0 0 1-5 5H9l-6 4V8a5 5 0 0 1 5-5h8a5 5 0 0 1 5 5zM8 9h8M8 13h5"/></svg>
      Message someone</button></div>
    <form class="draft-form"><div class="draft-card">
    <div class="chat-context draft-context" role="group" aria-label="Chat context">
      <div id="draft-destination"></div>
      <div class="draft-folder">
        <button class="context-chip" type="button" id="draft-project" aria-haspopup="dialog" aria-expanded="false"><svg class="glyph" aria-hidden="true"><use href="#i-folder"></use></svg><span hidden></span><strong></strong></button>
        <button type="button" id="draft-clear-folder" aria-label="Use a new chat folder" title="Use a new chat folder" hidden>×</button>
      </div>
      <button class="context-chip" type="button" id="draft-audience" aria-haspopup="dialog" aria-expanded="false"><svg class="glyph" aria-hidden="true"><use href="#i-members"></use></svg><strong></strong></button>
      <button type="button" class="home-link" id="draft-limits" aria-haspopup="dialog">Limits</button>
    </div>
    <div class="compose-box">
      <div id="draft-mentions" role="listbox" aria-label="Mention someone" hidden></div>
      <input id="draft-file" type="file" accept="image/png,image/jpeg,image/gif,image/webp" hidden>
      <div id="draft-restore-image" hidden><span role="status"></span> <button type="button" class="text-button">Discard image</button></div>
      <button id="draft-remove" type="button" class="compose-control" hidden></button>
      <textarea id="draft-input" rows="2" aria-label="First message" aria-autocomplete="list" aria-controls="draft-mentions" placeholder="Ask a question or describe a task…"></textarea>
      <div class="compose-actions"><button class="compose-control" id="draft-attach" type="button" aria-label="Add to chat" title="Add to chat"><svg class="glyph" aria-hidden="true"><use href="#i-plus"></use></svg></button>
        <button class="compose-control" id="draft-mention" type="button" aria-label="Mention someone">@</button>
        <button id="draft-model" class="compose-control" type="button" aria-haspopup="dialog">Model</button>
        <label id="draft-reasoning" class="effort-choice" hidden><select aria-label="Reasoning level"></select></label>
        <button id="draft-send" type="submit" aria-label="Send first message" title="Send message">↑</button></div>
    </div></div><p id="draft-status" role="status"></p>
  </form>
  <div hidden>
    <button id="draft-new-workspace" type="button">New isolated folder</button>
    <button id="draft-join" type="button">Join via link</button>
  </div>
  <dialog id="draft-join-dialog" class="project-picker" aria-labelledby="draft-join-title">
    <form><h2 id="draft-join-title">Join via link</h2>
      <label for="draft-join-link">Invitation or chat link</label>
      <input id="draft-join-link" required spellcheck="false" autocomplete="off" placeholder="Paste an OpenSci link">
      <footer><button type="button" class="home-link">Cancel</button><button class="control">Open link</button></footer>
    </form>
  </dialog>
  ${projectDialogHTML}`;
  document.getElementById('workspace').after(panel);
  const find = id => panel.querySelector('#'+id);
  const current = hosted?.spaces.find(space => space.id === hosted.space);
  find('draft-new-workspace').onclick = workspaceActions.create;
  // A device workspace knows its public router. Routed workspaces use their own origin.
  const route = new URL(hosted?.public_route || workspacePath, location.origin);
  const routed = /^\/connect\/[a-f0-9]{64}\/workspace$/;
  const join = find('draft-join-dialog'), link = find('draft-join-link');
  document.body.append(join);
  find('draft-join').hidden = !routed.test(route.pathname) || route.protocol !== 'https:';
  find('draft-join').onclick = () => { join.showModal(); link.focus(); };
  join.querySelector('[type=button]').onclick = () => join.close();
  join.addEventListener('close', () => { link.value = ''; link.setCustomValidity(''); });
  link.oninput = () => link.setCustomValidity('');
  join.querySelector('form').onsubmit = event => {
    event.preventDefault();
    let target;
    try { target = new URL(link.value.trim().replace(/^belltower:\/\//i,'https://')); } catch {}
    if (!target || target.origin !== route.origin || target.username || target.password || !routed.test(target.pathname)) {
      link.setCustomValidity('Enter a host invitation or chat link from '+route.host+'.');
      link.reportValidity(); return;
    }
    join.close(); location.assign(target.href);
  };
  const field = find('draft-input'), audience = find('draft-audience'), status = find('draft-status');
  const form = panel.querySelector('form'), send = find('draft-send');
  const textOnly = Boolean(hosted?.text_only);
  if (personal) {
    panel.classList.add('personal');
    const actions = element('div',null,'welcome-actions');
    const connect = button('Connect to LLM', () => personal.open('model'), 'control');
    connect.id = 'connect-llm';
    const search = button('Add web search', () => personal.open('search'), 'control');
    search.id = 'connect-search';
    for (const action of [connect,search]) action.setAttribute('aria-haspopup','dialog');
    const enable = button('Enable', async () => {
      if (busy) return;
      busy = true; update(); status.textContent = 'Waiting for Keychain…';
      try { await personal.enableSearch(); status.textContent = ''; }
      catch (error) { status.textContent = error.message; }
      finally { busy = false; update(); }
    }, 'control');
    enable.id = 'enable-search';
    actions.append(connect,search,enable);
    const hint = element('p','Connect a model to start chatting. Web search is optional.');
    hint.id = 'connect-hint';
    panel.querySelector('.draft-welcome').append(hint,actions);
    find('draft-mention').hidden = true;
    audience.querySelector('strong').textContent = 'Only you';
    const privacy = element('div',null,'dropdown');
    privacy.popover = 'auto';
    privacy.id = 'private-audience';
    privacy.append(element('strong','Only you'),element('p','Choose a shared host to add members.'));
    document.body.append(privacy);
    const info = dropdown(privacy);
    audience.removeAttribute('aria-haspopup');
    audience.setAttribute('aria-controls',privacy.id);
    audience.onclick = () => info.open(audience);
  }
  const key = storageKey + '.new-chat';
  const recovery = find('draft-restore-image');
  let missingImage;
  let peopleOnly = textOnly;
  let native = false, readers = [], project = null, model = null, created, creation, attachment, budget = {}, effort = null, busy = false;
  try {
    const draft = JSON.parse(sessionStorage.getItem(key));
    if (draft && typeof draft.text === 'string') {
      field.value = draft.text;
      peopleOnly = textOnly || Boolean(hosted && !current?.host_folders && draft.peopleOnly);
      readers = Array.isArray(draft.readers) ? draft.readers : null;
      project = typeof draft.project === 'string' ? draft.project : null;
      native = Boolean(personal && hostFolders && draft.native && project?.startsWith('/'));
      if (draft.native && !native) project = null;
      model = draft.model?.model_id ? draft.model : null;
      budget = draft.budget || {}; effort = draft.effort || null;
      creation = draft.creation;
      missingImage = draft.image;
      if (draft.session && draft.branch) created = resume(draft.session,draft.branch);
      if (created) {
        created.draftModelApplied = draft.modelApplied === true;
        if (draft.pending) created.pendingPost = draft.pending;
      }
    }
  } catch { /* Drafts also work in memory. */ }
  if (current?.host_folders) {
    readers = [];
    audience.hidden = true;
    find('draft-mention').hidden = true;
  }
  function save() {
    try {
      // A tab remembers how to retry, never the image bytes. Reattaching the
      // same image reuses the original message ID after an uncertain response.
      const image = attachment ? {hash:attachment.image.hash,type:attachment.image.media_type} : missingImage;
      const pending = created?.pendingPost;
      if ((peopleOnly && !textOnly) || image || field.value || readers === null || readers.length || project != null || model || effort || Object.keys(budget).length || created) sessionStorage.setItem(key, JSON.stringify({text:field.value,peopleOnly,readers,project,native,model,budget,effort,image,
        creation,session:created?.session.session_id,branch:created?.branch,modelApplied:created?.draftModelApplied,
        pending:pending && {...pending,attachment:undefined}}));
      else sessionStorage.removeItem(key);
    } catch {}
  }
  const canPickModel = () => !busy && (!created || (!created.draftModelApplied && !created.pendingPost));
  function update() {
    if (hosted) {
      const ids = new Set([hosted.account.subject,...(readers ?? hosted.members.map(person => person.subject))]);
      audience.querySelector('strong').textContent = readers?.length === 0 ? 'Only you' : 'Members ('+ids.size+')';
      audience.title = readers === null ? 'Everyone' : readers.length ? ['You', ...readers.map(name)].join(', ') : 'Only you';
      audience.setAttribute('aria-label','Choose members · '+audience.querySelector('strong').textContent);
      audience.disabled = busy || Boolean(created);
    }
    const folder = find('draft-project');
    const root = native || (personal && !sandbox) ? project || projectBase : projectBase+(project ? '/'+project : '');
    const place = native || current?.host_folders ? 'Host' : !textOnly && current && !current.native && current.name !== 'Personal' ? current.name : '';
    const label = project == null ? 'New chat folder' : project === '' ? 'Chat folder' : root.split(/[\\/]/).pop() || '/';
    const container = folder.querySelector('span');
    container.hidden = !place;
    container.textContent = place && place+' ·';
    const isolated = sandbox && !native && !current?.host_folders;
    folder.querySelector('use').setAttribute('href', isolated ? '#i-locked-folder' : '#i-folder');
    const pickerLabel = 'Choose a folder';
    const unavailable = modelOnly && !native;
    folder.title = textOnly || unavailable ? pickerLabel : (native || current?.host_folders ? 'Private host folder · ' : '') + root;
    folder.querySelector('strong').textContent = textOnly ? 'Folders' : unavailable ? 'Choose a folder' : label;
    folder.hidden = Boolean(textOnly && hosted.spaces.length < 2 && !hosted.can_create);
    folder.setAttribute('aria-label',textOnly || unavailable ? pickerLabel : [pickerLabel,place,label].filter(Boolean).join(' · '));
    folder.disabled = busy || Boolean(created);
    find('draft-clear-folder').hidden = folder.hidden || folder.disabled || project == null;
    const picker = find('draft-model'), conn = connection(model?.connection_id);
    if (personal) {
      const hint = find('connect-hint');
      panel.classList.toggle('needs-model',!conn && !personal.checking && !personal.failed);
      hint.hidden = Boolean(conn || personal.checking) && !personal.modelLocked && !personal.failed;
      hint.textContent = personal.failed ? 'Could not check saved keys. Try again or send to retry.'
        : personal.modelLocked ? 'macOS may ask to use your saved key when you send.'
        : 'Connect a model on this Mac or choose a host below.';
      const actions = panel.querySelector('.welcome-actions');
      actions.hidden = personal.checking || Boolean(conn && !personal.modelLocked && !personal.searchLocked && !personal.failed);
      find('connect-llm').textContent = conn ? personal.modelName+' ⌄' : personal.failed ? 'Retry' : 'Connect to LLM';
      find('connect-llm').title = conn ? 'Change model provider' : 'Connect to LLM';
      find('connect-llm').disabled = busy || Boolean(created);
      find('connect-search').disabled = busy;
      find('connect-search').textContent = personal.search ? 'Web search · '+personal.search : 'Add web search';
      find('enable-search').hidden = !personal.searchLocked;
      find('enable-search').disabled = busy;
      find('enable-search').setAttribute('aria-label','Enable '+personal.search+' search');
    }
    const id = model?.model_id || conn?.default_model;
    picker.textContent = id ? id.split('/').at(-1) : 'Choose model';
    picker.title = ['Select model',conn?.id || model?.connection_id,id,model?.provider_endpoint].filter(Boolean).join(' · ');
    picker.setAttribute('aria-label',picker.title);
    picker.disabled = !canPickModel();
    find('draft-limits').textContent = Object.keys(budget).length ? 'Limits set' : 'Limits';
    find('draft-limits').disabled = busy || Boolean(created);
    reasoningOptions(find('draft-reasoning'),conn?.id,id,model?.provider_endpoint,effort,
      value => { effort = value; save(); update(); },busy || Boolean(created));
    picker.hidden = Boolean(peopleOnly || (personal && !conn && !model));
    find('draft-limits').hidden = picker.hidden;
    if (peopleOnly) find('draft-reasoning').hidden = true;
    field.placeholder = peopleOnly ? 'Write a message…' : 'Ask a question or describe a task…';
    field.readOnly = busy;
    recovery.hidden = !missingImage;
    if (missingImage) recovery.firstElementChild.textContent = created?.pendingPost
      ? 'Delivery unconfirmed. Reattach the original image to retry, or check the chat first.'
      : 'Reattach your image to include it in this message.';
    send.disabled = busy || Boolean(missingImage) || (!field.value.trim() && !attachment);
    find('draft-attach').disabled = busy;
    find('draft-mention').disabled = busy;
    const remove = find('draft-remove');
    attachmentPreview(remove,attachment); remove.disabled = busy;
    find('draft-environment').inert = find('draft-destination').inert = busy || Boolean(created);
    if (personal) audience.disabled = busy || Boolean(created);
  }
  const people = () => personal || current?.host_folders ? [] : mentionOptions(hosted.members.filter(person => readers === null ||
    person.subject === hosted.account.subject || readers.includes(person.subject)));
  if (hosted) bindMentions(field, find('draft-mention'), find('draft-mentions'), people, () => { save(); update(); }, () => !peopleOnly);
  function chooseFolder(folder, onMac = false) {
    native = Boolean(onMac && hostFolders);
    project = folder;
    save(); update();
  }
  const projectDialog = find('draft-project-dialog');
  const localFolder = personal && (hostFolders || (!sandbox && !modelOnly));
  const canBrowse = !textOnly && !modelOnly && (personal ? sandbox : hosted.project_folders);
  const openProject = projectPicker(projectDialog, projectBase, canBrowse ? listProjects : null, chooseFolder);
  find('project-location').hidden = projectDialog.querySelector('ul').hidden = projectDialog.querySelector('footer').hidden = !canBrowse;
  find('project-location').querySelector('output').dataset.root = current?.host_folders ? 'Host folders'
    : current && !current.native ? current.name : sandbox ? 'Isolated folder' : 'Host folders';
  find('local-folder').hidden = !localFolder;
  find('native-note').hidden = !localFolder && !current?.host_folders;
  find('new-isolated').hidden = !sandbox;
  find('new-isolated').onclick = () => { chooseFolder(null); projectDialog.close(); field.focus(); };
  if (textOnly) projectDialog.querySelector('[role=status]').textContent = 'This chat is for messages only. Choose a shared folder to work with files.';
  else if (modelOnly) projectDialog.querySelector('[role=status]').textContent = localFolder
    ? 'Couldn’t prepare an isolated folder. Choose a private Mac folder, or chat without files.'
    : 'Couldn’t prepare an isolated folder. You can still chat without files.';
  find('draft-clear-folder').onclick = () => { chooseFolder(null); field.focus(); };
  find('draft-project').onclick = () => openProject(native ? '' : project || '', find('draft-project'));
  find('local-folder').onclick = async () => {
    if (!localFolder) return;
    projectDialog.close();
    try {
      const path = await window.webkit.messageHandlers.personal.postMessage('folder');
      if (path) chooseFolder(path, true);
      field.focus();
    } catch (error) { status.textContent = error.message; }
  };
  find('draft-limits').onclick = () => editLimits(budget,value => { budget=value; save(); update(); });
  find('draft-model').onclick = async () => {
    try {
      await pickModel({session:model, active:() => !panel.hidden && canPickModel(),
        choose(settings) { if (model?.connection_id !== settings.connection_id || model?.model_id !== settings.model_id || model?.provider_endpoint !== settings.provider_endpoint) effort = null; model = settings; save(); update(); }});
    } catch (error) { status.textContent = error.message; }
  };
  composerCommands(field,find('draft-attach'),[
    {name:'attach',label:'Attach image',control:find('draft-file'),add:true},
    {name:'folder',label:'Choose folder',control:find('draft-project')},
    {name:'members',label:'Chat members',control:audience},
    {name:'mention',label:'Mention someone',control:find('draft-mention')},
    {name:'model',label:'Select model',control:find('draft-model')},
    {name:'provider',label:'Model provider',control:find('connect-llm'),add:true},
    {name:'search',label:'Web search provider',control:find('connect-search'),add:true},
    {name:'limits',label:'Edit limits',control:find('draft-limits'),add:true},
    {name:'settings',label:'Open settings',control:document.getElementById('settings')},
  ]);
  find('draft-file').onchange = async event => {
    const file = event.target.files[0]; event.target.value = '';
    if (!file) return;
    busy = true; update();
    try {
      const image = await imageInput(file);
      const pending = created?.pendingPost;
      if (missingImage && pending && (missingImage.hash !== image.hash || missingImage.type !== image.media_type)) {
        throw new Error('Choose the same image to retry this message.');
      }
      attachment = {name:file.name,image};
      if (missingImage && pending) pending.attachment = attachment;
      missingImage = null;
      status.textContent = '';
      save();
    }
    catch (error) { status.textContent = error.message; }
    finally { busy = false; update(); }
  };
  recovery.lastElementChild.onclick = find('draft-remove').onclick = () => {
    if (busy) return;
    if (created?.pendingPost) created.pendingPost = null;
    missingImage = attachment = null;
    status.textContent = '';
    save(); update(); field.focus();
  };
  if (hosted && !current?.host_folders) audience.onclick = async () => {
    try {
      await refresh();
      if (panel.hidden || busy || created) return;
      const apply = (value, human) => {
        readers = value; peopleOnly = textOnly || human;
        save(); update(); field.focus();
      };
      chooseAudience(hosted.members.map(person => person.subject).filter(id => id !== hosted.account.subject),
        apply, name, {readers, apply:'Apply',anchor:audience,peopleOnly:textOnly ? undefined : peopleOnly,
          invite:workspaceActions.invite && ((value,human) => workspaceActions.invite({
            title:'a new chat', draft:true, guestFiles:sandbox, agent:!human && !textOnly, async resolve(title) {
              apply(value,human);
              busy = true; update();
              try {
                await ensureChat(title);
                const id = created.session.session_id;
                // A link makes a real conversation. Keep the private draft in its
                // composer so new arrivals and messages are visible immediately.
                if (!panel.hidden && location.hash === '#new-chat' && !missingImage) {
                  const unsent = {text:field.value,attachment};
                  resetDraft();
                  await opened(id,unsent);
                }
                return id;
              } finally { busy = false; save(); update(); }
            },
          }))});
    } catch (error) { status.textContent = error.message; }
  };
  field.addEventListener('input', () => { save(); update(); });
  field.addEventListener('keydown', event => {
    if (!event.defaultPrevented && !event.isComposing && event.key === 'Enter' && !event.shiftKey && enterToSend()) {
      event.preventDefault(); form.requestSubmit();
    }
  });
  function resetDraft() {
    created = creation = attachment = null;
    field.value = status.textContent = '';
    readers = []; peopleOnly = textOnly; native = false; project = null;
    model = null; budget = {}; effort = null;
    save();
  }
  async function ensureChat(title) {
    if (!created) {
      const signature = JSON.stringify([title,readers,project,native,peopleOnly,model,budget,effort,connection(model?.connection_id)?.id]);
      if (creation?.signature !== signature) creation = {id:messageId(),signature,modelId:model?.model_id || connection()?.default_model};
      const firstModel = model || (creation.modelId ? {model_id:creation.modelId} : null);
      save();
      created = await create(title,readers,creation.id,textOnly ? '' : project,peopleOnly ? null : firstModel,peopleOnly ? {} : budget,native,peopleOnly);
      save();
    }
    if (model && !peopleOnly) await configure(created,model);
    if (effort && !peopleOnly) await setEffort(created,effort);
  }
  form.onsubmit = async event => {
    event.preventDefault();
    const text = field.value.trim();
    if (busy || missingImage || (!text && !attachment)) return;
    busy = true; update(); status.textContent = 'Sending…';
    try {
      if (personal && !created) {
        if (personal.modelLocked) status.textContent = 'Waiting for Keychain…';
        if (!await personal.prepare(model?.connection_id)) {
          status.textContent = '';
          return personal.open('model');
        }
        status.textContent = 'Sending…';
      }
      const words = Array.from((text || attachment.name).replace(/\s+/gu,' '));
      await ensureChat(words.length > 56 ? words.slice(0,55).join('').trimEnd()+'…' : words.join(''));
      const receipt = post(created,text,attachment,people());
      save();
      await receipt;
      const id = created.session.session_id;
      resetDraft();
      if (!panel.hidden && location.hash === '#new-chat') await opened(id);
    } catch (error) {
      save();
      status.textContent = error.message;
      if (created) status.textContent += error.status === 409 && !created.draftModelApplied
        ? ' Choose a provider again before sending.' : ' Your chat exists. Send again to retry here.';
    } finally { busy = false; update(); }
  };
  update();
  return {panel, update,
    canShareWith(peer) {
      // Never retarget an existing private draft or an uncertain first post.
      return hosted && !textOnly && !current?.host_folders && !modelOnly && !busy && !created && !creation &&
        !peopleOnly && project == null &&
        !field.value && !attachment && !missingImage && !readers?.length && readers !== null &&
        peer !== hosted.account.subject && hosted.members.some(p => p.subject === peer);
    },
    shareWith(peer) {
      if (!this.canShareWith(peer)) return;
      readers = [peer];
      save(); update();
      find('draft-project').click();
    },
    useFolder(path) {
      if (busy || created || panel.hidden) return;
      chooseFolder(path); field.focus();
    },
    show(open) {
      const entering = open && panel.hidden;
      panel.hidden = !open;
      if (entering) { update(); field.focus({preventScroll:true}); }
    },
  };
}
