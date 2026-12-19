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
export const providerName = id => Object.hasOwn(names,id) ? names[id] : id;
function providerRow(initial, change, signal, modelCredentialsChanged, desktop, reload) {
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
    identity.replaceChildren(element('strong', providerName(row.id)));
    if (row.custom || row.gateway) identity.append(element('small',row.account_target.endpoint));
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
      const confirm = control(row.gateway ? 'Remove provider' : 'Remove key', () => act('remove'));
      const question = row.gateway ? 'Remove '+row.label+' and its key from all your hosts?' :
        row.custom && row.account && row.kind === 'model' ? 'Remove '+row.label+'’s key and any linked model connection from all your hosts?' :
        row.account ? 'Delete the OpenSci key for '+row.label+' from all installations?' : 'Remove the stored key for '+row.label+'?';
      showEditor(element('span', question), confirm, control('Cancel', cancel));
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
      const result = await change(row,action,body,action === 'test' ? signal : undefined);
      if (changesKeys) modelCredentialsChanged?.();
      // A write can finish after the user reopens the panel. Refresh the
      // current account's inventory without applying the old response to it.
      if (signal.aborted) { if (action !== 'test') reload(); return; }
      if ((row.custom || row.gateway) && action === 'remove') return reload();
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
    const sources = [live.json(base),loadConnections(preferences),preferences ? live.json('/api/workspace') : mode];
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
    if (id && row && !saved(row)) {
      throw new Error('Check the key for '+providerName(id)+' in Settings → API keys or choose another model.');
    }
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
    for (const {id} of options) select.add(new Option(providerName(id),id));
    if (model) select.add(new Option('Manage API keys…',''));
    select.disabled = false;
    const current = model ? connection?.id : search;
    if (current && options.some(row => row.id === current)) select.value = current;
    const existing = options.find(row => row.account_available);
    if (!current && existing) select.value = existing.id;
    function draw(replaceKey = false) {
      const row = options[select.selectedIndex];
      if (!row) {
        dialog.close();
        $('personal-provider-keys').click();
        return;
      }
      const label = providerName(row.id);
      const noKey = model && local(row.id);
      feedback.textContent = '';
      footer.replaceChildren(cancel);
      if (row.locked) {
        fields.replaceChildren(element('p', 'Your saved key needs permission from macOS. Allow access to use it for this session.'));
        footer.append(control('Unlock and connect', () => save(row)));
      } else if (noKey || (row.configured && !replaceKey)) {
        fields.replaceChildren(element('p', noKey ? 'Start the model server on this Mac. No key needed.' : 'A key is already available on this Mac.'));
        footer.append(control('Connect', () => save(row)));
        if (model && !noKey && row.writable) footer.append(control('Replace key', () => {
          draw(true);
          fields.querySelector('input')?.focus();
        }));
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
        let verified = true;
        if (row.locked) await unlock(row);
        if (model && !local(row.id)) {
          const {credential, tested} = await changeKey(live,row,'connect',key ? {key} : {});
          verified = tested;
          if (!credential.configured) throw new Error('Could not connect this key.');
          remember(row,credential);
        } else if (key) {
          const {credential} = await changeKey(live,row,'set',{key});
          if (!credential.configured) throw new Error('Could not save this key.');
          remember(row,credential);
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
        if (!verified && $('draft-status')) $('draft-status').textContent = 'Key verification unavailable. Send a message to check model access.';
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
    select.onchange = () => draw();
    draw();
    (fields.querySelector('input') || select).focus();
  }
  return {refresh, open, prepare,
    accountChanged() {
      if (!dialog.open) return;
      for (const option of select.options) option.text = providerName(option.value);
    },
    enableSearch:() => unlock(credential('search',search)),
    get checking() { return !credentials && !failed; },
    get failed() { return failed; },
    get modelLocked() { return credential('model',connection?.id)?.locked; },
    get searchLocked() { return credential('search',search)?.locked; },
    get connection() { return connection; },
    get modelName() { return connection && providerName(connection.id); },
    get search() { return search && providerName(search); }};
}

function addCustomKey(host, client, signal, scope, rows, saved) {
  const add = control('Add provider', () => {
    host.innerHTML = `<form class="custom-key">
      <label>API format<select name="kind">
        <option value="openai-compatible">OpenAI compatible · LiteLLM and others</option>
        <option value="anthropic">Anthropic Messages</option>
        <option value="search">Search</option><option value="other">Other API</option>
      </select></label>
      <label>Provider name<input name="provider" placeholder="Janelia" pattern="[a-zA-Z0-9][a-zA-Z0-9._\\-]{0,127}"
        title="Start with a letter or number. Use letters, numbers, dots, dashes or underscores." required autocomplete="off" spellcheck="false"></label>
      <label>Base URL<input type="url" name="endpoint" maxlength="2048" placeholder="https://models.example.org/v1" autocomplete="off" spellcheck="false" required></label>
      <label>API key<input type="password" name="secret" maxlength="8192" autocomplete="new-password" spellcheck="false" required></label>
      <div class="gateway-model">
        <label for="gateway-model">Default model</label>
        <div><input name="model" id="gateway-model" placeholder="Enter a model ID" autocomplete="off" spellcheck="false" maxlength="512" required>
          <select name="discovered" hidden aria-label="Available models"></select>
          <button type="button" class="control">Find models</button></div>
      </div>
      <small></small>
      <span class="key-feedback" role="status"></span>
      <div class="key-actions"><button type="submit" class="control primary">Save provider</button></div>
    </form>`;
    const form = host.querySelector('form'), fields = form.elements;
    const feedback = form.querySelector('[role=status]'), modelRow = form.querySelector('.gateway-model');
    const find = modelRow.querySelector('button'), submit = form.querySelector('[type=submit]');
    const isModel = () => ['openai-compatible','anthropic'].includes(fields.kind.value);
    const cancel = () => { fields.secret.value = ''; host.replaceChildren(add); add.focus(); };
    form.querySelector('.key-actions').append(control('Cancel', cancel));
    form.onkeydown = e => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); cancel(); } };
    function resetModels() {
      fields.discovered.hidden = true;
      fields.discovered.replaceChildren();
      fields.model.hidden = false;
      fields.model.required = isModel();
      find.textContent = 'Find models';
      feedback.textContent = '';
    }
    fields.kind.onchange = () => {
      resetModels();
      fields.model.value = '';
      modelRow.hidden = !isModel();
      fields.endpoint.placeholder = fields.kind.value === 'anthropic' ? 'https://models.example.org' : 'https://models.example.org/v1';
      submit.textContent = isModel() ? 'Save provider' : 'Save key';
      form.querySelector('small').textContent = isModel()
        ? 'Use the API base URL. This host will contact the provider. OpenSci encrypts the key for your signed-in hosts.'
        : 'The key is available on hosts with a matching provider and endpoint.';
    };
    fields.kind.onchange();
    fields.endpoint.oninput = () => { resetModels(); fields.model.value = ''; };
    fields.secret.oninput = resetModels;
    fields.discovered.onchange = () => { fields.model.value = fields.discovered.value; };
    function target() {
      if (![fields.provider, fields.endpoint, fields.secret].every(input => input.reportValidity())) return;
      const id = fields.provider.value, type = fields.kind.value;
      const raw = fields.endpoint.value;
      const url = URL.canParse(raw) && new URL(raw);
      if (!url || url.protocol !== 'https:' || /[@?#\\\s]/.test(raw) || !fields.secret.value.trim()) {
        feedback.textContent = 'Enter a key and an HTTPS base URL without credentials, query or fragment.';
        return;
      }
      const endpoint = url.href.replace(/\/+$/,'');
      if (isModel() && (/\/(?:chat\/completions|messages|models|responses)$/i.test(endpoint) ||
          (type === 'anthropic' && endpoint.endsWith('/v1')))) {
        feedback.textContent = type === 'anthropic' ? 'Use the base URL before /v1/messages.' : 'Use the base URL before /chat/completions, often ending in /v1.';
        fields.endpoint.focus();
        return;
      }
      const target = {kind:isModel() ? 'model' : type, id, endpoint, provider:isModel() ? type : id};
      const existing = rows.find(row => row.kind === target.kind && row.id.toLowerCase() === id.toLowerCase());
      // An owner may already have saved this exact key before adding a model.
      if (existing?.custom && Object.entries(target).every(([k,v]) => existing.account_target[k] === v)) {
        return existing;
      }
      if (existing && isModel()) {
        feedback.textContent = 'This name is in use. Choose another name or replace the saved key.';
        fields.provider.focus();
        return;
      }
      return {custom:true,account_target:target,scope};
    }
    find.onclick = async () => {
      if (!fields.discovered.hidden) {
        resetModels();
        fields.model.focus();
        return;
      }
      const destination = target();
      if (!destination) return;
      form.inert = true;
      feedback.textContent = 'Looking up models from this host…';
      try {
        const {models} = await changeKey(client,destination,'discover',{key:fields.secret.value.trim()},signal);
        if (signal.aborted) return;
        if (!models.length) {
          feedback.textContent = 'No models listed. Enter a model ID from your provider.';
          return;
        }
        fields.discovered.replaceChildren(...models.map(id => new Option(id,id)));
        if (models.includes(fields.model.value)) fields.discovered.value = fields.model.value;
        fields.discovered.onchange();
        fields.discovered.hidden = false;
        fields.model.hidden = true;
        find.textContent = 'Enter ID';
        feedback.textContent = '';
      } catch {
        feedback.textContent = 'Could not list models. Check the URL and key, or enter a model ID if the provider does not list models.';
      } finally {
        form.inert = false;
        if (!signal.aborted) (fields.discovered.hidden ? fields.model : fields.discovered).focus();
      }
    };
    fields.provider.focus();
    form.onsubmit = async e => {
      e.preventDefault();
      const destination = target();
      if (!destination) return;
      const body = {key:fields.secret.value.trim()};
      if (isModel()) {
        body.default_model = fields.model.value.trim();
        if (!body.default_model) { feedback.textContent = 'Choose or enter a model ID.'; return; }
      }
      fields.secret.value = '';
      form.inert = true;
      feedback.textContent = 'Saving…';
      try {
        const result = await changeKey(client,destination,'set',body);
        if (isModel() && !result.credential.gateway) {
          feedback.textContent = 'The key was saved. Update this host to enable the model connection.';
          form.inert = false;
          return;
        }
        saved(destination.account_target);
      } catch (error) {
        if (signal.aborted) return;
        form.inert = false;
        feedback.textContent = error.status === 409 ? 'This provider already exists or changed. Review the saved keys.' :
          'Could not save the provider. Check the name, base URL and key and try again.';
      }
    };
  });
  host.replaceChildren(add);
}

