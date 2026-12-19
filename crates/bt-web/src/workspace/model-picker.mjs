import {$, button, element, showPicker} from './dom.mjs';
import {providerName} from './provider-keys.mjs';
import {catalogNumber, fixedRate, formatRange, modelFeatures, modelLatency, modelModality, modelRate,
  modelRawReasoning, providerReasoning, reasoningCoverage, routeRange, sortedRows, tokenPrice} from './live.mjs';

const tokenCount = tokens => tokens.toLocaleString('en-US');
const numericColumns = [
  {key:'input_usd_per_token', label:'Input/M', help:'Input price in USD per million tokens.', format:tokenPrice},
  {key:'output_usd_per_token', label:'Output/M', shortLabel:'Out/M', help:'Output price in USD per million tokens.', format:tokenPrice},
  {key:'latency_p50_ms', label:'Latency', help:'Median time to first token over the past 30 minutes.', format:modelLatency},
  {key:'context_tokens', label:'Max In', help:'Context window in tokens, shared by input and output.', format:tokenCount, limit:true},
  {key:'max_output_tokens', label:'Max Out', help:'Maximum output tokens per completion.', format:tokenCount, limit:true}
];
const modality = {key:'modality', label:'Modality', help:'Model input → output types.'};
const reasoning = {key:'reasoning', label:'Reasoning', help:'Reasoning observed in responses from sampled providers.'};
const metrics = [...numericColumns, modality, reasoning];
const retention = {key:'retention', label:'Data retention', help:'OpenRouter’s published data retention policy for this endpoint.'};
const providerColumns = [retention, ...metrics];

const retentionPolicies = {
  zero_retention: {label:'ZDR', note:'Zero data retention. Prompts and responses have no routine storage after processing and are excluded from training.'},
  safety_retention: {label:'Safety retention', note:'Prompts and responses may be stored for abuse prevention and are excluded from training.'},
  retention_and_training: {label:'Retention and training', note:'This endpoint may retain prompts and responses and may use them for training.'},
  unknown: {label:'Unknown', note:'A data retention policy could not be verified for this endpoint.'}
};

export function retentionPresentation(policy) {
  let source;
  try {
    const url = new URL(policy?.source_url);
    if (url.protocol === 'https:' && !url.username && !url.password) source = url.href;
  } catch {
    // Missing or invalid source links leave the policy unverified.
  }
  const checked = policy?.checked_at;
  const dated = typeof checked === 'string' && /^\d{4}-\d{2}-\d{2}T/.test(checked) && Number.isFinite(Date.parse(checked));
  if (!source || !dated || !Object.hasOwn(retentionPolicies, policy.kind)) {
    return {...retentionPolicies.unknown, selection:{kind:'unknown'}};
  }
  return {...retentionPolicies[policy.kind], source, checked, selection:policy};
}

function showRetention(item, route) {
  const {label, note, source, checked} = retentionPresentation(route.retention_policy);
  const cell = item.cells[retention.key];
  item.values[retention.key] = label === 'Unknown' ? null : label;
  cell.textContent = label;

  const details = element('details', null, 'retention-details');
  const disclosure = element('summary', 'Details');
  const endpoint = [route.provider, route.tag].filter(Boolean).join(' · ');
  disclosure.setAttribute('aria-label', 'Data retention details for ' + endpoint);
  details.append(disclosure, element('p', note));
  if (source) {
    const link = element('a', 'Policy source');
    link.href = source;
    link.target = '_blank';
    link.rel = 'noopener noreferrer';
    link.setAttribute('aria-label', 'Data retention source for ' + endpoint + ' (opens in a new tab)');
    const date = element('time', checked.slice(0, 10));
    date.dateTime = checked;
    const stamp = element('span', 'Checked ', 'retention-checked');
    stamp.append(date);
    details.append(link, stamp);
  }
  cell.append(details);
}

function comparisonTable(name, columns, onSort) {
  const table = element('table', null, 'picker-table');
  table.setAttribute('aria-label', name === 'Model' ? 'Models' : 'Providers');
  const head = table.createTHead().insertRow();
  const body = table.createTBody();
  let sortKey, descending = false;
  for (const col of [{key:'name', label:name}, ...columns]) {
    const th = element('th');
    th.scope = 'col';
    th.dataset.column = col.key;
    const label = name === 'Provider' && col.shortLabel ? col.shortLabel : col.label;
    const toggle = button(label, () => {
      descending = sortKey === col.key && !descending;
      sortKey = col.key;
      for (const cell of head.cells) cell.removeAttribute('aria-sort');
      th.setAttribute('aria-sort', descending ? 'descending' : 'ascending');
      onSort(sortKey, descending);
    }, 'sort-column');
    toggle.setAttribute('aria-label', 'Sort by ' + label);
    if (col.help) toggle.title = col.help;
    th.append(toggle);
    head.append(th);
  }
  if (!columns.length) head.hidden = true;
  return {table, body};
}

