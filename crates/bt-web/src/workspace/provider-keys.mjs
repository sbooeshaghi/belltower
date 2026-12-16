import {$, button, element} from './dom.mjs';
import {liveClient} from './live.mjs';

const base = '/api/admin/credentials';
const control = (label, click) => button(label, click, 'control');

// The controller checks the scope against the config it actually uses for
// this operation. Never send a stale confirmation to a newly selected endpoint.
function changeKey(client, row, action, body = {}, signal) {
  if (row.custom) return client.json(base+'/custom',
    {target:row.account_target, action, if_scope:row.scope, ...body},signal);
  return client.json(base+'/'+row.kind+'/'+encodeURIComponent(row.id)+'/'+action,
    {...body, if_scope:row.scope}, signal);
}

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
  const save = element('button', submitLabel, 'control primary');
  save.type = 'submit';
  form.append(input, save);
  if (onCancel) form.append(control('Cancel', onCancel));
  form.onsubmit = event => {
    event.preventDefault();
    const value = input.value;
    if (!value.trim()) {
      const warning = element('small','Enter an API key.');
      warning.setAttribute('role','alert');
      form.querySelector('[role=alert]')?.remove();
      form.append(warning);
      input.oninput = () => warning.remove();
      input.focus();
      return;
    }
    input.value = '';
    onSubmit(value);
  };
  return form;
}

const names = {openai:'OpenAI', anthropic:'Anthropic', openrouter:'OpenRouter', kimi:'Kimi',
  local:'Local server', ollama:'Ollama', exa:'Exa'};
