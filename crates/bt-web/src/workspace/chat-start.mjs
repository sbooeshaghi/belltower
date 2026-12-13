import {chooseAudience} from './preview.mjs';
import {bindMentions, mentionOptions} from './mentions.mjs';
import {attachmentPreview, button, element, showPicker} from './dom.mjs';
import {liveClient, ownedHosts, routerSubject, workspacePath, imageInput, messageId} from './live.mjs';

import {timestamp} from './thread.mjs';

function storedList(key) {
  try { const value = JSON.parse(localStorage.getItem(key)); return Array.isArray(value) ? value : undefined; } catch {}
}
function saveList(key, items) {
  try { localStorage.setItem(key,JSON.stringify(items)); } catch {}
}

export function chatSummary(s) {
  // Only the leaf goes into a cross-host directory.
  const folder = s.folder || s.project_root?.split(/[\\/]/).filter(Boolean).at(-1) || '';
  return {kind:'chat',id:s.session_id,title:s.display_name || 'New chat',folder,
    updated:timestamp(s.updated_at ?? s.created_at).getTime() || 0};
}

function conversationItems(listing,members,account) {
  const people = members.map(({subject,name}) => {
    const label = name && members.some(p => p.subject !== subject && p.name === name) ? name+' · '+subject : name || subject;
    return {kind:'dm',id:subject,title:label+(subject === account ? ' (you)' : ''),updated:timestamp(listing.direct_updated?.[subject]).getTime() || 0};
  });
  return [...listing.sessions.map(chatSummary),...people];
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
  const hostIndex = account && 'belltower.hosts.v1.'+accountKey+'.';
  const prefix = 'belltower.recents.'+accountKey+'.', cache = 'belltower.conversations.'+accountKey+'.';
  const here = hosted.spaces.map(space => ({key:workspacePath+'?space='+encodeURIComponent(space.id), route:workspacePath,
    id:space.id,name:space.name,device:Boolean(hosted.device),sharing:space.sharing,
    ownerName:space.owner === subject ? 'You' : hosted.members.find(person => person.subject === space.owner)?.name || space.owner}));
  const directory = [...here];
  if (!desktop && hostIndex) {
    saveList(hostIndex+workspacePath,here);
    try {
      for (const key of Object.keys(localStorage)) {
        const route = key.slice(hostIndex.length);
        if (!key.startsWith(hostIndex) || route === workspacePath || !routed.test(route)) continue;
        for (const e of storedList(key) || []) if (e.route === route && e.key === route+'?space='+encodeURIComponent(e.id)) directory.push(e);
      }
    } catch {}
  }
  let hosts = [];
  const current = here.find(e => e.id === active);
  for (const e of directory) {
    e.recent = storedList(prefix+e.key) || [];
    e.catalog = storedList(cache+e.key);
  }
  // Only this host's own snapshots enter its DOM. The Mac combines other hosts in an isolated world.
  const snapshots = desktop && document.getElementById('host-conversations');
  const show = !desktop && window.mountChatDirectory({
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
    remember:(key,recent) => saveList(prefix+key,recent),
  });
  const paint = () => { if (show) show(directory,current.key,hosts); };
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
  const update = live => publish(current,conversationItems(live,live.members || hosted.members,subject));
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
          publish(e,conversationItems(list,members,subject));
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
    if (account) ownedHosts().then(list => { hosts = list; paint(); }).catch(() => {});
  }
  return update;
}