function choiceRow(name, choose, current, columns, className) {
  const row = element('tr');
  const th = element('th');
  th.scope = 'row';
  const pick = button(name, () => choose?.(pick), 'picker-choice ' + className);
  pick.disabled = !choose;
  if (current) pick.setAttribute('aria-current', 'true');
  if (choose) row.onclick = event => {
    if (!pick.contains(event.target) && !event.target.closest('.retention-details')) pick.click();
  };
  th.append(pick);
  row.append(th);
  const cells = {};
  for (const col of columns) {
    cells[col.key] = row.insertCell();
    cells[col.key].dataset.column = col.key;
  }
  return {row, pick, cells, values:{name}};
}

function showValue(item, col, value, help, suffix = '') {
  item.values[col.key] = value;
  const cell = item.cells[col.key];
  if (value == null) cell.textContent = '—';
  else if (Array.isArray(value)) cell.textContent = formatRange(value, col.format);
  else cell.textContent = (col.format ? col.format(value) : value) + suffix;
  cell.title = help || (value == null ? 'Not reported.' : col.help);
}

function orderRows(items, key, descending) {
  if (!key) return items;
  return sortedRows(items, item => {
    const value = item.values[key];
    return Array.isArray(value) ? value[descending ? 1 : 0] : value;
  }, descending);
}

function endpointTable(endpoints, model, currentTag, choose) {
  const rows = [];
  const {table, body} = comparisonTable('Provider', providerColumns, (key, descending) => {
    body.replaceChildren(...orderRows(rows, key, descending).map(item => item.row));
  });
  table.classList.add('provider-table');
  for (const route of endpoints) {
    const item = choiceRow(route.provider, choose && route.tag && (() => choose(route)),
      !!route.tag && route.tag === currentTag, providerColumns, 'route-name');
    showRetention(item, route);
    const specs = [route.tag];
    if (route.quantization && route.quantization.toLowerCase() !== 'unknown') specs.push(route.quantization.toUpperCase());
    if (specs.some(Boolean)) item.pick.append(element('small', specs.filter(Boolean).join(' · ')));
    for (const col of numericColumns) {
      let help = col.help;
      if (col.key === 'input_usd_per_token' && fixedRate(route.cache_read_usd_per_token) != null)
        help += ' Cached input costs ' + modelRate(route.cache_read_usd_per_token) + ' per million tokens.';
      showValue(item, col, catalogNumber(route[col.key]), help);
    }
    showValue(item, modality, modelModality(model.details) || null);
    const observed = providerReasoning(route.observed_reasoning);
    const controls = route.supported_parameters.some(p => ['reasoning','include_reasoning','reasoning_effort'].includes(p));
    const scope = route.observed_reasoning ? ' The audit sampled this named provider. This particular route or tier is unverified.' : '';
    showValue(item, reasoning, observed.label, observed.note + scope +
      (controls ? ' The route lists reasoning controls.' : ' The route does not list reasoning controls.'));
    rows.push(item);
    body.append(item.row);
  }
  return table;
}

