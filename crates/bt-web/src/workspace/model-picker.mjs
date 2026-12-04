import {$, button, element} from './dom.mjs';
import {fixedRate, formatRange, routeRange, sortedRows, modelFeatures, modelLatency, modelModality, modelRate, reasoningCoverage, reasoningForm, tokenPrice} from './live.mjs';

function endpointTable(endpoints, model, currentTag, choose) {
  const table = element('table', null, 'endpoint-table');
  table.setAttribute('aria-labelledby', 'endpoint-heading');
  const head = table.createTHead().insertRow();
  const body = table.createTBody();
  const modality = modelModality(model.details) || '—';
  const reasoning = route => route.supported_parameters.some(p => ['reasoning','include_reasoning','reasoning_effort'].includes(p));
  const columns = [
    ['Provider', r => r.provider], ['Input', r => fixedRate(r.input_usd_per_token)],
    ['Output', r => fixedRate(r.output_usd_per_token)], ['Latency', r => r.latency_p50_ms],
    ['Model modality', () => modality], ['Reasoning', r => reasoningForm(r.observed_reasoning)]
  ];
  const rows = [];
  let sortKey, descending;
  for (const [label, get] of columns) {
    const column = element('th');
    column.scope = 'col';
    const toggle = button(label, () => {
      descending = sortKey === label && !descending;
      sortKey = label;
      for (const th of head.cells) th.removeAttribute('aria-sort');
      column.setAttribute('aria-sort', descending ? 'descending' : 'ascending');
      body.append(...sortedRows(rows, item => get(item.route), descending).map(item => item.row));
    }, 'sort-column');
    if (label === 'Latency') toggle.title = 'Median time to first token over the past 30 minutes';
    column.append(toggle);
    head.append(column);
  }
  for (const route of endpoints) {
    const row = body.insertRow();
    rows.push({row,route});
    const provider = element('th');
    const pick = button(route.provider, () => choose(route.tag), 'route-name');
    pick.disabled = !route.tag;
    if (route.tag && route.tag === currentTag) pick.setAttribute('aria-current', 'true');
    if (route.tag) row.onclick = e => { if (!pick.contains(e.target)) pick.click(); };
    provider.scope = 'row';
    if (route.tag) pick.append(' ', element('small', route.tag));
    provider.append(pick);
    const specs = [route.quantization?.toUpperCase(),
      route.context_tokens && route.context_tokens.toLocaleString() + ' context',
      route.max_output_tokens && route.max_output_tokens.toLocaleString() + ' max output',
      fixedRate(route.cache_read_usd_per_token) != null && modelRate(route.cache_read_usd_per_token) + ' cached input'
    ].filter(Boolean);
    if (specs.length) provider.append(element('small', specs.join(' · ')));
    row.append(provider);
    const values = [modelRate(route.input_usd_per_token), modelRate(route.output_usd_per_token),
      modelLatency(route.latency_p50_ms), modality, reasoningForm(route.observed_reasoning)];
    values.forEach((value, i) => {
      const cell = row.insertCell();
      cell.textContent = value;
      cell.dataset.label = columns[i + 1][0];
      if (i === 4) {
        cell.append(element('small', reasoning(route) ? 'Controls listed' : 'Controls unlisted'));
        cell.title = 'Audit of this named provider. Individual routes and settings can differ.';
      }
      if (value === '—') cell.title = 'Not reported';
    });
  }
  return table;
}

const rangeColumns = [
  {name:'Input', field:'input_usd_per_token', format:tokenPrice},
  {name:'Output', field:'output_usd_per_token', format:tokenPrice},
  {name:'Latency', field:'latency_p50_ms', format:modelLatency}
];

