import {$, button, element} from './dom.mjs';
import {liveClient} from './live.mjs';

const base = '/api/admin/credentials';
const control = (label, click) => button(label, click, 'control');

function secretForm(label, submitLabel, onSubmit, onCancel) {
  const form = element('form', null, 'key-form');
  const input = element('input');
  input.type = 'password';
  input.autocomplete = 'new-password';
  input.spellcheck = false;
  input.setAttribute('autocapitalize', 'none');
  input.setAttribute('aria-label', label);
  input.placeholder = label;
  input.required = true;
  input.maxLength = 8192;
  const save = element('button', submitLabel, 'control');
  save.type = 'submit';
  form.append(input, save);
  if (onCancel) form.append(control('Cancel', onCancel));
  form.onsubmit = event => {
    event.preventDefault();
    const value = input.value;
    input.value = '';
    onSubmit(value);
  };
  return form;
}

function providerRow(initial, client, signal, route, modelCredentialsChanged) {
  let row = initial;
  const item = element('div', null, 'provider-key-row');
  item.dataset.kind = row.kind;
  item.dataset.provider = row.id;
  const summary = element('div', null, 'settings-row');
  const identity = element('div', null, 'key-identity');
  const actions = element('div', null, 'key-actions');
  const editor = element('div', null, 'key-editor');
  const status = element('span', null, 'key-feedback');
  status.setAttribute('role', 'status');
  summary.append(identity, actions);
  item.append(summary, editor, status);

  function draw() {
    const state = row.source === 'external' ? 'Managed externally' : row.account ? 'OpenSci account · ' + row.account.split('/').pop() :
      row.configured ? 'Configured' : 'No key';
    identity.replaceChildren(element('strong', row.label), element('small', state));
    editor.replaceChildren();
    actions.replaceChildren();
    if (row.writable) {
      if (route && row.account_target) {
        const link = element('a', 'Use account key', 'control');
        link.target = '_blank';
        link.rel = 'noopener noreferrer';
        const url = new URL('/connect/keys',route);
        url.hash = new URLSearchParams({host:route.pathname.split('/')[2], target:JSON.stringify(row.account_target)}).toString();
        link.href = url.href;
        actions.append(link);
      }
      actions.append(control(row.stored ? 'Replace host key' : 'Add host key', () => {
        status.textContent = '';
        editor.replaceChildren(secretForm('API key for '+row.label, 'Save on this host', key => act('set', {key}), cancel));
        editor.querySelector('input').focus();
      }));
    }
    if (row.configured) actions.append(control('Test', () => act('test')));
    if (row.stored && row.writable) actions.append(control('Remove', () => {
      status.textContent = '';
      const confirm = control('Remove key', () => act('remove'));
      editor.replaceChildren(element('span', 'Remove the stored key for '+row.label+'?'), confirm, control('Cancel', cancel));
      confirm.focus();
    }));
  }
  function cancel() {
    editor.replaceChildren();
    actions.querySelector('button')?.focus();
  }
  async function act(action, body = {}) {
    editor.replaceChildren();
    for (const node of actions.children) node.disabled = true;
    status.textContent = ({test:'Testing…', set:'Saving…', remove:'Removing…'})[action];
    try {
      const changesModel = row.kind === 'model' && action !== 'test';
      // Let a model key write update readiness even if its settings panel closes.
      const result = await client.json(base+'/'+row.kind+'/'+encodeURIComponent(row.id)+'/'+action,
        body, changesModel ? undefined : signal);
      if (changesModel) modelCredentialsChanged?.();
      if (signal.aborted) return;
      row = result.credential;
      if (action === 'test') status.textContent = result.tested ? 'Connection verified.' : 'Key verification unavailable.';
      else {
        status.textContent = action === 'remove' ? 'Stored key removed.' : 'Key saved.';
        if (row.source === 'external') status.textContent += ' The external key is in use.';
      }
    } catch {
      if (signal.aborted) return;
      status.textContent = action === 'test' ? 'Could not verify this key with the provider.' : 'Could not update this key.';
    }
    draw();
    actions.querySelector('button')?.focus({preventScroll:true});
  }
  draw();
  return item;
}

export function providerKeySettings(mode, modelCredentialsChanged) {
  const hosted = mode.hosted;
  const owner = hosted?.account.can_manage_provider_keys;
  const local = !hosted && mode.local_key_management;
  let page = new URL(location.href);
  if (['127.0.0.1','localhost','[::1]'].includes(page.hostname) && hosted?.device && hosted.public_route) {
    page = new URL(hosted.public_route);
  }
  const route = page.protocol === 'https:' && /^\/connect\/[a-f0-9]{64}\/workspace$/.test(page.pathname) ? page : null;
  $('personal-provider-keys').href = new URL('/connect/keys', route || 'https://opensci.chat').href;
  let client = owner ? liveClient(null, () => location.reload(), '', hosted.account.subject) : null;
  let pending;
  function show(kind) {
    pending?.abort();
    for (const key of ['model','search']) $(key+'-key-commands').replaceChildren();
    if (!kind) {
      if (local) client = null;
      return;
    }
    const info = $(kind+'-key-location'), list = $(kind+'-key-commands');
    if (!owner && !local) {
      info.textContent = hosted ? 'The installation administrator manages these keys.' : mode.live
        ? 'Start belltower workspace --manage-keys to manage provider keys here.'
        : 'Open a live workspace to manage provider keys.';
      return;
    }
    const {signal} = pending = new AbortController();
    async function load() {
      info.textContent = 'Loading providers…';
      try {
        const result = await client.json(base, undefined, signal);
        if (signal.aborted) return;
        const rows = result.credentials.filter(row => row.kind === kind);
        const ownedRoute = hosted?.device && !hosted.account.orcid ? null : route;
        list.replaceChildren(...rows.map(row => providerRow(row, client, signal, ownedRoute, modelCredentialsChanged)));
        info.textContent = rows.length ? 'Chats on this host use these keys.' +
          (local ? ' To reuse a personal key, run belltower credentials use-account from the CLI.' : '') +
          (kind === 'search' ? ' Test runs one search.' : '') : 'No providers configured.';
      } catch (error) {
        if (signal.aborted) return;
        if (local && (error.status === 401 || error.status === 403)) {
          client = null;
          unlock('Administrator token was not accepted.');
        } else {
          list.replaceChildren(control('Retry', load));
          info.textContent = 'Could not load provider keys.';
        }
      }
    }
    function unlock(message) {
      info.textContent = message;
      list.replaceChildren(secretForm('Settings administrator token', 'Unlock', token => {
        list.replaceChildren();
        client = liveClient(token.trim());
        void load();
      }));
    }
    if (client) void load();
    else unlock('Enter the token from the Settings administrator file named at startup.');
  }
  return show;
}
