// Browser-local navigation for a recorded workspace and its prototype chats.
import {messageId} from './live.mjs';

import {$, button, element} from './dom.mjs';

export function previewSpaces(recording) {
  const root = recording.sessions.find(v => v.session.session_id === recording.root);
  const study = {id:recording.root, name:root?.session.display_name || 'Study workspace'};
  const key = 'belltower.preview.spaces.' + study.id;
  function savedSpaces() {
    try { return JSON.parse(localStorage.getItem(key)) || []; } catch { return []; }
  }
  try { study.name = localStorage.getItem(key + '.name') || study.name; } catch {}
  const requested = new URL(location.href).searchParams.get('space');
  const current = savedSpaces().find(space => space.id === requested) || study;

  return {current, isStudy:current.id === study.id, bind() {
    bindSpaces(current, () => [study, ...savedSpaces()], (name) => {
      const members = [...new Set($('space-members').value.split(',').map(s => s.trim()).filter(Boolean))];
      const space = {id:messageId(), name, members};
      localStorage.setItem(key, JSON.stringify([...savedSpaces(), space]));
      return space;
    }, {defaultId:study.id, localPreview:true, rename(name) {
      if (current.id === study.id) localStorage.setItem(key+'.name',name);
      else localStorage.setItem(key,JSON.stringify(savedSpaces().map(space => space.id === current.id ? {...space,name} : space)));
    }});
  }};
}

export function bindSpaces(current, available, createSpace, {defaultId, invite, remove, rename, localPreview} = {}) {
  const dialog = $('spaces-dialog'), form = $('space-form'), list = $('space-list'), input = $('space-name');
  const pick = $('workspace-picker'), compact = $('compact-space');
  let editing = false;
  function label() {
    for (const control of [pick, compact]) {
      control.textContent = current.name;
      control.setAttribute('aria-label', 'Switch workspace: '+current.name);
      control.title = current.name;
    }
  }
  function show(title) {
    $('spaces-title').textContent = title;
    if (!dialog.open) dialog.showModal();
  }
  function go(space) {
    dialog.close();
    if (space.id === current.id) return;
    const url = new URL('/workspace', location.origin);
    if (space.id !== defaultId) url.searchParams.set('space',space.id);
    location.assign(url);
  }
  function edit(isRename) {
    editing = isRename;
    list.hidden = true; form.hidden = false; form.reset();
    for (const el of form.querySelectorAll('[for=space-members], #space-members, small')) el.hidden = isRename || !defaultId;
    form.querySelector('[type=submit]').textContent = isRename ? 'Save name' : 'Create workspace';
    input.setCustomValidity(''); input.value = isRename ? current.name : '';
    show(isRename ? 'Rename workspace' : 'New workspace');
    input.select(); input.focus();
  }
  function showList(title,rows) {
    form.hidden = true; list.hidden = false; list.replaceChildren(...rows); show(title);
  }
  function chooseSpace() {
    const rows = available().map(space => {
      const row = button(space.name,() => go(space),'sidebar-item');
      if (space.id === current.id) row.setAttribute('aria-current','true');
      return row;
    });
    rows.push(button('New workspace',() => edit(false),'sidebar-item'));
    showList('Workspaces',rows);
  }
  function manage() {
    const rows = [];
    if (rename) rows.push(button('Rename workspace',() => edit(true),'sidebar-item'));
    rows.push(button('Switch workspace',chooseSpace,'sidebar-item'));
    if (remove) rows.push(button('Delete workspace…',async event => {
      if (!confirm('Delete “'+current.name+'” for everyone? Its chats, traces and shared files will be erased.')) return;
      event.currentTarget.disabled = true;
      try { await remove(); location.assign('/workspace'); }
      catch (error) { showList('Workspace actions',[element('p',error.message),button('Back',manage,'sidebar-item')]); }
    },'sidebar-item'));
    showList('Workspace actions',rows);
  }
  $('create-space').onclick = () => edit(false);
  $('invite-space').hidden = !invite && !localPreview;
  $('invite-space').onclick = async () => {
    if (!invite) {
      showList('Invite to workspace',[element('p','Invitations are available on a hosted workspace. This example runs on this device.')]);
      return;
    }
    showList('Invite to workspace',[element('p','Creating invitation…')]);
    try {
      const {url} = await invite();
      const link = element('input'); link.readOnly = true; link.value = url;
      link.setAttribute('aria-label','Single-use workspace invitation');
      list.replaceChildren(link,button('Copy invitation',async event => {
        const trigger = event.currentTarget;
        try { await navigator.clipboard.writeText(url); trigger.textContent = 'Copied'; }
        catch { link.focus(); link.select(); }
      },'control'));
      link.select();
    } catch (error) { list.replaceChildren(element('p',error.message)); }
  };
  $('manage-space').onclick = manage;
  $('space-actions').hidden = false; pick.hidden = false; $('brand-name').hidden = true;
  pick.onclick = chooseSpace; compact.onclick = chooseSpace; label();
  input.oninput = () => input.setCustomValidity('');
  form.onsubmit = async event => {
    event.preventDefault();
    const name = input.value.trim();
    if (!name) { input.setCustomValidity('Enter a workspace name.'); input.reportValidity(); return; }
    const submit = form.querySelector('[type=submit]'); submit.disabled = true;
    try {
      if (editing) { await rename(name); current.name = name; label(); dialog.close(); }
      else go(await createSpace(name));
    } catch (error) { input.setCustomValidity(error.message); input.reportValidity(); }
    finally { submit.disabled = false; }
  };
}

