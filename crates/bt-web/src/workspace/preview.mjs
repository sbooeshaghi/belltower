// Browser-local navigation for a recorded workspace and its prototype chats.
import {messageId} from './live.mjs';

const $ = id => document.getElementById(id);

export function previewSpaces(recording) {
  const root = recording.sessions.find(v => v.session.session_id === recording.root);
  const study = {id:recording.root, name:root?.session.display_name || 'Study workspace'};
  const key = 'belltower.preview.spaces.' + study.id;
  function savedSpaces() {
    try { return JSON.parse(localStorage.getItem(key)) || []; } catch { return []; }
  }
  const requested = new URL(location.href).searchParams.get('space');
  const current = savedSpaces().find(space => space.id === requested) || study;

  return {current, isStudy:current.id === study.id, bind() {
    bindSpaces(current, () => [study, ...savedSpaces()], (name) => {
      const members = [...new Set($('space-members').value.split(',').map(s => s.trim()).filter(Boolean))];
      const space = {id:messageId(), name, members};
      localStorage.setItem(key, JSON.stringify([...savedSpaces(), space]));
      return space;
    }, study.id);
  }};
}

export function bindSpaces(current, available, createSpace, defaultId, invite, remove = null) {
    const dialog = $('spaces-dialog'), form = $('space-form'), list = $('space-list');
    const picker = $('workspace-picker');
    picker.hidden = false;
    picker.textContent = current.name;
    picker.setAttribute('aria-label', 'Switch workspace: ' + current.name);
    $('brand-name').hidden = true;
    function go(space) {
      dialog.close();
      if (space.id === current.id) return;
      const url = new URL(location.href);
      url.searchParams.delete('task');
      if (space.id === defaultId) url.searchParams.delete('space');
      else url.searchParams.set('space', space.id);
      location.assign(url);
    }
    const compact = $('compact-space');
    compact.textContent = current.name;
    compact.setAttribute('aria-label', picker.getAttribute('aria-label'));
    compact.onclick = () => picker.click();
    picker.onclick = () => {
      form.hidden = true;
      list.hidden = false;
      list.replaceChildren();
      for (const space of available()) {
        const row = document.createElement('button');
        row.className = 'sidebar-item';
        row.textContent = space.name;
        row.onclick = () => go(space);
        if (space.id === current.id) row.setAttribute('aria-current', 'true');
        list.append(row);
      }
      const create = document.createElement('button');
      create.className = 'sidebar-item';
      create.textContent = '+ New workspace';
      create.onclick = () => {
        list.hidden = true; form.hidden = false; form.reset(); $('space-name').focus();
      };
      list.append(create);
      if (invite) {
        const button = document.createElement('button');
        button.className = 'sidebar-item';
        button.textContent = 'Invite to this workspace';
        button.onclick = async () => {
          button.disabled = true;
          try {
            const {url} = await invite();
            const link = document.createElement('input');
            link.readOnly = true; link.value = url;
            link.setAttribute('aria-label','Single-use workspace invitation');
            button.replaceWith(link); link.select();
            await navigator.clipboard?.writeText(url).catch(() => {});
          } catch (error) { button.textContent = error.message; button.disabled = false; }
        };
        list.append(button);
      }
      if (remove) {
        const button = document.createElement('button');
        button.className = 'sidebar-item';
        button.textContent = 'Delete this workspace…';
        button.onclick = async () => {
          if (!confirm('Delete “'+current.name+'” for everyone? Its chats, traces and shared files will be erased.')) return;
          button.disabled = true;
          try { await remove(); location.assign('/workspace'); }
          catch (error) { button.textContent = error.message; button.disabled = false; }
        };
        list.append(button);
      }
      dialog.showModal();
    };
    $('space-name').oninput = () => $('space-name').setCustomValidity('');
    form.onsubmit = async event => {
      event.preventDefault();
      const name = $('space-name').value.trim();
      if (!name) {
        $('space-name').setCustomValidity('Enter a workspace name.');
        $('space-name').reportValidity(); return;
      }
      const submit = form.querySelector('[type=submit]');
      submit.disabled = true;
      try { go(await createSpace(name)); }
      catch (error) { $('space-name').setCustomValidity(error.message); $('space-name').reportValidity(); }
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

for (const id of ['spaces-dialog', 'audience-dialog']) {
  const dialog = $(id);
  dialog.onclick = event => {
    if (event.target !== dialog) return;
    const rect = dialog.getBoundingClientRect();
    if (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom) dialog.close();
  };
}
