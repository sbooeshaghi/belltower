// Browser-local navigation for a recorded workspace and its prototype chats.
import {messageId, workspacePath} from './live.mjs';

import {$, button, dropdown, element, showPicker} from './dom.mjs';

export function previewSpaces(recording) {
  const root = recording.sessions.find(v => v.session.session_id === recording.root);
  const study = {id:recording.root, name:root?.session.display_name || 'Study'};
  const key = 'belltower.preview.spaces.' + study.id;
  function savedSpaces() {
    try { return JSON.parse(localStorage.getItem(key)) || []; } catch { return []; }
  }
  try { study.name = localStorage.getItem(key + '.name') || study.name; } catch {}
  const requested = new URL(location.href).searchParams.get('space');
  const current = savedSpaces().find(space => space.id === requested) || study;

  const available = () => [study,...savedSpaces()];
  return {current, available, isStudy:current.id === study.id, bind() {
    return bindSpaces(current, available, (name) => {
      const members = [...new Set($('space-members').value.split(',').map(s => s.trim()).filter(Boolean))];
      const space = {id:messageId(), name, members};
      localStorage.setItem(key, JSON.stringify([...savedSpaces(), space]));
      return space;
    }, {defaultId:study.id, rename(name) {
      if (current.id === study.id) localStorage.setItem(key+'.name',name);
      else localStorage.setItem(key,JSON.stringify(savedSpaces().map(space => space.id === current.id ? {...space,name} : space)));
    }});
  }};
}

export function bindSpaces(current, available, createSpace, {defaultId, invite, remove, rename, deviceShare} = {}) {
  const dialog = $('spaces-dialog'), form = $('space-form'), list = $('space-list'), input = $('space-name');
  const trigger = $('manage-space'), menu = $('workspace-menu'), actions = dropdown(menu);
  let editing = false;
  function label() {
    $('workspace-name').textContent = current.name;
    $('workspace-name').title = current.name;
    const action = defaultId ? 'Projects' : current.native ? 'Sharing' : 'Sandbox';
    trigger.textContent = action;
    trigger.title = action+' · '+current.name;
    trigger.setAttribute('aria-label',trigger.title);
  }
  function show(title) {
    $('spaces-title').textContent = title;
    if (!dialog.open) dialog.showModal();
  }
  function go(space) {
    dialog.close();
    if (space.id === current.id) return;
    const url = new URL(workspacePath, location.origin);
    if (space.id !== defaultId) url.searchParams.set('space',space.id);
    if (!defaultId) url.hash = 'new-chat';
    location.assign(url);
  }
  function edit(isRename) {
    editing = isRename;
    list.hidden = true; form.hidden = false; form.reset();
    for (const el of form.querySelectorAll('[for=space-members], #space-members, small')) el.hidden = isRename || !defaultId;
    form.querySelector('[type=submit]').textContent = isRename ? 'Save name' : 'Create sandbox';
    input.setCustomValidity(''); input.value = isRename ? current.name : '';
    show(isRename ? 'Rename sandbox' : 'New sandbox');
    input.select(); input.focus();
  }
  function showList(title,rows) {
    form.hidden = true; list.hidden = false; list.replaceChildren(...rows); show(title);
  }
  function manage() {
    const entry = (text, act) => button(text, () => { actions.close(); return act(); }, 'sidebar-item');
    const rows = defaultId ? available().map(space => {
      const row = entry(space.name, () => go(space));
      if (space.id === current.id) row.setAttribute('aria-current','true');
      return row;
    }) : [element('strong',current.name,'action-target')];
    if (defaultId) rows.push(element('hr'), entry('New sandbox',() => edit(false)));
    if (invite) rows.push(entry(current.native ? 'Invite to host…' : 'Invite to sandbox…',reviewInvite));
    if (deviceShare) {
      rows.push(entry(current.sharing ? 'Invite via OpenSci' : 'Share via OpenSci', shareFromDevice));
      if (current.sharing) rows.push(entry('Stop sharing…', async () => {
        if (!confirm('Stop sharing “'+current.name+'”? Collaborators can reconnect if you share again.')) return;
        try { await deviceShare('stop', {}); location.reload(); }
        catch (error) { showList('Stop sharing',[element('p',error.message)]); }
      }));
    }
    if (rename) rows.push(entry('Rename sandbox',() => edit(true)));
    if (remove) rows.push(entry('Delete sandbox…',async () => {
      if (!confirm('Delete “'+current.name+'” for everyone? Its chats, traces and shared files will be erased.')) return;
      try { await remove(); location.assign(workspacePath); }
      catch (error) { showList('Sandbox actions',[element('p',error.message)]); }
    }));
    menu.replaceChildren(...rows); actions.open(trigger);
  }
  async function shareFromDevice() {
    const status = element('p','Connecting to OpenSci…');
    showList('Share '+current.name, [status]);
    try {
      let state = await deviceShare('share', {});
      while (dialog.open && status.isConnected) {
        if (state.stage === 'online') { location.assign(state.url); return; }
        if (state.stage === 'error') throw new Error(state.message);
        if (state.stage === 'approval' && !list.querySelector('a')) {
          status.textContent = 'Approve this Mac with ORCID. Match the code '+state.code+'.';
          const link = element('a','Approve with ORCID','control');
          link.href = state.approval; link.target = '_blank'; link.rel = 'noopener noreferrer';
          list.append(link);
        }
        await new Promise(resolve => setTimeout(resolve, 1000));
        if (!dialog.open || !status.isConnected) return;
        state = await deviceShare('share');
      }
    } catch (error) { if (status.isConnected) status.textContent = error.message; }
  }
  async function invitePeople() {
    showList('Invite to '+current.name,[element('p','Creating invitation…')]);
    try {
      const {url} = await invite();
      const link = element('input'); link.readOnly = true; link.value = url;
      link.setAttribute('aria-label','Single-use invitation');
      list.replaceChildren(link,button('Copy invitation',async event => {
        const trigger = event.currentTarget;
        try { await navigator.clipboard.writeText(url); trigger.textContent = 'Copied'; }
        catch { link.focus(); link.select(); }
      },'control'));
      link.select();
    } catch (error) { list.replaceChildren(element('p',error.message)); }
  };
  function reviewInvite() {
    const sharing = deviceShare && !current.sharing;
    const detail = current.native
      ? 'Invite one person to message you and join shared chats. They cannot use tools or access files on this host.'
      : (sharing ? 'Turn on OpenSci sharing first. ' : '') +
        'This invitation gives one person access to shared chats, tools and all files in this sandbox. Private chats stay private.';
    showList('Invite to '+current.name, [
      element('p',detail),
      button(sharing ? 'Share via OpenSci' : deviceShare ? 'Continue to OpenSci' : 'Create invite link',
        deviceShare ? shareFromDevice : invitePeople, 'control'),
    ]);
  }
  trigger.onclick = manage;
  trigger.hidden = !(defaultId || rename || remove || deviceShare);
  $('workspace-name').hidden = true; $('brand-name').hidden = false; label();
  input.oninput = () => input.setCustomValidity('');
  form.onsubmit = async event => {
    event.preventDefault();
    const name = input.value.trim() || (editing ? '' : 'Sandbox '+(available().length + 1));
    if (!name) { input.setCustomValidity('Enter a sandbox name.'); input.reportValidity(); return; }
    const submit = form.querySelector('[type=submit]'); submit.disabled = true;
    try {
      if (editing) { await rename(name); current.name = name; label(); dialog.close(); }
      else go(await createSpace(name));
    } catch (error) { input.setCustomValidity(error.message); input.reportValidity(); }
    finally { submit.disabled = false; }
  };
  return {create:() => edit(false), invite:deviceShare || invite ? reviewInvite : null};
}

