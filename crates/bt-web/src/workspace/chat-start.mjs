import {ownedHosts} from './host-directory.mjs';
import {chooseAudience} from './preview.mjs';
import {bindMentions, mentionOptions} from './mentions.mjs';
import {element, showPicker} from './dom.mjs';
import {routerSubject, workspacePath, imageInput, messageId} from './live.mjs';

export function browserChatDirectory(hosted) {
  const routed = /^\/connect\/[a-f0-9]{64}\/workspace$/;
  const account = routerSubject && (hosted.account.orcid || hosted.account.subject) === routerSubject && routed.test(workspacePath)
    ? routerSubject : null;
  const index = account && 'belltower.hosts.v1.'+encodeURIComponent(account)+'.';
  const prefix = 'belltower.recents.'+encodeURIComponent(account || hosted.account.subject)+'.';
  const here = hosted.spaces.map(space => {
    return {key:workspacePath+'?space='+encodeURIComponent(space.id), route:workspacePath, id:space.id,
      name:space.name, device:Boolean(hosted.device), ownerName:space.owner === hosted.account.subject ? 'You' :
        hosted.members.find(person => person.subject === space.owner)?.name || space.owner};
  });
  const directory = [...here];
  if (index) {
    try {
      localStorage.setItem(index+workspacePath,JSON.stringify(here));
      for (const key of Object.keys(localStorage)) {
        const route = key.slice(index.length);
        if (!key.startsWith(index) || route === workspacePath || !routed.test(route)) continue;
        for (const e of JSON.parse(localStorage.getItem(key)) || [])
          if (e.route === route && e.key === route+'?space='+encodeURIComponent(e.id)) directory.push(e);
      }
    } catch { /* Opening the current host does not require a saved directory. */ }
  }
  for (const entry of directory) {
    let recent = [];
    try {
      const saved = JSON.parse(localStorage.getItem(prefix+entry.key));
      if (Array.isArray(saved)) recent = saved;
    } catch {}
    entry.recent = recent;
  }
  let hosts = [];
  const show = window.mountChatDirectory({
    openHost(route) {
      if (hosts.some(host => host.route === route && host.online)) location.assign(route);
    },
    open(key, kind, id) {
      const entry = directory.find(e => e.key === key);
      if (!entry) return;
      const url = new URL(entry.route, location.origin);
      url.searchParams.set('space',entry.id);
      if (kind === 'workspace' && entry.recent.length) ({kind,id} = entry.recent[0]);
      if (kind === 'chat') url.searchParams.set('task',id);
      if (kind === 'dm') url.hash = 'dm/'+encodeURIComponent(id);
      if (kind === 'new') url.hash = 'new-chat';
      location.assign(url);
    },
    join:document.getElementById('draft-join')?.hidden ? null : () => document.getElementById('draft-join').click(),
    create:() => document.getElementById('draft-new-workspace').click(),
    remember(key, recent) {
      try { localStorage.setItem(prefix+key,JSON.stringify(recent)); } catch {}
    },
  });
  const active = here.find(e => e.id === hosted.space)?.key;
  show(directory,active);
  if (account) ownedHosts().then(list => { hosts = list; show(directory,active,hosts); }).catch(() => {});
  const nav = element('nav',null,'web-workspaces'), picker = element('select',null,'web-scope');
  nav.setAttribute('aria-label','Filter chats by workspace');
  picker.setAttribute('aria-label','Filter chats by workspace');
  const shortcuts = [{key:'',name:'All chats'},...directory];
  function filter(key) {
    show.filter(key); picker.value = key;
    for (const button of nav.children) {
      if (button.value === key) button.setAttribute('aria-current','true');
      else button.removeAttribute('aria-current');
    }
    if (!document.getElementById('notification-list').hidden) document.getElementById('back-chats').click();
  }
  for (const entry of shortcuts) {
    const mark = entry.key ? entry.name.trim().split(/\s+/u).map(part => Array.from(part)[0]).slice(0,2).join('').toUpperCase() : 'B';
    const button = element('button',mark); button.type = 'button'; button.value = entry.key;
    const name = entry.key ? entry.name + (entry.ownerName ? ' · '+entry.ownerName : '') : entry.name;
    button.title = name; button.setAttribute('aria-label',name); button.onclick = () => filter(entry.key);
    if (entry.key) button.dataset.tone = [...entry.key].reduce((n,c) => (n*31+c.charCodeAt(0))>>>0,0)%4;
    nav.append(button); picker.append(new Option(name,entry.key));
  }
  picker.onchange = () => filter(picker.value);
  document.querySelector('#app > .rail').prepend(nav);
  document.querySelector('.sidebar-header').prepend(picker); filter('');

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
      if (error.status === 409 || (error.status === 404 && !folder)) {
        folder = ''; list.replaceChildren(); path.textContent = '/'; path.title = '/workspace';
        back.disabled = true; use.disabled = false; use.textContent = 'Use workspace files';
        status.textContent = 'This host supports the workspace root only.';
      } else status.textContent = error.message;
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
export function newChatComposer({hosted, projectBase = '/workspace', workspaceActions, storageKey, name, refresh, create, resume, post, opened, enterToSend, listProjects, connection, pickModel, configure, editLimits, reasoningOptions, setEffort}) {
  const panel = element('main', null, 'workspace new-conversation');
  panel.id = 'chat-draft'; panel.hidden = true;
  panel.setAttribute('aria-labelledby', 'draft-title');
  panel.innerHTML = `<div class="draft-welcome"><h1 id="draft-title">Start a chat</h1></div>
    <form class="draft-form"><div class="draft-card">
    <div class="draft-usage" role="group" aria-label="New task usage"><span>0 tokens <small>($0)</small></span>
      <button type="button" class="text-button" id="draft-limits" aria-haspopup="dialog">Limits</button></div>
    <div class="compose-box">
      <div id="draft-mentions" role="listbox" aria-label="Mention someone" hidden></div>
      <input id="draft-file" type="file" accept="image/png,image/jpeg,image/gif,image/webp" hidden>
      <button id="draft-remove" type="button" class="compose-control" hidden></button>
      <textarea id="draft-input" rows="2" aria-label="First message" aria-autocomplete="list" aria-controls="draft-mentions" placeholder="Write a message…"></textarea>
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
    <button id="draft-new-workspace" type="button">New workspace</button>
    <button id="draft-join" type="button">Join a workspace</button>
    <button id="draft-invite" type="button">Invite people</button>
  </div>
  <dialog id="draft-join-dialog" class="project-picker" aria-labelledby="draft-join-title">
    <form><h2 id="draft-join-title">Join a workspace</h2>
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
  const current = hosted.spaces.find(space => space.id === hosted.space);
  find('draft-new-workspace').onclick = workspaceActions.create;
  const invite = find('draft-invite');
  invite.hidden = !workspaceActions.invite;
  invite.title = 'Invite people to '+current.name;
  invite.onclick = workspaceActions.invite;
  // A device workspace knows its public router. Routed workspaces use their own origin.
  const route = new URL(hosted.public_route || workspacePath, location.origin);
  const routed = /^\/connect\/[a-f0-9]{64}\/workspace$/;
  const join = find('draft-join-dialog'), link = find('draft-join-link');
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
      link.setCustomValidity('Enter a workspace invitation or chat link from '+route.host+'.');
      link.reportValidity(); return;
    }
    join.close(); location.assign(target.href);
  };
  const field = find('draft-input'), audience = find('draft-audience'), status = find('draft-status');
  const form = panel.querySelector('form'), send = find('draft-send');
  const key = storageKey + '.new-chat';
  let readers = [], project = '', model = null, created, creation, attachment, budget = {}, effort = null, busy = false;
  try {
    const draft = JSON.parse(sessionStorage.getItem(key));
    if (draft && typeof draft.text === 'string') {
      field.value = draft.text;
      readers = Array.isArray(draft.readers) ? draft.readers : null;
      project = typeof draft.project === 'string' ? draft.project : '';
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
      if (field.value || readers === null || readers.length || project || model || effort || Object.keys(budget).length || created) sessionStorage.setItem(key, JSON.stringify({text:field.value,readers,project,model,budget,effort,
        creation,session:created?.session.session_id,branch:created?.branch,modelApplied:created?.draftModelApplied,pending:!attachment ? created?.pendingPost : undefined}));
      else sessionStorage.removeItem(key);
    } catch {}
  }
  const canPickModel = () => !busy && (!created || (!created.draftModelApplied && !created.pendingPost));
  function update() {
    const members = readers === null ? 'Everyone' : readers.length ? ['You', ...readers.map(name)].join(', ') : 'Only you';
    const ids = new Set([hosted.account.subject,...(readers ?? hosted.members.map(person => person.subject))]);
    audience.querySelector('strong').textContent = 'Members ('+ids.size+')';
    audience.title = members;
    audience.querySelector('strong').textContent += readers?.length === 0 ? ' · Only you' : '';
    audience.disabled = busy || Boolean(created);
    const folder = find('draft-project');
    folder.querySelector('strong').textContent = project ? projectBase+'/'+project : 'Folder';
    folder.title = project ? projectBase+'/'+project : projectBase;
    folder.hidden = Boolean(hosted.text_only);
    folder.disabled = busy || Boolean(created);
    const picker = find('draft-model'), conn = connection();
    const id = model?.model_id || conn?.default_model;
    picker.textContent = id ? id.split('/').at(-1) : 'Choose model';
    picker.title = ['Select model',id,model?.provider_endpoint].filter(Boolean).join(' · ');
    picker.setAttribute('aria-label',picker.title);
    picker.disabled = !canPickModel();
    find('draft-limits').textContent = Object.keys(budget).length ? 'Limits set' : 'Limits';
    find('draft-limits').disabled = busy || Boolean(created);
    reasoningOptions(find('draft-reasoning'),conn?.id,id,model?.provider_endpoint,effort,
      value => { effort = value; save(); update(); },busy || Boolean(created));
    for (const name of ['draft-model','draft-limits']) find(name).hidden = Boolean(hosted.text_only);
    if (hosted.text_only) find('draft-reasoning').hidden = true;
    field.readOnly = busy;
    send.disabled = busy || (!field.value.trim() && !attachment);
    find('draft-attach').disabled = busy;
    find('draft-mention').disabled = busy;
    const remove = find('draft-remove');
    remove.hidden = !attachment; remove.disabled = busy;
    if (attachment) remove.textContent = attachment.name+' ×';
    find('draft-destination').inert = busy || Boolean(created);
  }
  const people = () => mentionOptions(hosted.members.filter(person => readers === null ||
    person.subject === hosted.account.subject || readers.includes(person.subject)));
  bindMentions(field, find('draft-mention'), find('draft-mentions'), people, () => { save(); update(); }, !hosted.text_only);
  const openProject = projectPicker(find('draft-project-dialog'), projectBase, listProjects, folder => { project = folder; save(); update(); });
  find('draft-project').onclick = () => openProject(project,find('draft-project'));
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
      if (!created) {
        const words = Array.from((text || attachment.name).replace(/\s+/gu,' '));
        const title = words.length > 56 ? words.slice(0,55).join('').trimEnd()+'…' : words.join('');
        const signature = JSON.stringify([title,readers,project,model,budget,effort]);
        if (creation?.signature !== signature) creation = {id:messageId(),signature,modelId:model?.model_id || connection()?.default_model};
        const firstModel = model || (creation.modelId ? {model_id:creation.modelId} : null);
        save();
        created = hosted.text_only ? await create(title,readers,creation.id,'',null,{})
          : await create(title,readers,creation.id,project,firstModel,budget);
      }
      if (model && !hosted.text_only) await configure(created,model);
      if (effort && !hosted.text_only) await setEffort(created,effort);
      const receipt = post(created,text,attachment,people());
      save();
      await receipt;
      const id = created.session.session_id;
      created = creation = attachment = null; field.value = ''; readers = []; project = ''; model = null; budget = {}; effort = null; save(); status.textContent = '';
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