// Compare the visible models immediately. A numeric sort requests all matches at most three at a time.
function modelList({options, current, hasProviders, live, connection, active, choose}) {
  const list = $('model-list'), search = $('model-search'), status = $('model-error');
  const priced = !!hasProviders || options.some(o => o.details);
  const columns = priced ? rangeColumns : [];
  const header = element('div', null, 'model-columns');
  const queue = new Set(), byNode = new WeakMap();
  let matching = [], sort, descending = false, pending = 0;
  const visible = () => active() && !$('model-choice').hidden;
  const observer = new IntersectionObserver(entries => {
    for (const entry of entries) {
      const item = byNode.get(entry.target);
      if (entry.isIntersecting && !item.loaded && !item.loading) queue.add(item);
      else if (!sort?.field) queue.delete(item);
    }
    pump();
  }, {root:list});

  function drawRanges(item) {
    columns.forEach((col, i) => {
      const range = item.ranges?.[i];
      const listed = fixedRate(item.option.details?.[col.field]);
      const fallback = listed != null && !range;
      item.cells[i].textContent = fallback ? col.format(listed) + ' listed' : formatRange(range, col.format);
      item.cells[i].title = fallback ? 'Model catalog price. Provider range unavailable.'
        : col.field === 'latency_p50_ms' ? 'Range of provider medians for time to first token over the past 30 minutes'
        : 'Minimum and maximum provider rates per million tokens';
    });
  }
  function order() {
    if (!sort) return matching;
    const index = columns.indexOf(sort);
    return sortedRows(matching, item => index < 0 ? item.option.label : item.ranges?.[index]?.[descending ? 1 : 0], descending);
  }
  function pump() {
    while (visible() && pending < 3 && queue.size) {
      const item = queue.values().next().value;
      queue.delete(item);
      if (item.loading || item.loaded) continue;
      item.loading = true;
      pending++;
      live.endpoints(connection, item.option.value).then(routes => {
        item.ranges = columns.map(col => routeRange(routes, col.field));
      }).catch(() => {}).finally(() => {
        item.loading = false;
        item.loaded = true;
        pending--;
        drawRanges(item);
        if (!visible()) return;
        if (sort?.field && !queue.size && !pending) {
          const focus = document.activeElement;
          list.append(...order().map(i => i.row));
          if (focus?.classList.contains('model-row')) focus.focus({preventScroll:true});
          status.textContent = matching.length ? '' : 'No matching models';
        }
        pump();
      });
    }
  }
  const items = options.map(option => {
    const row = button('', () => choose(option, row), 'model-row');
    if (option.value === current) row.setAttribute('aria-current','true');
    const name = element('span', option.label, 'model-name');
    if (option.details || hasProviders) {
      const coverage = option.details?.reasoning_coverage;
      const features = hasProviders ? [modelModality(option.details), reasoningCoverage(coverage)].filter(Boolean).join(' · ') : option.features;
      if (features) name.append(element('small', features));
      if (coverage) name.title = reasoningCoverage(coverage, true);
    }
    row.append(name);
    const cells = columns.map(col => {
      const cell = element('span', null, 'model-price');
      cell.dataset.label = col.name;
      row.append(cell);
      return cell;
    });
    const item = {option, row, cells, search:(option.label + ' ' + (option.features || '') + ' ' + name.textContent).toLowerCase()};
    byNode.set(row, item);
    drawRanges(item);
    return item;
  });

  function filter() {
    observer.disconnect();
    queue.clear();
    const words = search.value.toLowerCase().trim().split(/\s+/).filter(Boolean);
    matching = items.filter(item => words.every(w => item.search.includes(w)));
    const sorted = order();
    list.replaceChildren(...(priced && sorted.length ? [header] : []), ...sorted.map(i => i.row));
    status.textContent = matching.length ? '' : 'No matching models';
    if (!hasProviders) return;
    for (const item of sorted) {
      if (item.loaded || item.loading) continue;
      if (sort?.field) queue.add(item);
      else observer.observe(item.row);
    }
    if (sort?.field && (queue.size || pending)) status.textContent = 'Comparing provider ranges…';
    pump();
  }
  for (const col of [{name:'Model'}, ...columns]) {
    const toggle = button(col.name, () => {
      descending = sort === col && !descending;
      sort = col;
      for (const b of header.children) { b.textContent = b.dataset.label; b.removeAttribute('aria-pressed'); }
      toggle.textContent = col.name + (descending ? ' ↓' : ' ↑');
      toggle.setAttribute('aria-pressed','true');
      filter();
      toggle.focus();
    }, 'sort-column');
    toggle.dataset.label = col.name;
    toggle.setAttribute('aria-label','Sort by ' + col.name);
    if (col.field) toggle.title = 'Lowest minimum first, or highest maximum first';
    header.append(toggle);
  }
  list.classList.toggle('with-prices',priced);
  $('model-label').textContent = priced ? 'Provider ranges · USD per million tokens · Median time to first token' : '';
  search.oninput = filter;
  search.onkeydown = event => {
    if (event.key === 'ArrowDown' || event.key === 'Enter') {
      event.preventDefault();
      const first = list.querySelector('.model-row');
      if (event.key === 'Enter') first?.click(); else first?.focus();
    }
  };
  filter();
  return {resume:filter, pause() { observer.disconnect(); queue.clear(); }};
}

