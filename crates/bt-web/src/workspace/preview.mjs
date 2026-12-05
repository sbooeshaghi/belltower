// Browser-local navigation for a recorded workspace and its prototype chats.
import {messageId} from './live.mjs';

import {$, button, dropdown, element} from './dom.mjs';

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
  const trigger = $('manage-space'), menu = $('workspace-menu'), actions = dropdown(menu);
  let editing = false;
  function label() {
    $('workspace-name').textContent = current.name;
    $('workspace-name').title = current.name;
    trigger.setAttribute('aria-label','Workspace menu for '+current.name);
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
  function manage() {
    const entry = (text, act) => button(text, () => { actions.close(); return act(); }, 'sidebar-item');
    const rows = available().map(space => {
      const row = entry(space.name, () => go(space));
      if (space.id === current.id) row.setAttribute('aria-current','true');
      return row;
    });
    rows.push(element('hr'), entry('New workspace',() => edit(false)));
    if (invite || localPreview) rows.push(entry('Invite to workspace',invitePeople));
    if (rename) rows.push(entry('Rename workspace',() => edit(true)));
    if (remove) rows.push(entry('Delete workspace…',async () => {
      if (!confirm('Delete “'+current.name+'” for everyone? Its chats, traces and shared files will be erased.')) return;
      try { await remove(); location.assign('/workspace'); }
      catch (error) { showList('Workspace actions',[element('p',error.message)]); }
    }));
    menu.replaceChildren(...rows); actions.open(trigger);
  }
  async function invitePeople() {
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
  trigger.onclick = manage; trigger.hidden = false;
  $('workspace-name').hidden = false; $('brand-name').hidden = true; label();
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
export function chooseAudience(names, onApply, display = name => name) {
  const form = $('audience-form'), dialog = $('audience-dialog');
  const list = $('audience-people'), save = $('apply-audience');
  const mode = form.elements.audience;
  list.replaceChildren(...names.map(name => {
    const label = document.createElement('label'), input = document.createElement('input');
    input.type = 'checkbox'; input.value = name;
    label.append(input, document.createTextNode(display(name)));
    return label;
  }));
  form.querySelector('[value="people"]').disabled = !names.length;
  mode.value = 'everyone';
  function update() {
    list.hidden = mode.value !== 'people';
    save.disabled = !list.hidden && !list.querySelector(':checked');
  }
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

for (const id of ['spaces-dialog', 'audience-dialog']) {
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