// Browse the selected workspace without creating a chat or accessing another chat's history.
function projectPicker(dialog, projectBase, listProjects, choose) {
  const title = dialog.querySelector('h2'), path = dialog.querySelector('output');
  const list = dialog.querySelector('ul'), status = dialog.querySelector('[role=status]');
  const [back, close, more, use] = dialog.querySelectorAll('button');
  let folder = '', cursor, revision = 0;
  async function load(next, append = false) {
    const current = ++revision;
    if (!append) { folder = next; cursor = null; list.replaceChildren(); list.scrollTop = 0; }
    use.textContent = 'Use this folder';
    path.textContent = folder ? '/'+folder : '/';
    path.title = projectBase+(folder ? '/'+folder : '');
    status.textContent = 'Loading folders…';
    use.disabled = more.disabled = true; more.hidden = true; back.disabled = !folder;
    try {
      const data = await listProjects(folder,append ? cursor : '');
      if (!dialog.open || current !== revision) return;
      for (const name of data.folders) {
        const row = element('li'), button = element('button',name,'folder-choice');
        button.type = 'button'; button.onclick = () => load(folder ? folder+'/'+name : name);
        row.append(button); list.append(row);
      }
      cursor = data.after;
      more.hidden = !cursor; more.disabled = false; use.disabled = false;
      status.textContent = !list.children.length && !cursor ? 'No subfolders' : '';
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
  return (selected, anchor) => { showPicker(dialog, anchor); title.focus(); void load(selected); };
}

// A draft belongs to one authenticated workspace. No user text goes in the route.
export function newChatComposer({hosted, personal, modelOnly=false, sandbox=false, projectBase = '/workspace', workspaceActions = {}, storageKey, name, refresh, create, resume, post, opened, enterToSend, listProjects, connection, pickModel, configure, editLimits, reasoningOptions, setEffort}) {
  const panel = element('main', null, 'workspace new-conversation');
  panel.id = 'chat-draft'; panel.hidden = true;
  panel.setAttribute('aria-labelledby', 'draft-title');
  panel.innerHTML = `<div class="draft-welcome"><h1 id="draft-title">What are you working on?</h1></div>
    <form class="draft-form"><div class="draft-card">
    <div class="draft-usage" role="group" aria-label="New task usage"><span>0 tokens <small>($0)</small></span>
      <button type="button" class="text-button" id="draft-limits" aria-haspopup="dialog">Limits</button></div>
    <div class="compose-box">
      <div id="draft-mentions" role="listbox" aria-label="Mention someone" hidden></div>
      <input id="draft-file" type="file" accept="image/png,image/jpeg,image/gif,image/webp" hidden>
      <button id="draft-remove" type="button" class="compose-control" hidden></button>
      <textarea id="draft-input" rows="2" aria-label="First message" aria-autocomplete="list" aria-controls="draft-mentions" placeholder="Ask a question or describe a task…"></textarea>
      <div class="compose-actions"><button class="compose-control" id="draft-attach" type="button" aria-label="Attach image">＋</button>
        <button class="compose-control" id="draft-mention" type="button" aria-label="Mention someone">@</button>
        <label id="draft-reasoning" class="effort-choice" hidden><select aria-label="Reasoning level"></select></label>
        <button id="draft-model" class="compose-control" type="button" aria-haspopup="dialog">Model</button>
        <button id="draft-send" type="submit" aria-label="Send first message" title="Send message">↑</button></div>
    </div><div class="chat-context draft-context" role="group" aria-label="Chat context">
      <div id="draft-destination"></div>
      <button class="context-chip" type="button" id="draft-project" aria-haspopup="dialog" aria-expanded="false"><svg class="glyph" aria-hidden="true"><use href="#i-folder"></use></svg><strong></strong></button>
      <button class="context-chip" type="button" id="draft-audience" aria-haspopup="dialog" aria-expanded="false"><svg class="glyph" aria-hidden="true"><use href="#i-members"></use></svg><strong></strong></button>
    </div></div><p id="draft-status" role="status"></p>
  </form>
  <div hidden>
    <button id="draft-new-workspace" type="button">New container</button>
    <button id="draft-join" type="button">Join via link</button>
    <button id="draft-invite" type="button">Invite people</button>
  </div>
  <dialog id="draft-join-dialog" class="project-picker" aria-labelledby="draft-join-title">
    <form><h2 id="draft-join-title">Join via link</h2>
      <label for="draft-join-link">Invitation or chat link</label>
      <input id="draft-join-link" required spellcheck="false" autocomplete="off" placeholder="Paste an OpenSci link">
      <footer><button type="button" class="home-link">Cancel</button><button class="control">Open link</button></footer>
    </form>
  </dialog>
  <dialog id="draft-project-dialog" class="project-picker" aria-labelledby="project-title">
    <header><h2 id="project-title" tabindex="-1">Choose project folder</h2></header>
    <div class="folder-location"><button type="button" aria-label="Parent folder">↑</button><output></output>
    <button type="button" aria-label="Close folder picker">×</button></div>
    <ul aria-label="Folders"></ul><p role="status"></p>
    <footer><button type="button" class="text-button" hidden>More folders</button><button type="button" class="control">Use this folder</button></footer>
  </dialog>`;
  document.getElementById('workspace').after(panel);
  const find = id => panel.querySelector('#'+id);
  const current = hosted?.spaces.find(space => space.id === hosted.space);
  find('draft-new-workspace').onclick = workspaceActions.create;
  const invite = find('draft-invite');
  invite.hidden = !workspaceActions.invite;
  if (current) invite.title = 'Invite people to '+current.name;
  invite.onclick = workspaceActions.invite;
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
  const textOnly = hosted?.text_only;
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
    find('draft-mention').hidden = audience.hidden = true;
  }
  const key = storageKey + '.new-chat';
  let readers = [], project = null, model = null, created, creation, attachment, budget = {}, effort = null, busy = false;
  try {
    const draft = JSON.parse(sessionStorage.getItem(key));
    if (draft && typeof draft.text === 'string') {
      field.value = draft.text;
      readers = Array.isArray(draft.readers) ? draft.readers : null;
      project = typeof draft.project === 'string' ? draft.project : null;
      model = draft.model?.model_id ? draft.model : null;
      budget = draft.budget || {}; effort = draft.effort || null;
      creation = draft.creation;
      if (draft.session && draft.branch) created = resume(draft.session,draft.branch);
      if (created) {
        created.draftModelApplied = draft.modelApplied === true;
        if (draft.pending) created.pendingPost = draft.pending;
      }
    }
  } catch { /* Drafts also work in memory. */ }
  function save() {
    try {
      if (field.value || readers === null || readers.length || project != null || model || effort || Object.keys(budget).length || created) sessionStorage.setItem(key, JSON.stringify({text:field.value,readers,project,model,budget,effort,
        creation,session:created?.session.session_id,branch:created?.branch,modelApplied:created?.draftModelApplied,pending:!attachment ? created?.pendingPost : undefined}));
      else sessionStorage.removeItem(key);
    } catch {}
  }
  const canPickModel = () => !busy && (!created || (!created.draftModelApplied && !created.pendingPost));
  function update() {
    if (hosted) {
      const ids = new Set([hosted.account.subject,...(readers ?? hosted.members.map(person => person.subject))]);
      audience.querySelector('strong').textContent = 'Members ('+ids.size+')'+(readers?.length === 0 ? ' · Only you' : '');
      audience.title = readers === null ? 'Everyone' : readers.length ? ['You', ...readers.map(name)].join(', ') : 'Only you';
      audience.disabled = busy || Boolean(created);
    }
    const folder = find('draft-project');
    folder.title = personal ? project || projectBase : project ? projectBase+'/'+project : projectBase;
    folder.querySelector('strong').textContent = project == null ? 'New chat folder' : personal ? folder.title.split('/').pop() || '/' : folder.title;
    folder.hidden = !personal && !hosted.project_folders;
    if (modelOnly) {
      folder.querySelector('strong').textContent = 'Chat only · no tools or files';
      folder.title = 'Start Docker and reopen Belltower for isolated tools and files.';
    } else if (sandbox) {
      folder.title = projectBase+(project ? '/'+project : '');
      folder.querySelector('strong').textContent = 'Sandbox · '+(project ?? 'New chat folder');
    }
    folder.disabled = modelOnly || busy || Boolean(created);
    const picker = find('draft-model'), conn = connection();
    if (personal) {
      if (!created && model && conn && model.connection_id !== conn.id) {
        model = effort = creation = null;
        save();
      }
      const hint = find('connect-hint');
      panel.classList.toggle('needs-model',!conn && !personal.checking && !personal.failed);
      hint.hidden = Boolean(conn || personal.checking) && !personal.modelLocked && !personal.failed;
      hint.textContent = personal.failed ? 'Could not check saved keys. Try again or send to retry.'
        : personal.modelLocked ? 'macOS may ask to use your saved key when you send.'
        : 'Connect a model to start chatting. Web search is optional.';
      const actions = panel.querySelector('.welcome-actions');
      actions.hidden = personal.checking;
      find('connect-llm').textContent = conn ? personal.modelName+' ⌄' : personal.failed ? 'Retry' : 'Connect to LLM';
      find('connect-llm').title = conn ? 'Change model provider' : 'Connect to LLM';
      find('connect-llm').disabled = busy || Boolean(created);
      find('connect-search').disabled = busy;
      find('connect-search').textContent = personal.search ? 'Web search · '+personal.search : 'Add web search';
      find('enable-search').hidden = !personal.searchLocked;
      find('enable-search').disabled = busy;
      find('enable-search').setAttribute('aria-label','Enable '+personal.search+' search');
      panel.querySelector('.draft-usage').hidden = !conn;
    }
    const id = model?.model_id || conn?.default_model;
    picker.textContent = id ? id.split('/').at(-1) : 'Choose model';
    picker.title = ['Select model',id,model?.provider_endpoint].filter(Boolean).join(' · ');
    picker.setAttribute('aria-label',picker.title);
    picker.disabled = !canPickModel();
    find('draft-limits').textContent = Object.keys(budget).length ? 'Limits set' : 'Limits';
    find('draft-limits').disabled = busy || Boolean(created);
    reasoningOptions(find('draft-reasoning'),conn?.id,id,model?.provider_endpoint,effort,
      value => { effort = value; save(); update(); },busy || Boolean(created));
    picker.hidden = Boolean(textOnly || (personal && !conn));
    find('draft-limits').hidden = Boolean(textOnly);
    if (textOnly) find('draft-reasoning').hidden = true;
    field.readOnly = busy;
    send.disabled = busy || (!field.value.trim() && !attachment);
    find('draft-attach').disabled = busy;
    find('draft-mention').disabled = busy;
    const remove = find('draft-remove');
    attachmentPreview(remove,attachment); remove.disabled = busy;
    find('draft-destination').inert = busy || Boolean(created);
  }
  const people = () => personal ? [] : mentionOptions(hosted.members.filter(person => readers === null ||
    person.subject === hosted.account.subject || readers.includes(person.subject)));
  if (hosted) bindMentions(field, find('draft-mention'), find('draft-mentions'), people, () => { save(); update(); }, !textOnly);
  const openProject = projectPicker(find('draft-project-dialog'), projectBase, listProjects, folder => { project = folder; save(); update(); });
  find('draft-project').onclick = async () => {
    if (!personal || sandbox) return openProject(project || '',find('draft-project'));
    try {
      const path = await window.webkit.messageHandlers.personal.postMessage('folder');
      if (path) { project = path; save(); update(); }
      field.focus();
    } catch (error) { status.textContent = error.message; }
  };
  find('draft-limits').onclick = () => editLimits(budget,value => { budget=value; save(); update(); });
  find('draft-model').onclick = async () => {
    try {
      await pickModel({session:model, active:() => !panel.hidden && canPickModel(),
        choose(settings) { if (model?.model_id !== settings.model_id || model?.provider_endpoint !== settings.provider_endpoint) effort = null; model = settings; save(); update(); }});
    } catch (error) { status.textContent = error.message; }
  };
  find('draft-attach').onclick = () => find('draft-file').click();
  find('draft-file').onchange = async event => {
    const file = event.target.files[0]; event.target.value = '';
    if (!file) return;
    busy = true; update();
    try { attachment = {name:file.name,image:await imageInput(file)}; }
    catch (error) { status.textContent = error.message; }
    finally { busy = false; update(); }
  };
  find('draft-remove').onclick = () => { attachment = null; update(); field.focus(); };
  audience.onclick = async () => {
    try {
      await refresh();
      if (panel.hidden || busy || created) return;
      chooseAudience(hosted.members.map(person => person.subject).filter(id => id !== hosted.account.subject),
        value => { readers = value; save(); update(); field.focus(); }, name, {readers, apply:'Apply',anchor:audience,invite:workspaceActions.invite});
    } catch (error) { status.textContent = error.message; }
  };
  field.addEventListener('input', () => { save(); update(); });
  field.addEventListener('keydown', event => {
    if (!event.defaultPrevented && !event.isComposing && event.key === 'Enter' && !event.shiftKey && enterToSend()) {
      event.preventDefault(); form.requestSubmit();
    }
  });
  form.onsubmit = async event => {
    event.preventDefault();
    const text = field.value.trim();
    if (busy || (!text && !attachment)) return;
    busy = true; update(); status.textContent = 'Sending…';
    try {
      if (personal && !created) {
        if (personal.modelLocked) status.textContent = 'Waiting for Keychain…';
        if (!await personal.prepare()) {
          status.textContent = '';
          return personal.open('model');
        }
        status.textContent = 'Sending…';
      }
      if (!created) {
        const words = Array.from((text || attachment.name).replace(/\s+/gu,' '));
        const title = words.length > 56 ? words.slice(0,55).join('').trimEnd()+'…' : words.join('');
        const signature = JSON.stringify([title,readers,project,model,budget,effort,...(personal ? [connection().id] : [])]);
        if (creation?.signature !== signature) creation = {id:messageId(),signature,modelId:model?.model_id || connection()?.default_model};
        const firstModel = model || (creation.modelId ? {model_id:creation.modelId} : null);
        save();
        created = textOnly ? await create(title,readers,creation.id,'',null,{})
          : await create(title,readers,creation.id,project,firstModel,budget);
      }
      if (model && !textOnly) await configure(created,model);
      if (effort && !textOnly) await setEffort(created,effort);
      const receipt = post(created,text,attachment,people());
      save();
      await receipt;
      const id = created.session.session_id;
      created = creation = attachment = null; field.value = ''; readers = []; project = null; model = null; budget = {}; effort = null; save(); status.textContent = '';
      if (!panel.hidden && location.hash === '#new-chat') await opened(id);
    } catch (error) {
      save();
      status.textContent = error.message;
      if (created) status.textContent += error.status === 409 && !created.draftModelApplied
        ? ' Choose a provider again before sending.' : ' Your chat exists. Send again to retry here.';
    } finally { busy = false; update(); }
  };
  update();
  return {panel, update, useFolder(path) {
    if (busy || created || panel.hidden) return;
    project = path; save(); update(); field.focus();
  }, show(open) {
    const entering = open && panel.hidden;
    panel.hidden = !open;
    if (entering) { update(); field.focus({preventScroll:true}); }
  }};
}
