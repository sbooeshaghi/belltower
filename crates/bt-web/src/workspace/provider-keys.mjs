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

function providerRow(initial, client, signal, route, modelCredentialsChanged, desktop) {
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
      row.configured ? 'Configured' : row.locked ? 'Locked in Keychain' : 'No key';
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
      const actionLabel = (row.stored ? 'Replace' : 'Add') + (desktop ? ' key' : ' host key');
      actions.append(control(actionLabel, () => {
        status.textContent = '';
        editor.replaceChildren(secretForm('API key for '+row.label, desktop ? 'Save on this Mac' : 'Save on this host', key => act('set', {key}), cancel));
        editor.querySelector('input').focus();
      }));
    }
    if (desktop && row.locked) actions.append(control('Unlock', () => act('unlock')));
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
    status.textContent = ({test:'Testing…', set:'Saving…', remove:'Removing…', unlock:'Waiting for Keychain…'})[action];
    try {
      const changesKeys = action !== 'test' && (desktop || row.kind === 'model');
      // Let a model key write update readiness even if its settings panel closes.
      const result = await client.json(base+'/'+row.kind+'/'+encodeURIComponent(row.id)+'/'+action,
        body, changesKeys ? undefined : signal);
      if (changesKeys) modelCredentialsChanged?.();
      if (signal.aborted) return;
      row = result.credential;
      if (action === 'test') status.textContent = result.tested ? 'Connection verified.' : 'Key verification unavailable.';
      else {
        status.textContent = action === 'remove' ? 'Stored key removed.' : action === 'unlock' ? 'Key unlocked.' : 'Key saved.';
        if (row.source === 'external') status.textContent += ' The external key is in use.';
      }
    } catch {
      if (signal.aborted) return;
      status.textContent = action === 'test' ? 'Could not verify this key with the provider.' :
        action === 'unlock' ? 'Keychain access was not granted. Try again to unlock the key.' : 'Could not update this key.';
    }
    draw();
    actions.querySelector('button')?.focus({preventScroll:true});
  }
  draw();
  return item;
}