function providerRow(initial, client, signal, modelCredentialsChanged, desktop, reload) {
  let row = initial;
  const item = element('tbody', null, 'provider-key-row');
  item.dataset.kind = row.kind;
  item.dataset.provider = row.id;
  const summary = item.insertRow();
  const identity = element('th');
  identity.scope = 'row';
  summary.append(identity);
  const purpose = row.account_target?.kind || row.kind;
  summary.insertCell().textContent = ({model:'LLM',search:'Web search',fetch:'Web fetch'})[purpose] || 'Other API';
  const stateCell = summary.insertCell();
  const actions = element('div', null, 'key-actions');
  const editor = element('div', null, 'key-editor');
  const status = element('span', null, 'key-feedback');
  status.setAttribute('role', 'status');
  summary.insertCell().append(actions);
  const detailRow = item.insertRow();
  const details = detailRow.insertCell();
  details.colSpan = 4;
  details.append(editor, status);

  // Set row visibility before moving focus. WebKit can leave a table row
  // hidden when its display depends on an initially empty descendant.
  function showEditor(...content) {
    editor.replaceChildren(...content);
    detailRow.hidden = !content.length && !status.textContent;
    item.classList.toggle('editing', Boolean(content.length));
  }

  function draw() {
    const state = row.custom ? 'OpenSci' :
      row.account ? 'OpenSci' : row.source === 'external' ? 'Managed externally' :
      row.configured ? (desktop ? 'On this Mac' : 'On this host') : row.locked ? 'Saved in Keychain' :
      row.stored ? 'Unavailable' : row.account_available ? 'Disconnected on this device' : 'Not set';
    identity.replaceChildren(element('strong', names[row.id] || row.label));
    if (row.custom) identity.append(element('small',row.account_target.endpoint));
    stateCell.textContent = state;
    showEditor();
    actions.replaceChildren();
    if (row.account_available && !row.account && !row.custom) {
      actions.append(control('Reconnect', () => act('allow')));
    }
    if (row.writable) {
      const actionLabel = row.account_available || row.stored ? 'Replace key' : 'Add key';
      actions.append(control(actionLabel, () => {
        status.textContent = '';
        const form = secretForm('API key for '+row.label, row.account_target ? 'Save in OpenSci' : 'Save locally', key => act('set', {key:key.trim()}), cancel);
        showEditor(form);
        if (row.account_target) {
          editor.prepend(element('span',row.account_target.endpoint+' · Saved across your hosts.'));
        }
        editor.querySelector('input').focus();
      }));
    }
    if (desktop && row.locked) actions.append(control('Unlock', () => act('unlock')));
    if (row.configured) actions.append(button('Test', () => act('test'), 'text-button'));
    if (row.stored && row.writable) actions.append(button('Remove', () => {
      status.textContent = '';
      const confirm = control('Remove key', () => act('remove'));
      showEditor(element('span', row.account ? 'Delete the OpenSci key for '+row.label+' from all installations?' : 'Remove the stored key for '+row.label+'?'), confirm, control('Cancel', cancel));
      confirm.focus();
    }, 'text-button remove-key'));
  }
  editor.onkeydown = event => {
    if (event.key === 'Escape') { event.preventDefault(); cancel(); }
  };
  function cancel() {
    showEditor();
    actions.querySelector('button')?.focus();
  }
  async function act(action, body = {}) {
    actions.inert = true;
    status.textContent = ({allow:'Connecting…',test:'Testing…', set:'Saving…', remove:'Removing…', unlock:'Waiting for Keychain…'})[action];
    showEditor();
    try {
      const changesKeys = !row.custom && action !== 'test' && (desktop || row.kind === 'model');
      // Let a model key write update readiness even if its settings panel closes.
      const result = await changeKey(client,row,action,body,action === 'test' ? signal : undefined);
      if (changesKeys) modelCredentialsChanged?.();
      // A write can finish after the user reopens the panel. Refresh the
      // current account's inventory without applying the old response to it.
      if (signal.aborted) { if (action !== 'test') reload(); return; }
      if (row.custom && action === 'remove') return reload();
      row = result.credential;
      if (action === 'test') status.textContent = result.tested ? 'Connection verified.' : 'Key verification unavailable.';
      else {
        status.textContent = ({allow:'Access allowed.',remove:'Stored key removed.',
          unlock:'Key unlocked.',set:'Key saved.'})[action];
        if (row.source === 'external') status.textContent += ' The external key is in use.';
      }
    } catch (error) {
      if (signal.aborted) return;
      if (error.status === 409) {
        status.replaceChildren('Provider access changed. ', control('Review API keys',reload));
        status.querySelector('button').focus();
        return;
      }
      status.textContent = action === 'test' ? 'Could not verify this key with the provider.' :
        action === 'unlock' ? 'Keychain access was not granted. Try again to unlock the key.' : 'Could not update this key. Reopen API keys to check the provider.';
    }
    actions.inert = false;
    draw();
    actions.querySelector('button')?.focus({preventScroll:true});
  }
  draw();
  return item;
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
      credentials = result.credentials.filter(row => !row.custom);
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
    if (!unlocking.has(path)) unlocking.set(path, changeKey(live,row,'unlock').then(({credential}) => {
      if (!credential.configured) throw new Error();
      remember(row,credential);
      if (row.kind === 'model') live.invalidateModelCatalog();
      changed();
    }).catch(error => {
      if (error.status === 409) {
        if (!dialog.open) void refresh().catch(() => {});
        throw error;
      }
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
    if (!credentials && !loading) void refresh().catch(() => {});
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
    const existing = options.find(row => row.account_available);
    if (!current && existing) select.value = existing.id;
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
        fields.replaceChildren(form,element('small',row.account_target
          ? row.account_target.endpoint+' · Encrypted in OpenSci for all your hosts.'
          : 'Managed locally on this Mac.'));
      } else fields.replaceChildren(element('p','Key storage is read-only. Configure this provider in the CLI.'));
    }
    async function save(row, key) {
      if (cancel.disabled) return;
      cancel.disabled = select.disabled = true;
      for (const input of dialog.querySelectorAll('input,button')) input.disabled = true;
      feedback.textContent = 'Connecting…';
      try {
        if (key) {
          const result = await changeKey(live,row,'set',{key});
          if (!result.credential.configured) throw new Error('Could not save this key.');
          remember(row,result.credential);
        } else if (row.locked) await unlock(row);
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
      } catch (error) {
        feedback.textContent = error.message;
        if (error.status === 409) {
          // Drop the old choices. Refresh on dismissal before another attempt.
          credentials = null;
          loading = null;
          fields.replaceChildren(); footer.replaceChildren(cancel);
        }
      } finally {
        cancel.disabled = false;
        select.disabled = !credentials;
        for (const input of dialog.querySelectorAll('input,button')) input.disabled = false;
      }
    }
    select.onchange = draw;
    draw();
    (fields.querySelector('input') || select).focus();
  }
  return {refresh, open, prepare,
    accountChanged() {
      if (!dialog.open) return;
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

function addCustomKey(host, client, signal, scope, reload) {
  const add = control('Add another provider', () => {
    host.innerHTML = `<form class="custom-key">
      <label>Provider ID<input name="provider" placeholder="lab-api" pattern="[a-zA-Z0-9._\\-]{1,128}" required autocomplete="off" spellcheck="false"></label>
      <label>Type<select name="kind"><option value="model">OpenAI-compatible model</option><option value="search">Search</option><option value="other">Other API</option></select></label>
      <label>HTTPS endpoint<input type="url" name="endpoint" pattern="https://.+" placeholder="https://api.example.org/v1" autocomplete="off" required></label>
      <label>API key<input type="password" name="secret" maxlength="8192" autocomplete="new-password" required></label>
      <small>The key is available when a host has a matching provider and endpoint.</small>
      <div class="key-actions"><button type="submit" class="control primary">Save in OpenSci</button></div>
      <span class="key-feedback" role="status"></span>
    </form>`;
    const form = host.querySelector('form'), fields = form.elements;
    const feedback = form.querySelector('[role=status]');
    const cancel = () => { host.replaceChildren(add); add.focus(); };
    form.querySelector('.key-actions').append(control('Cancel', cancel));
    form.onkeydown = e => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); cancel(); } };
    fields.provider.focus();
    form.onsubmit = async e => {
      e.preventDefault();
      const id = fields.provider.value.trim(), type = fields.kind.value;
      const url = new URL(fields.endpoint.value);
      if (url.username || url.password || url.search || url.hash || url.protocol !== 'https:' || !fields.secret.value.trim()) {
        feedback.textContent = 'Enter a key and a plain HTTPS endpoint without credentials, query or fragment.';
        return;
      }
      const target = {kind:type, id, endpoint:url.href.replace(/\/+$/,''),
        provider:type === 'model' ? 'openai-compatible' : id};
      const key = fields.secret.value.trim();
      fields.secret.value = '';
      form.inert = true;
      feedback.textContent = 'Saving…';
      try {
        await changeKey(client,{custom:true,account_target:target,scope},'set',{key});
        reload();
      } catch (error) {
        if (signal.aborted) return;
        form.inert = false;
        feedback.textContent = error.status === 409 ? 'This provider already exists or changed. Review the saved keys.' :
          'Could not save the key. Check its ID and endpoint and try again.';
      }
    };
  });
  host.replaceChildren(add);
}

