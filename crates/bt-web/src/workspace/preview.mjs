// Browser-local navigation for a recorded workspace and its prototype chats.
import {messageId, workspacePath} from './live.mjs';

import {$, button, element, showPicker} from './dom.mjs';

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

export function bindSpaces(current, available, createSpace, {defaultId, invite, remove, rename, deviceShare, guestFiles} = {}) {
  const dialog = $('spaces-dialog'), form = $('space-form'), list = $('space-list'), input = $('space-name');
  const actions = $('folder-actions');
  let editing = false;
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
    form.querySelector('[type=submit]').textContent = isRename ? 'Save name' : 'Create isolated folder';
    input.setCustomValidity(''); input.value = isRename ? current.name : '';
    show(isRename ? 'Rename folder' : 'New isolated folder');
    input.select(); input.focus();
  }
  function showList(title,rows) {
    form.hidden = true; list.hidden = false; list.replaceChildren(...rows); show(title);
  }
  if (defaultId) actions.append(button('Projects', () => {
    const rows = available().map(space => {
      const row = button(space.name, () => go(space), 'sidebar-item');
      if (space.id === current.id) row.setAttribute('aria-current','true');
      return row;
    });
    rows.push(element('hr'), button('New isolated folder',() => edit(false),'sidebar-item'));
    showList('Projects',rows);
  },'control'));
  if (deviceShare && current.sharing) actions.append(button('Stop sharing…', async () => {
    if (!confirm('Stop sharing “'+current.name+'”? Collaborators can reconnect if you share again.')) return;
    try { await deviceShare('stop', {}); location.reload(); }
    catch (error) { showList('Stop sharing',[element('p',error.message)]); }
  },'control'));
  if (rename) actions.append(button('Rename folder',() => edit(true),'control'));
  if (remove) actions.append(button('Delete folder…',async () => {
    if (!confirm('Delete “'+current.name+'” for everyone? Its chats, traces and shared files will be erased.')) return;
    try { await remove(); location.assign(workspacePath); }
    catch (error) { showList('Folder actions',[element('p',error.message)]); }
  },'control danger'));
  $('folder-settings').hidden = !actions.childElementCount;
  $('workspace-name').textContent = current.name;
  async function shareFromDevice(root) {
    const status = element('p','Connecting to OpenSci…');
    showList('Share this chat', [status]);
    try {
      let state = await deviceShare('chats/'+root+'/share', {});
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
  async function invitePeople(resolve) {
    showList('Invite to chat',[element('p','Creating invitation…')]);
    try {
      const root = await resolve();
      if (!root) throw new Error('Open a chat to invite someone.');
      if (deviceShare) return shareFromDevice(root);
      const {url} = await invite(root);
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
  function reviewInvite({title, resolve, draft = false, agent}) {
    const access = guestFiles
      ? 'One guest can join this chat and download files from its folder.' + (agent ? ' They can ask @agent to run tools.' : '')
      : 'One guest can read and send messages in this chat.';
    const rows = [element('p',access)];
    const name = element('input');
    if (draft) {
      name.maxLength = 80;
      name.id = 'invite-chat-name';
      name.placeholder = 'New chat';
      const label = element('label','Chat name (optional)','invite-name');
      label.htmlFor = name.id;
      rows.unshift(label,name);
      rows.push(element('p','Your draft stays unsent.'));
    }
    rows.push(button(draft ? 'Create chat and link' : deviceShare ? 'Continue to OpenSci' : 'Create invite link',
      () => invitePeople(() => resolve(name.value.trim() || 'New chat')), 'control primary'));
    showList('Invite to '+title, rows);
  }
  input.oninput = () => input.setCustomValidity('');
  form.onsubmit = async event => {
    event.preventDefault();
    const name = input.value.trim() || (editing ? '' : 'Folder '+(available().length + 1));
    if (!name) { input.setCustomValidity('Enter a folder name.'); input.reportValidity(); return; }
    const submit = form.querySelector('[type=submit]'); submit.disabled = true;
    try {
      if (editing) {
        await rename(name);
        current.name = name;
        $('workspace-name').textContent = name;
        dialog.close();
      }
      else go(await createSpace(name));
    } catch (error) { input.setCustomValidity(error.message); input.reportValidity(); }
    finally { submit.disabled = false; }
  };
  return {create:() => edit(false), invite:deviceShare || invite ? reviewInvite : null};
}

// null means everyone, [] means just me, and names are additional readers.
export function chooseAudience(names, onApply, display = name => name, {readers = null, apply = 'Start new chat', anchor, invite, peopleOnly} = {}) {
  const form = $('audience-form'), dialog = $('audience-dialog');
  const list = $('audience-people'), save = $('apply-audience');
  const mode = form.elements.audience;
  const agent = $('audience-agent');
  agent.parentElement.hidden = peopleOnly === undefined;
  agent.checked = !peopleOnly;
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
  const selection = () => mode.value === 'everyone' ? null : selected();
  inviteButton.onclick = () => { dialog.close(); invite?.(selection(), !agent.checked); };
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
    dialog.close();
    onApply(selection(), !agent.checked);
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
