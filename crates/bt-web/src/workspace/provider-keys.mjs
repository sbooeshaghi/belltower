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

const names = {openai:'OpenAI', anthropic:'Anthropic', openrouter:'OpenRouter', kimi:'Kimi',
  local:'Local server', ollama:'Ollama', exa:'Exa'};
const sameTarget = (a,b) => a && b && ['kind','id','provider','endpoint'].every(k => a[k] === b[k]);
const personalRequest = body => window.webkit.messageHandlers.personal.postMessage(body);

// Inventory contains destination metadata only. The host transport must never
// receive either the router cookie or the private installation verifier.
async function accountKeys(mode,signal) {
  const subject = mode.desktop ? mode.desktopAccount : mode.hosted?.account.orcid || mode.hosted?.account.subject;
  if (!subject) return null;
  let inventory, pin;
  if (mode.desktop) {
    inventory = await personalRequest({action:'accountKeys',subject});
    if (subject !== mode.desktopAccount) return null;
  } else {
    pin = location.protocol === 'https:' && /^\/connect\/([a-f0-9]{64})\/workspace$/.exec(location.pathname)?.[1];
    if (!pin || !mode.hosted.account.can_manage_provider_keys) return null;
    const response = await fetch('/connect/keys/list',{cache:'no-store',redirect:'error',signal});
    if (!response.ok) throw new Error();
    inventory = await response.json();
    if (!inventory.hosts.some(host => host.pin === pin && host.online)) return null;
  }
  if (signal.aborted || inventory?.subject !== subject || !Array.isArray(inventory.keys)) return null;
  return {subject,pin,keys:inventory.keys};
}

const urlToken = bytes => btoa(String.fromCharCode(...bytes)).replaceAll('+','-').replaceAll('/','_').replace(/=+$/,'');

async function copyKey(client,account,target,signal) {
  const {subject,pin} = account;
  if (pin) {
    const grant = await fetch('/connect/keys/host-grant',{method:'POST',redirect:'error',signal,
      headers:{'Content-Type':'application/json'},body:JSON.stringify({subject,pin,target})});
    if (!grant.ok) throw new Error();
    const {code} = await grant.json();
    if (!code || signal.aborted) throw new Error();
    return client.json(base+'/'+target.kind+'/'+encodeURIComponent(target.id)+'/use-account',{code});
  }
  const verifier = urlToken(crypto.getRandomValues(new Uint8Array(32)));
  const challenge = urlToken(new Uint8Array(await crypto.subtle.digest('SHA-256',new TextEncoder().encode(verifier))));
  if (signal.aborted || !await personalRequest({action:'approveKey',subject,target,challenge}) || signal.aborted) throw new Error();
  return client.json('/api/desktop/account-key',{subject,verifier,kind:target.kind,id:target.id});
}