// null means everyone, [] means just me, and names are additional readers.
export function audienceLabel(audience) {
  if (!audience) return 'Everyone in this workspace';
  return audience.length ? ['You', ...audience].join(', ') : 'Just me';
}

export function chooseAudience(audience, names, editable, onApply, display = name => name) {
  const form = $('audience-form'), dialog = $('audience-dialog');
  const list = $('audience-people'), save = $('apply-audience');
  const mode = form.elements.audience;
  list.replaceChildren(...names.map(name => {
    const label = document.createElement('label'), input = document.createElement('input');
    input.type = 'checkbox'; input.value = name; input.checked = Boolean(audience?.includes(name));
    label.append(input, document.createTextNode(display(name)));
    return label;
  }));
  form.querySelector('[value="people"]').disabled = !names.length;
  mode.value = audience ? (audience.length ? 'people' : 'solo') : 'everyone';
  function update() {
    list.hidden = mode.value !== 'people';
    save.disabled = !list.hidden && !list.querySelector(':checked');
  }
  save.textContent = editable ? 'Done' : 'Start new chat';
  form.onchange = update;
  form.onsubmit = event => {
    event.preventDefault();
    if (save.disabled) return;
    const readers = mode.value === 'everyone' ? null : mode.value === 'solo' ? []
      : Array.from(list.querySelectorAll(':checked'), input => input.value);
    dialog.close();
    onApply(readers);
  };
  update();
  dialog.showModal();
}

for (const id of ['spaces-dialog', 'audience-dialog', 'chat-menu']) {
  const dialog = $(id);
  dialog.onclick = event => {
    if (event.target !== dialog) return;
    const rect = dialog.getBoundingClientRect();
    if (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom) dialog.close();
  };
}

// Local prototype of a human-only conversation. It has no model or network client.
export function directMessages({storageKey, roster, own, name, avatar, enterToSend, onSelect}) {
  const notes = new Map(), drafts = new Map();
  const input = $('direct-input'), thread = $('direct-thread');
  try {
    for (const [id, messages] of JSON.parse(sessionStorage.getItem(storageKey) || '[]')) notes.set(id,messages);
  } catch {}
  let contact;
  function directory() {
    $('direct-list').hidden = false;
    $('contacts').replaceChildren(...roster().map(id => {
      const label = name(id) + (id === own() ? ' (you)' : '');
      const item = button(null,() => onSelect(id),'sidebar-item');
      item.append(avatar(id),element('span',label));
      if (id === contact) item.setAttribute('aria-current','page');
      return item;
    }));
  }
  function show(id) {
    if (contact) drafts.set(contact,input.value);
    contact = id && roster().includes(id) ? id : null;
    $('direct-view').hidden = !contact; $('workspace').hidden = Boolean(contact);
    directory();
    if (!contact) return;
    $('direct-title').textContent = name(id) + (id === own() ? ' (you)' : '');
    input.placeholder = 'Message ' + name(id) + '…';
    input.value = drafts.get(id) || '';
    paint();
  }
  function paint() {
    const messages = notes.get(contact) || [];
    thread.replaceChildren(...messages.map(message => {
      const row = element('article',null,'message user initiating-speaker');
      row.append(element('strong',name(own()),'message-meta'),element('div',message,'bubble'));
      return row;
    }));
    if (!messages.length) thread.append(element('p','Start a conversation with '+name(contact)+'.','empty'));
    thread.scrollTop = thread.scrollHeight;
    $('direct-send').disabled = !input.value.trim();
  }
  input.oninput = () => { $('direct-send').disabled = !input.value.trim(); };
  input.onkeydown = event => {
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing && enterToSend()) {
      event.preventDefault(); input.form.requestSubmit();
    }
  };
  input.form.onsubmit = event => {
    event.preventDefault();
    if (!contact || !input.value.trim()) return;
    notes.set(contact,[...(notes.get(contact) || []), input.value.trim()]);
    try { sessionStorage.setItem(storageKey, JSON.stringify([...notes])); } catch {}
    input.value = ''; drafts.delete(contact); paint(); input.focus();
  };
  return {show, directory};
}