// The private app knows the installation owner. Keep its setup in the draft,
// using the same credential store and catalog as Settings and the CLI.
export function desktopProviders(mode, live, loadConnections, changed) {
  const names = {openai:'OpenAI', anthropic:'Anthropic', openrouter:'OpenRouter', kimi:'Kimi',
    local:'Local server', ollama:'Ollama', exa:'Exa'};
  let connection, search, revision = 0;
  const local = id => ['local','ollama'].includes(id);
  async function refresh() {
    const request = ++revision;
    const {credentials} = await live.json(base);
    if (request !== revision) return;
    const configured = (kind, id) => credentials.some(row => row.kind === kind && row.id === id && row.configured);
    const preferred = mode.default_connection;
    const existing = live.connections.filter(c => configured('model',c.id));
    connection = existing.find(c => c.id === preferred) || existing[0];
    search = configured('search',mode.search_backend) ? mode.search_backend : null;
    changed();
    if (local(preferred) && live.connections.some(c => c.id === preferred)) {
      const result = await Promise.resolve(live.catalog(preferred)).catch(() => null);
      if (request === revision && result?.connections[0]?.probe_ready) {
        connection = live.connections.find(c => c.id === preferred);
        changed();
      }
    }
  }
  const dialog = element('dialog',null,'project-picker connect-provider');
  dialog.setAttribute('aria-labelledby','provider-connect-title');
  dialog.innerHTML = `<h2 id="provider-connect-title"></h2>
    <label>Provider<select id="connect-provider"></select></label>
    <div class="connect-fields"></div><p role="status"></p>
    <footer><button class="home-link" type="button">Cancel</button></footer>`;
  document.body.append(dialog);
  const select = dialog.querySelector('select'), fields = dialog.querySelector('.connect-fields');
  const feedback = dialog.querySelector('[role=status]'), cancel = dialog.querySelector('button');
  const footer = dialog.querySelector('footer');
  let pending;
  cancel.onclick = () => dialog.close();
  dialog.oncancel = event => { if (cancel.disabled) event.preventDefault(); };
  dialog.onclose = () => {
    pending?.abort(); fields.replaceChildren(); footer.replaceChildren(cancel);
    $('draft-input')?.focus();
  };
  async function open(kind) {
    if (dialog.open) return;
    const model = kind === 'model';
    $('provider-connect-title').textContent = model ? (connection ? 'Change model provider' : 'Connect to LLM')
      : (search ? 'Change web search provider' : 'Add web search');
    fields.replaceChildren(); select.replaceChildren(); select.disabled = true;
    feedback.textContent = 'Loading providers…';
    dialog.showModal();
    const {signal} = pending = new AbortController();
    let options;
    try {
      const [{credentials}] = await Promise.all([live.json(base,undefined,signal),loadConnections()]);
      if (signal.aborted) return;
      options = credentials.filter(row => row.kind === kind);
      if (model) for (const {id} of live.connections) {
        if (local(id) && !options.some(row => row.id === id)) options.push({id});
      }
      if (!options.length) throw new Error('No providers available.');
    } catch (error) { if (!signal.aborted) feedback.textContent = error.message; return; }
    for (const {id} of options) select.add(new Option(names[id] || id,id));
    select.disabled = false;
    const current = model ? connection?.id : search;
    if (current && options.some(row => row.id === current)) select.value = current;
    function draw() {
      const row = options[select.selectedIndex];
      const label = names[row.id] || row.id;
      const noKey = model && local(row.id);
      feedback.textContent = '';
      footer.replaceChildren(cancel);
      if (row.locked) {
        fields.replaceChildren(element('p', 'Your saved key needs permission from macOS. Allow access to use it for this session.'));
        footer.append(control('Unlock and connect', () => save(row)));
      } else if (noKey || row.configured) {
        fields.replaceChildren(element('p', noKey ? 'Start the model server on this Mac. No key needed.' : 'A key is already available on this Mac.'));
        footer.append(control('Connect', () => save(row)));
      } else if (row.writable) {
        const form = secretForm(label+' API key', 'Save and connect', key => save(row,key.trim()));
        form.id = 'provider-connect-form';
        const submit = form.querySelector('button');
        submit.setAttribute('form',form.id);
        footer.append(submit);
        fields.replaceChildren(form,element('small','Saved on this Mac. Manage your key in Settings.'));
      } else fields.replaceChildren(element('p','Key storage is read-only. Configure this provider in the CLI.'));
    }
    async function save(row, key) {
      if (cancel.disabled) return;
      if (key === '') { feedback.textContent = 'Enter an API key.'; return; }
      cancel.disabled = select.disabled = true;
      for (const input of dialog.querySelectorAll('input,button')) input.disabled = true;
      feedback.textContent = 'Connecting…';
      try {
        if (row.locked) {
          const result = await live.json(base+'/'+kind+'/'+encodeURIComponent(row.id)+'/unlock',{}).catch(() => null);
          if (!result?.credential.configured) throw new Error('Keychain access was not granted. Try again or replace the key in Settings.');
        } else if (key) {
          const result = await live.json(base+'/'+kind+'/'+encodeURIComponent(row.id)+'/set',{key});
          if (!result.credential.configured) throw new Error('Could not save this key.');
        }
        if (model) live.invalidateModelCatalog();
        if (model && local(row.id)) {
          const inventory = await live.catalog(row.id);
          if (!inventory.connections[0]?.probe_ready) throw new Error('Start the local server with a model loaded, then try again.');
        }
        await live.json('/api/desktop/preference',{kind,id:row.id});
        ++revision;
        if (model) {
          mode.default_connection = row.id;
          connection = live.connections.find(c => c.id === row.id);
        } else search = mode.search_backend = row.id;
        changed();
        dialog.close();
      } catch (error) { feedback.textContent = error.message; }
      finally {
        cancel.disabled = select.disabled = false;
        for (const input of dialog.querySelectorAll('input,button')) input.disabled = false;
      }
    }
    select.onchange = draw; draw();
    (fields.querySelector('input') || select).focus();
  }
  return {refresh, open, get connection() { return connection; },
    get modelName() { return connection && (names[connection.id] || connection.id); },
    get search() { return search && (names[search] || search); }};
}

export function providerKeySettings(mode, modelCredentialsChanged) {
  const hosted = mode.hosted;
  const owner = mode.desktop || hosted?.account.can_manage_provider_keys;
  const local = !hosted && !mode.desktop && mode.local_key_management;
  let page = new URL(location.href);
  if (['127.0.0.1','localhost','[::1]'].includes(page.hostname) && hosted?.device && hosted.public_route) {
    page = new URL(hosted.public_route);
  }
  const route = page.protocol === 'https:' && /^\/connect\/[a-f0-9]{64}\/workspace$/.test(page.pathname) ? page : null;
  $('personal-provider-keys').href = new URL('/connect/keys', route || 'https://opensci.chat').href;
  let client = owner ? liveClient(null, () => location.reload(), '', hosted?.account.subject) : null;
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
        : 'Connect to a host to manage provider keys.';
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
        list.replaceChildren(...rows.map(row => providerRow(row, client, signal, ownedRoute, modelCredentialsChanged,mode.desktop)));
        info.textContent = mode.desktop ? 'Manage keys saved on this Mac.' : rows.length ? 'Chats on this host use these keys.' +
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