export function bindModelPicker({live, sessions, currentView, mainSession, select, drawModel}) {
  $('close-model').onclick = () => $('model-dialog').close();
  let modelRequest = 0;
  $('change-model').onclick = async () => {
    const request = ++modelRequest;
    const view = currentView();
    if (!view) return;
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
    const branch = view.branch;
    const connection = view.session.connection_id;
    const active = () => request === modelRequest && dialog.open && currentView() === view && view.branch === branch;
    let current, hasProviders, saving = false, lookup;
    let models, fromRow;
    function showModelList() {
      lookup?.abort();
      choice.hidden = false;
      back.hidden = details.hidden = true;
      title.textContent = live ? 'Change model' : 'Recorded models';
      error.textContent = '';
      models?.resume();
      (fromRow?.isConnected ? fromRow : search).focus();
    }
    async function apply(option, tag = null) {
      if (!active() || saving) return;
      if (!live) {
        dialog.close();
        if (option.value !== view.session.session_id) select(option.value);
        return;
      }
      saving = true;
      try {
        const {session} = await live.json('/sessions/' + view.session.session_id, {
          branch_id:branch, connection_id:connection, model_id:option.value,
          provider_endpoint:tag, reset_model_to_default:false
        });
        if (session.settings_revision_id >= view.session.settings_revision_id) view.session = session;
        if (active()) { drawModel(); dialog.close(); }
      } catch (e) { if (active()) error.textContent = e.message; }
      finally { saving = false; }
    }
    async function providerPage(option, row) {
      if (saving) return;
      fromRow = row;
      models?.pause();
      lookup?.abort();
      const controller = new AbortController();
      lookup = controller;
      choice.hidden = true;
      back.hidden = details.hidden = false;
      title.textContent = option.label;
      error.textContent = '';
      table.replaceChildren();
      $('endpoint-prices').textContent = '';
      $('endpoint-reasoning').textContent = reasoningCoverage(option.details?.reasoning_coverage, true);
      const currentTag = option.value === current ? view.session.provider_endpoint : null;
      automatic.setAttribute('aria-current', String(!currentTag));
      automatic.onclick = () => apply(option);
      automatic.focus();
      status.textContent = 'Loading providers…';
      try {
        const routes = await live.endpoints(connection, option.value);
        if (!active() || controller.signal.aborted) return;
        status.textContent = routes.length ? '' : 'OpenRouter lists no endpoints for this model ID.';
        if (currentTag && !routes.some(r => r.tag === currentTag)) status.textContent = 'Current endpoint is no longer listed: ' + currentTag;
        if (routes.length) {
          $('endpoint-prices').textContent = rangeColumns.map(col => col.name + ' ' + formatRange(routeRange(routes, col.field), col.format)).join(' · ');
          table.append(endpointTable(routes, option, currentTag, tag => apply(option, tag)));
        }
      } catch (e) {
        if (!active() || controller.signal.aborted) return;
        status.textContent = 'Could not load providers. ';
        status.append(button('Retry', () => providerPage(option, row), 'text-button'));
      }
    }
    dialog.onclose = () => { lookup?.abort(); models?.pause(); };
    back.onclick = () => { if (!saving) showModelList(); };
    search.value = '';
    search.oninput = search.onkeydown = null;
    list.replaceChildren();
    showModelList();
    error.textContent = 'Loading models…';
    dialog.showModal();
    search.focus();
    try {
      let options;
      if (live) {
        const inventory = await live.catalog(connection);
        if (!active()) return;
        const {models, default_model, provider} = inventory.connections[0];
        hasProviders = provider === 'openrouter';
        current = view.session.model_id || default_model;
        const byId = new Map(models.map(model => [model.model_id, model.details]));
        options = [...new Set([current, ...byId.keys()].filter(Boolean))].map(id => ({
          value:id, label:id, details:byId.get(id), features:modelFeatures(byId.get(id))
        }));
      } else {
        current = view.session.session_id;
        options = [...sessions.values()].filter(v => v.session.model_id).map(v => ({
          value:v.session.session_id, label:v.session.model_id + ' · ' + (v === mainSession() ? 'Main chat' : v.name)
        }));
      }
      models = modelList({options,current,hasProviders,live,connection,active,
        choose:(option,row) => hasProviders ? providerPage(option,row) : apply(option)});
    } catch (e) { if (active()) error.textContent = e.message; }
  };
}