// null means everyone, [] means just me, and names are additional readers.
export function chooseAudience(names, onApply, display = name => name, {readers = null, apply = 'Start new chat', anchor, invite} = {}) {
  const form = $('audience-form'), dialog = $('audience-dialog');
  const list = $('audience-people'), save = $('apply-audience');
  const mode = form.elements.audience;
  list.replaceChildren(...names.map(name => {
    const label = document.createElement('label'), input = document.createElement('input');
    input.type = 'checkbox'; input.value = name; input.checked = readers?.includes(name) ?? false;
    label.append(input, document.createTextNode(display(name)));
    return label;
  }));
  const search = $('people-search');
  search.hidden = names.length < 6;
  search.value = '';
  search.oninput = () => {
    const term = search.value.trim().toLocaleLowerCase();
    for (const row of list.children) row.hidden = !row.textContent.toLocaleLowerCase().includes(term);
  };
  list.hidden = !names.length;
  const selected = () => Array.from(list.querySelectorAll(':checked'), input => input.value);
  mode.value = readers === null ? 'everyone' : 'solo';
  if (selected().length) form.querySelector('input[value=solo]').checked = false;
  save.textContent = apply;
  const inviteButton = form.querySelector('.audience-invite');
  inviteButton.hidden = !invite;
  inviteButton.onclick = () => { dialog.close(); invite?.(); };
  form.onchange = event => {
    if (event.target.name === 'audience') {
      for (const input of list.querySelectorAll('input')) input.checked = false;
    } else if (list.contains(event.target)) {
      for (const radio of mode) radio.checked = false;
      if (!selected().length) mode.value = 'solo';
    }
  };
  form.onsubmit = event => {
    event.preventDefault();
    const result = mode.value === 'everyone' ? null : selected();
    dialog.close();
    onApply(result);
  };
  showPicker(dialog,anchor);
}

for (const id of ['spaces-dialog', 'audience-dialog']) {
  const dialog = $(id);
  dialog.onclick = event => {
    if (event.target !== dialog) return;
    const rect = dialog.getBoundingClientRect();
    if (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom) dialog.close();
  };
}