// Fetch route ranges for visible models, or for all search matches when sorting by a route metric.
function modelList({options, current, hasProviders, live, connection, active, choose}) {
  const list = $('model-list'), search = $('model-search'), status = $('model-error');
  const columns = hasProviders || options.some(o => o.details) ? metrics : [];
  const queue = new Set(), byNode = new WeakMap();
  let matching = [], sortKey, descending = false, pending = 0;
  const visible = () => active() && !$('model-choice').hidden;
  const needsRanges = () => numericColumns.some(col => col.key === sortKey);
  const {table, body} = comparisonTable('Model', columns, (key, desc) => {
    sortKey = key;
    descending = desc;
    filter();
  });
  list.replaceChildren(table);
  const observer = new IntersectionObserver(entries => {
    if (!visible()) return;
    for (const entry of entries) {
      const item = byNode.get(entry.target);
      if (entry.isIntersecting && !item.loaded && !item.loading) queue.add(item);
      else if (!needsRanges()) queue.delete(item);
    }
    pump();
  }, {root:list});

  function drawNumbers(item, routes = []) {
    for (const col of numericColumns) {
      const bounds = routeRange(routes, col.key);
      const listed = catalogNumber(item.option.details?.[col.key]);
      if (bounds) {
        showValue(item, col, col.limit ? bounds[1] : bounds,
          col.help + (col.limit ? ' Largest limit among listed routes.' : ' Minimum and maximum among listed routes.'));
      } else {
        const source = listed == null ? ' No value reported.' : ' From the model catalog.';
        showValue(item, col, listed, col.help + source, listed != null && col.format === tokenPrice ? ' listed' : '');
      }
    }
  }
  function reorder() {
    const focus = document.activeElement;
    const restoreFocus = body.contains(focus);
    body.replaceChildren(...orderRows(matching, sortKey, descending).map(i => i.row));
    if (restoreFocus && focus.isConnected) focus.focus({preventScroll:true});
  }
  function pump() {
    while (visible() && pending < 3 && queue.size) {
      const item = queue.values().next().value;
      queue.delete(item);
      if (item.loading || item.loaded) continue;
      item.loading = true;
      pending++;
      live.endpoints(connection, item.option.routeModel).then(routes => drawNumbers(item, routes)).catch(() => {}).finally(() => {
        item.loading = false;
        item.loaded = true;
        pending--;
        if (!visible()) return;
        if (needsRanges() && !queue.size && !pending) {
          reorder();
          status.textContent = matching.length ? '' : 'No matching models';
        }
        pump();
      });
    }
  }
  const items = options.map(option => {
    const item = choiceRow(option.label, choose && (pick => choose(option, pick)), option.value === current, columns, 'model-row');
    item.option = option;
    const coverage = option.details?.reasoning_coverage;
    if (columns.length) {
      drawNumbers(item);
      showValue(item, modality, modelModality(option.details) || null);
      showValue(item, reasoning, modelRawReasoning(coverage), reasoningCoverage(coverage));
    }
    item.search = [option.label, option.features, item.values.reasoning, coverage?.text && 'raw',
      coverage?.summary && 'summary'].filter(Boolean).join(' ').toLowerCase();
    byNode.set(item.row, item);
    return item;
  });
  function filter() {
    observer.disconnect();
    queue.clear();
    const words = search.value.toLowerCase().trim().split(/\s+/).filter(Boolean);
    matching = items.filter(item => words.every(w => item.search.includes(w)));
    reorder();
    status.textContent = matching.length ? '' : 'No matching models';
    if (!hasProviders) return;
    for (const item of matching) {
      if (item.loaded || item.loading) continue;
      if (needsRanges()) queue.add(item);
      else observer.observe(item.row);
    }
    if (needsRanges() && (queue.size || pending)) status.textContent = 'Comparing provider ranges…';
    pump();
  }
  search.oninput = filter;
  search.onkeydown = event => {
    if (event.key === 'ArrowDown' || event.key === 'Enter') {
      event.preventDefault();
      const first = body.querySelector('button');
      if (event.key === 'Enter') first?.click(); else first?.focus();
    }
  };
  filter();
  return {resume:filter, pause() { observer.disconnect(); queue.clear(); }};
}