export function providerKeySettings(mode, modelCredentialsChanged) {
  const hosted = mode.hosted;
  const owner = mode.desktop || hosted?.account.can_manage_provider_keys;
  const client = owner ? liveClient(null, null, '', hosted?.account.subject) : null;
  const table = $('key-commands');
  const clearKeys = () => table.replaceChildren(table.tHead);
  let pending, refreshAccount;
  function show(visible) {
    if (visible && pending) return;
    pending?.abort();
    pending = refreshAccount = null;
    if (!visible) {
      clearKeys();
      $('key-access').replaceChildren();
      $('key-new').replaceChildren();
    }
    $('key-groups').hidden = true;
    if (!visible) return;
    const info = $('key-location'), access = $('key-access');
    if (!owner) {
      info.textContent = 'The host owner manages provider keys.';
      return;
    }
    async function load() {
      pending?.abort();
      const {signal} = pending = new AbortController();
      $('key-groups').hidden = true;
      clearKeys();
      $('key-new').replaceChildren();
      info.textContent = 'Loading providers…';
      access.replaceChildren();
      try {
        const result = await client.json(base, undefined, signal);
        if (signal.aborted) return;
        const saved = row => Number(Boolean(row.configured || row.stored || row.custom));
        const rows = result.credentials.sort((a,b) => saved(b) - saved(a));
        table.append(...rows.map(row => providerRow(row,client,signal,modelCredentialsChanged,mode.desktop,load)));
        if (!rows.length) {
          const empty = table.createTBody().insertRow().insertCell();
          empty.colSpan = 4;
          empty.textContent = 'No providers configured.';
        }
        $('search-test-note').hidden = !rows.some(row => row.kind === 'search');
        if (result.custom_scope) addCustomKey($('key-new'),client,signal,result.custom_scope,() => refreshAccount?.());
        $('key-groups').hidden = false;
        info.textContent = 'OpenSci encrypts your keys and makes them available on all your signed-in hosts.';
      } catch {
        if (signal.aborted) return;
        access.replaceChildren(control('Retry', load));
        info.textContent = 'Could not load provider keys.';
      }
    }
    refreshAccount = load;
    void load();
  }
  return {show, accountChanged:() => refreshAccount?.()};
}