function providerRow(initial, client, signal, modelCredentialsChanged, desktop) {
  let account;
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
  const alternative = element('div',null,'key-alternative');
  item.append(summary, alternative, editor, status);

  function showAccount(inventory) {
    account = inventory;
    alternative.replaceChildren();
    if (editor.dataset.account) cancel();
    const match = account?.keys.some(key => sameTarget(row.account_target,key));
    identity.querySelector('small').hidden = !row.stored && !row.configured && Boolean(match);
    if (!match) return;
    if (!row.writable || row.source === 'external') {
      alternative.append(element('span','Saved in OpenSci · '+account.subject));
      return;
    }
    const destination = desktop ? 'this Mac' : 'this host';
    const installed = row.account === 'https://orcid.org/'+account.subject;
    const copy = control(installed ? 'Update copy' : 'Copy to '+destination, () => {
      const message = (row.stored ? 'Replace the saved key on ' : 'Save a copy on ')+destination+
        ' for '+row.account_target.endpoint+'?'+(desktop ? '' : ' Shared chats can use it too.');
      const confirm = control(row.stored ? 'Replace saved key' : 'Save copy', () => act('copy'));
      editor.dataset.account = account.subject;
      editor.replaceChildren(element('span',message),confirm,control('Cancel',cancel));
      confirm.focus();
    });
    alternative.append(element('span',installed ? 'Saved in OpenSci' : 'OpenSci · '+account.subject),copy);
  }

  function draw() {
    const state = row.source === 'external' ? 'Managed externally' : row.account ? 'OpenSci copy · ' + row.account.split('/').pop() :
      row.configured ? (desktop ? 'On this Mac' : 'On this host') : row.locked ? 'Saved in Keychain' : row.stored ? 'Stored key unavailable' : 'No key';
    identity.replaceChildren(element('strong', names[row.id] || row.label), element('small', state));
    showAccount(account);
    editor.replaceChildren();
    actions.replaceChildren();
    if (row.writable) {
      const actionLabel = (row.stored ? 'Replace' : 'Add') + (desktop ? ' key' : ' host key');
      actions.append(control(actionLabel, () => {
        status.textContent = '';
        delete editor.dataset.account;
        editor.replaceChildren(secretForm('API key for '+row.label, desktop ? 'Save on this Mac' : 'Save on this host', key => act('set', {key}), cancel));
        editor.querySelector('input').focus();
      }));
    }
    if (desktop && row.locked) actions.append(control('Unlock', () => act('unlock')));
    if (row.configured) actions.append(control('Test', () => act('test')));
    if (row.stored && row.writable) actions.append(control('Remove', () => {
      status.textContent = '';
      delete editor.dataset.account;
      const confirm = control('Remove key', () => act('remove'));
      editor.replaceChildren(element('span', 'Remove the stored key for '+row.label+'?'), confirm, control('Cancel', cancel));
      confirm.focus();
    }));
  }
  function cancel() {
    delete editor.dataset.account;
    editor.replaceChildren();
    actions.querySelector('button')?.focus();
  }
  async function act(action, body = {}) {
    editor.replaceChildren();
    delete editor.dataset.account;
    actions.inert = alternative.inert = true;
    status.textContent = ({copy:'Saving…', test:'Testing…', set:'Saving…', remove:'Removing…', unlock:'Waiting for Keychain…'})[action];
    try {
      const changesKeys = action !== 'test' && (desktop || row.kind === 'model');
      // Let a model key write update readiness even if its settings panel closes.
      const result = action === 'copy' ? await copyKey(client,account,row.account_target,signal) : await client.json(base+'/'+row.kind+'/'+encodeURIComponent(row.id)+'/'+action,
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
    actions.inert = alternative.inert = false;
    draw();
    actions.querySelector('button')?.focus({preventScroll:true});
  }
  draw();
  return {item,showAccount,target:row.account_target};
}

// The private app knows the installation owner. Keep its setup in the draft,
// using the same credential store and catalog as Settings and the CLI.
export function desktopProviders(mode, live, loadConnections, changed) {
  let connection, search, credentials, loading, failed = false;
  const local = id => ['local','ollama'].includes(id);
  const credential = (kind,id) => credentials?.find(row => row.kind === kind && row.id === id);
  const saved = row => row?.configured || row?.locked;
  // A silent Keychain check can establish that a key exists without reading it.
  // Never switch away from the preferred provider just because it needs consent.
  function refresh({preferences = false} = {}) {
    const sources = [live.json(base),loadConnections(),preferences ? live.json('/api/workspace') : mode];
    const request = Promise.all(sources).then(async ([result,connections,defaults]) => {
      const preferred = defaults.default_connection;
      const current = connections.find(c => c.id === preferred);
      const probe = current && local(preferred) ? await Promise.resolve(live.catalog(preferred)).catch(() => null) : null;
      if (loading !== request) return loading;
      failed = false;
      mode.default_connection = preferred;
      mode.search_backend = defaults.search_backend;
      credentials = result.credentials;
      connection = current && (probe?.connections[0]?.probe_ready || saved(credential('model',preferred)))
        ? current : connections.find(c => credential('model',c.id)?.configured)
          || connections.find(c => credential('model',c.id)?.locked);
      search = saved(credential('search',mode.search_backend)) ? mode.search_backend : null;
    }).catch(error => {
      if (loading !== request) return loading;
      failed = true;
      throw error;
    }).finally(() => {
      if (loading === request) { loading = null; changed(); }
    });
    loading = request;
    return request;
  }

  const ready = () => loading ?? (!credentials || failed ? refresh() : undefined);
  const unlocking = new Map();
  function remember(row,updated) {
    Object.assign(row,updated,{locked:false});
    const current = credential(row.kind,row.id);
    if (current && current !== row) Object.assign(current,row);
  }
  function unlock(row) {
    if (!row?.locked) return;
    const path = base+'/'+row.kind+'/'+encodeURIComponent(row.id)+'/unlock';
    if (!unlocking.has(path)) unlocking.set(path, live.json(path,{}).then(({credential}) => {
      if (!credential.configured) throw new Error();
      remember(row,credential);
      if (row.kind === 'model') live.invalidateModelCatalog();
      changed();
    }).catch(() => {
      throw new Error('Keychain access was not granted. Allow access when you try again.');
    }).finally(() => unlocking.delete(path)));
    return unlocking.get(path);
  }
  async function prepare(id) {
    await ready();
    const row = credential('model',id || connection?.id);
    if (row?.locked) await unlock(row);
    return Boolean(id || connection);
  }
  const dialog = element('dialog',null,'project-picker connect-provider');
  dialog.setAttribute('aria-labelledby','provider-connect-title');
  dialog.innerHTML = `<h2 id="provider-connect-title"></h2>
    <label>Provider<select id="connect-provider"></select></label>
    <div class="connect-fields"></div><div class="key-alternative"></div><p role="status"></p>
    <footer><button class="home-link" type="button">Cancel</button></footer>`;
  document.body.append(dialog);
  const select = dialog.querySelector('select'), fields = dialog.querySelector('.connect-fields');
  const feedback = dialog.querySelector('[role=status]'), cancel = dialog.querySelector('button');
  const footer = dialog.querySelector('footer');
  const available = dialog.querySelector('.key-alternative');
  let pending;
  cancel.onclick = () => dialog.close();
  dialog.oncancel = event => { if (cancel.disabled) event.preventDefault(); };
  dialog.onclose = () => {
    pending?.abort(); available.replaceChildren(); fields.replaceChildren(); footer.replaceChildren(cancel);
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
    let options, inventory, touched = false;
    fields.oninput = () => { touched = true; };
    const account = accountKeys(mode,signal).catch(() => null);
    try {
      await ready();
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
    function drawAccount() {
      available.replaceChildren();
      if (!inventory || inventory.subject !== mode.desktopAccount || cancel.disabled) return;
      for (const [i,row] of options.entries()) {
        const matches = inventory.keys.some(key => sameTarget(key,row.account_target));
        select.options[i].text = (names[row.id] || row.id)+(matches && !row.stored ? ' · OpenSci' : '');
        if (matches && i === select.selectedIndex && !row.configured && !row.stored && row.writable) {
          available.append(element('span','OpenSci · '+inventory.subject+' · '+row.account_target.endpoint),
            control('Save copy on this Mac', () => save(row,null,inventory)));
        }
      }
    }
    function draw() {
      const row = options[select.selectedIndex];
      drawAccount();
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
    async function save(row, key, source) {
      if (cancel.disabled) return;
      if (key === '') { feedback.textContent = 'Enter an API key.'; return; }
      cancel.disabled = select.disabled = true;
      for (const input of dialog.querySelectorAll('input,button')) input.disabled = true;
      feedback.textContent = 'Connecting…';
      try {
        if (row.locked) {
          await unlock(row);
        } else if (key || source) {
          if (source && source.subject !== mode.desktopAccount) throw new Error('Your OpenSci account changed. Reopen the provider list.');
          const result = source ? await copyKey(live,source,row.account_target,signal) :
            await live.json(base+'/'+kind+'/'+encodeURIComponent(row.id)+'/set',{key});
          if (!result.credential.configured) throw new Error('Could not save this key.');
          remember(row,result.credential);
        }
        if (model) live.invalidateModelCatalog();
        if (model && local(row.id)) {
          const inventory = await live.catalog(row.id);
          if (!inventory.connections[0]?.probe_ready) throw new Error('Start the local server with a model loaded, then try again.');
        }
        await live.json('/api/desktop/preference',{kind,id:row.id});
        loading = null;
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
    select.onchange = () => { touched = true; draw(); };
    draw();
    account.then(result => {
      if (signal.aborted || !result || result.subject !== mode.desktopAccount) return;
      inventory = result;
      const first = options.findIndex(row => row.writable && !row.stored && !row.configured &&
        inventory.keys.some(key => sameTarget(key,row.account_target)));
      if (!current && !touched && !cancel.disabled && first >= 0 && select.selectedIndex !== first) {
        select.selectedIndex = first;
        draw();
        fields.querySelector('input')?.focus();
      } else drawAccount();
    });
    (fields.querySelector('input') || select).focus();
  }
  return {refresh, open, prepare,
    accountChanged() {
      if (!dialog.open) return;
      available.replaceChildren();
      for (const option of select.options) option.text = names[option.value] || option.value;
    },
    enableSearch:() => unlock(credential('search',search)),
    get checking() { return !credentials && !failed; },
    get failed() { return failed; },
    get modelLocked() { return credential('model',connection?.id)?.locked; },
    get searchLocked() { return credential('search',search)?.locked; },
    get connection() { return connection; },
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
  $('account-key-link').href = new URL('/connect/keys',page.protocol === 'https:' && /^\/connect\/[a-f0-9]{64}\/workspace$/.test(page.pathname) ? page : 'https://opensci.chat').href;
  let client = owner ? liveClient(null, () => location.reload(), '', hosted?.account.subject) : null;
  let pending, refreshAccount;
  function show(visible) {
    if (visible && pending) return;
    pending?.abort();
    pending = refreshAccount = null;
    for (const id of ['key-access','model-key-commands','search-key-commands','other-account-keys','account-key-status']) $(id).replaceChildren();
    $('key-groups').hidden = true;
    if (!visible) {
      if (local) client = null;
      return;
    }
    const info = $('key-location'), access = $('key-access');
    if (!owner && !local) {
      info.textContent = hosted ? 'The installation administrator manages these keys.' : mode.live
        ? 'Start belltower workspace --manage-keys to manage provider keys here.'
        : 'Connect to a host to manage provider keys.';
      return;
    }
    const {signal} = pending = new AbortController();
    let rows = [], inventory, revision = 0;
    function drawAccount() {
      for (const row of rows) row.showAccount(inventory);
      const other = $('other-account-keys');
      other.replaceChildren();
      if (!inventory || !rows.length) return;
      for (const target of inventory.keys) {
        if (rows.some(row => sameTarget(row.target,target))) continue;
        if (!other.childElementCount) other.append(element('h3','Other OpenSci keys'));
        other.append(element('p',[names[target.id] || target.id,target.kind === 'model' ? 'Model' : 'Search',target.endpoint].join(' · ')));
      }
    }
    refreshAccount = async () => {
      const request = ++revision;
      const status = $('account-key-status');
      status.replaceChildren();
      inventory = null;
      drawAccount();
      try {
        const result = await accountKeys(mode,signal);
        if (signal.aborted || revision !== request) return;
        inventory = result;
        drawAccount();
      } catch {
        if (signal.aborted || revision !== request) return;
        status.append('Could not load OpenSci keys. ',control('Retry',refreshAccount));
      }
    };
    async function load() {
      info.textContent = 'Loading providers…';
      access.replaceChildren();
      try {
        const result = await client.json(base, undefined, signal);
        if (signal.aborted) return;
        rows = result.credentials.map(row => providerRow(row,client,signal,modelCredentialsChanged,mode.desktop));
        for (const kind of ['model','search']) {
          const items = rows.filter(row => row.item.dataset.kind === kind).map(row => row.item);
          $(kind+'-key-commands').replaceChildren(...(items.length ? items : [element('p','No providers configured.')]));
        }
        $('key-groups').hidden = false;
        drawAccount();
        info.textContent = mode.desktop ? 'Keys on this Mac are used for local chats.' : 'Chats on this host use these keys.' +
          (local ? ' To copy a personal key, run belltower credentials use-account from the CLI.' : '');
      } catch (error) {
        if (signal.aborted) return;
        if (local && (error.status === 401 || error.status === 403)) {
          client = null;
          unlock('Administrator token was not accepted.');
        } else {
          access.replaceChildren(control('Retry', load));
          info.textContent = 'Could not load provider keys.';
        }
      }
    }
    function unlock(message) {
      info.textContent = message;
      access.replaceChildren(secretForm('Settings administrator token', 'Unlock', token => {
        client = liveClient(token.trim());
        void load();
      }));
    }
    if (owner) void refreshAccount();
    if (client) void load();
    else unlock('Enter the token from the Settings administrator file named at startup.');
  }
  return {show, accountChanged:() => refreshAccount?.()};
}