export function providerKeySettings(mode, modelCredentialsChanged, source) {
  const hosted = mode.hosted;
  const owner = mode.desktop || hosted?.account.can_manage_provider_keys;
  const local = owner ? liveClient(null, null, '', hosted?.account.subject) : null;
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
    if (!owner && !source) {
      info.textContent = 'The host owner manages provider keys.';
      return;
    }
    async function load(added,opening = false) {
      pending?.abort();
      const {signal} = pending = new AbortController();
      $('key-groups').hidden = true;
      clearKeys();
      $('key-new').replaceChildren();
      info.textContent = 'Loading providers…';
      access.replaceChildren();
      try {
        const {client,inventory,change,description} = source ? await source(signal,opening) : {client:local};
        if (signal.aborted) return;
        const result = inventory || await client.json(base, undefined, signal);
        if (signal.aborted) return;
        const saved = row => Number(Boolean(row.configured || row.stored || row.custom));
        const rows = result.credentials.sort((a,b) => saved(b) - saved(a));
        const update = change || ((...args) => changeKey(client,...args));
        const reload = () => refreshAccount?.();
        table.append(...rows.map(row => providerRow(row,update,signal,modelCredentialsChanged,mode.desktop,reload)));
        if (!rows.length) {
          const empty = table.createTBody().insertRow().insertCell();
          empty.colSpan = 4;
          empty.textContent = 'No providers configured.';
        }
        $('search-test-note').hidden = !rows.some(row => row.kind === 'search');
        if (result.custom_scope) addCustomKey($('key-new'),client,signal,result.custom_scope,rows,destination => {
          if (destination.kind === 'model') modelCredentialsChanged?.();
          refreshAccount?.(destination);
        });
        $('key-groups').hidden = false;
        info.textContent = description || (added?.kind === 'model' ? added.id+' saved. Choose it in the chat’s model picker.' :
          'OpenSci encrypts your keys and makes them available on all your signed-in hosts.');
      } catch {
        if (signal.aborted) return;
        access.replaceChildren(control('Retry', load));
        info.textContent = 'Could not load provider keys.';
      }
    }
    refreshAccount = load;
    void load(undefined,true);
  }
  return {show, accountChanged:() => refreshAccount?.()};
}