export function bindModelPicker({live:client, hosted, sessions, currentView, mainSession, select, drawModel, manageKeys, refreshProviders}) {
  $('close-model').onclick = () => $('model-dialog').close();
  let compare = $('compare-models');
  if (!compare) {
    compare = element('button','Compare models and routes…','text-button');
    compare.type = 'button'; compare.id = 'compare-models'; compare.hidden = true;
    $('model-choice').append(compare);
  }
  let modelRequest = 0;
  const browse = $('browse-models');
  browse.hidden = !client?.connections?.length;
  browse.onclick = () => open(true);
  $('change-model').onclick = () => open(false);
  async function open(readOnly, draft = null, providerId = null) {
    const request = ++modelRequest;
    const live = draft?.client || client;
    const view = currentView?.();
    if (!draft && !view && !readOnly) return;
    const dialog = $('model-dialog');
    const search = $('model-search');
    const list = $('model-list');
    const choice = $('model-choice');
    const details = $('model-endpoints');
    const back = $('back-models');
    const title = $('model-title');
    const automatic = $('automatic-route');
    const status = $('endpoint-status');
    const table = $('endpoint-table');
    const error = $('model-error');
    const readiness = $('model-readiness');
    let compact = Boolean(live && !readOnly);
    compare.hidden = true;
    readiness.hidden = true;
    const branch = view?.branch;
    const original = draft ? draft.session : view?.session;
    const connection = providerId ?? original?.connection_id ?? hosted?.connection_id ?? live?.connections?.[0]?.id;
    const choiceSession = connection === original?.connection_id ? original : null;
    const active = () => request === modelRequest && dialog.open && (readOnly || (draft ? draft.active() : currentView() === view && view.branch === branch));
    let current, hasProviders, saving = false, lookup;
    let models, fromRow;
    const providers = $('model-connection');
    function showProviders() {
      providers.removeAttribute('title');
      const ids = (live?.connections || []).map(c => c.id);
      $('model-connection-row').hidden = (!manageKeys && !draft?.client) || ids.length < 2;
      if (ids.length !== providers.length || ids.some((id,i) => providers.options[i].value !== id)) {
        providers.replaceChildren(...ids.map(id => new Option(providerName(id),id)));
      }
      providers.value = connection || '';
    }
    showProviders();
    // A preloaded remote window can predate a provider added on another host.
    // Keep the current list usable while checking for account changes.
    if (!providerId && refreshProviders) {
      void refreshProviders().then(() => { if (active()) showProviders(); }).catch(() => {
        if (active()) providers.title = 'Could not refresh providers. Reopen the picker to try again.';
      });
    }
    providers.onchange = () => {
      if (!active() || saving) { providers.value = connection; return; }
      models?.pause();
      lookup?.abort();
      void open(readOnly,draft,providers.value);
    };
    function showModelList() {
      lookup?.abort();
      choice.hidden = false;
      back.hidden = details.hidden = true;
      dialog.classList.toggle('model-quick',compact);
      compare.hidden = !compact || !models;
      title.textContent = readOnly ? 'Model catalog' : live ? 'Select model' : 'Recorded models';
      error.textContent = '';
      models?.resume();
      (fromRow?.isConnected ? fromRow : search).focus();
    }
    async function apply(option, route = null) {
      if (readOnly || !active() || saving) return;
      if (!live) {
        dialog.close();
        if (option.value !== view.session.session_id) select(option.value);
        return;
      }
      saving = true;
      error.textContent = '';
      try {
        const pickerRetention = route ? retentionPresentation(route.retention_policy).selection : {kind:'depends_on_route'};
        const settings = {
          connection_id:connection, model_id:route ? option.routeModel : option.value,
          provider_endpoint:route?.tag ?? null, reset_model_to_default:false,
          ...(hasProviders ? {picker_retention:pickerRetention} : {})
        };
        if (draft) { draft.choose(settings); dialog.close(); return; }
        const {session} = await live.json('/sessions/' + view.session.session_id, {...settings,branch_id:branch});
        if (session.settings_revision_id >= view.session.settings_revision_id) view.session = session;
        if (active()) { drawModel(); dialog.close(); }
      } catch (e) {
        if (!active()) return;
        error.textContent = e.message;
        if (hasProviders && e.status === 409) {
          const refresh = button('Refresh provider routes', () => providerPage(option, fromRow, true), 'text-button');
          error.append(' ', refresh);
          refresh.focus();
        }
      } finally { saving = false; }
    }
    async function providerPage(option, row, refresh = false) {
      if (saving) return;
      fromRow = row;
      models?.pause();
      lookup?.abort();
      const controller = new AbortController();
      lookup = controller;
      choice.hidden = true;
      dialog.classList.remove('model-quick');
      back.hidden = details.hidden = false;
      title.textContent = readOnly ? option.label : 'Choose provider';
      error.textContent = '';
      table.replaceChildren();
      const sameModel = option.value === current || option.routeModel === current;
      const currentTag = sameModel ? choiceSession?.provider_endpoint : null;
      const selected = $('current-route');
      selected.hidden = !currentTag;
      selected.textContent = currentTag ? current + ' · ' + currentTag : '';
      $('automatic-route-name').textContent = readOnly ? 'Automatic' : currentTag ? 'Use automatic' : option.label + ' · Automatic';
      automatic.disabled = readOnly;
      automatic.setAttribute('aria-current', String(option.value === current && !currentTag));
      automatic.onclick = () => apply(option);
      (readOnly || currentTag ? back : automatic).focus();
      status.textContent = 'Loading providers…';
      try {
        const routes = await live.endpoints(connection, option.routeModel, {refresh});
        if (!active() || controller.signal.aborted) return;
        status.textContent = option.routeModel !== option.value ? 'Provider routes for ' + option.routeModel : '';
        if (!routes.length) status.textContent = 'OpenRouter lists no endpoints for ' + option.routeModel + '.';
        if (currentTag) {
          const pinned = routes.find(route => route.tag === currentTag);
          if (pinned) selected.textContent = current + ' · ' + pinned.provider;
          else status.textContent = 'The saved provider route is no longer listed.';
        }
        if (routes.length) table.append(endpointTable(routes, option, currentTag, readOnly ? null : route => apply(option, route)));
      } catch (e) {
        if (!active() || controller.signal.aborted) return;
        status.textContent = 'Could not load providers. ';
        status.append(button('Retry', () => providerPage(option, row, true), 'text-button'));
      }
    }
    dialog.onclose = () => { lookup?.abort(); models?.pause(); };
    dialog.onclick = event => {
      if (saving || event.target !== dialog || !dialog.classList.contains('model-quick')) return;
      const box = dialog.getBoundingClientRect();
      if (event.clientX < box.left || event.clientX > box.right || event.clientY < box.top || event.clientY > box.bottom) dialog.close();
    };
    back.onclick = () => { if (!saving) showModelList(); };
    search.value = '';
    search.oninput = search.onkeydown = null;
    list.replaceChildren();
    showModelList();
    error.textContent = 'Loading models…';
    const anchor = !readOnly && (draft ? draft.anchor || $('draft-model') : $('change-model'));
    if (!dialog.open) showPicker(dialog,anchor,() => dialog.classList.contains('model-quick'),'end');
    search.focus();
    try {
      let options;
      if (live) {
        const inventory = await live.catalog(connection);
        if (!active()) return;
        const {models, default_model, provider, readiness_state} = inventory.connections[0];
        if (readiness_state && readiness_state !== 'ready' && readiness_state !== 'unknown_state') {
          let action;
          if (readiness_state === 'catalog_unavailable') action = 'Send a message to check the configured model.';
          else if (hosted && !hosted.account.can_manage_provider_keys) action = 'Ask the host owner to check the model connection.';
          else if (readiness_state === 'missing_auth') action = manageKeys ? '' : 'Check the provider key on the host.';
          else if (readiness_state === 'configured_model_unavailable') action = 'Choose an available model or update the default on the host.';
          else action = 'Check the model connection on the host.';
          const reason = readiness_state === 'missing_auth' ? 'API key needed' : readiness_state.replaceAll('_',' ');
          readiness.textContent = connection + ' · ' + reason + '. ' + action;
          if (!action) readiness.append(button(readOnly ? 'Back to API keys' : 'Manage API keys', () => {
            dialog.close();
            if (!readOnly) manageKeys();
          },'text-button'));
          readiness.hidden = false;
        }
        hasProviders = provider === 'openrouter';
        current = readOnly ? null : choiceSession?.model_id || default_model;
        const byId = new Map(models.map(model => [model.model_id, model.details]));
        options = [...new Set([current, ...byId.keys()].filter(Boolean))].map(id => ({
          value:id, label:id, routeModel:byId.get(id)?.alias_target || id,
          details:byId.get(id), features:modelFeatures(byId.get(id))
        }));
      } else {
        current = view.session.session_id;
        options = [...sessions.values()].filter(v => v.session.model_id).map(v => ({
          value:v.session.session_id, label:v.session.model_id + ' · ' + (v === mainSession() ? 'Main chat' : v.name)
        }));
      }
      const choose = hasProviders ? providerPage : readOnly ? null : option => apply(option);
      function compareModels() {
        compact = false; dialog.classList.remove('model-quick'); compare.hidden = true;
        title.textContent = readOnly ? 'Model catalog' : live ? 'Compare models' : 'Recorded models';
        models = modelList({options,current,hasProviders,live,connection,active,choose});
        search.focus();
      }
      if (compact) {
        function filter() {
          const words = search.value.toLowerCase().trim().split(/\s+/).filter(Boolean);
          const matches = options.filter(option => words.every(word =>
            (option.label+' '+(option.features || '')).toLowerCase().includes(word)));
          list.replaceChildren(...matches.map(option => {
            const item = button(option.label,() => choose(option,item),'model-option');
            if (option.value === current) item.setAttribute('aria-current','true');
            return item;
          }));
          error.textContent = matches.length ? '' : 'No matching models';
        }
        models = {resume:filter,pause() {}};
        search.oninput = filter;
        search.onkeydown = event => {
          if (event.isComposing || !['ArrowDown','Enter'].includes(event.key)) return;
          event.preventDefault();
          const first = list.firstElementChild;
          if (event.key === 'Enter') first?.click(); else first?.focus();
        };
        list.onkeydown = event => {
          if (!dialog.classList.contains('model-quick')) return;
          if (event.key === 'ArrowDown') { event.preventDefault(); event.target.nextElementSibling?.focus(); }
          if (event.key === 'ArrowUp') { event.preventDefault(); (event.target.previousElementSibling || search).focus(); }
        };
        compare.onclick = compareModels; compare.hidden = false;
        filter();
      } else compareModels();
    } catch (e) { if (active()) error.textContent = e.message; }
  }
  return draft => open(Boolean(draft?.readOnly),draft);
}
