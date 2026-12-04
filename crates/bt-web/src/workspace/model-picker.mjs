import {$, button, element} from './dom.mjs';
import {fixedRate, rateRange, sortedRows, modelFeatures, modelLatency, modelModality, modelRate} from './live.mjs';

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
    ['Model modality', () => modality], ['Reasoning', r => Number(reasoning(r))]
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
      modelLatency(route.latency_p50_ms), modality, reasoning(route) ? 'Yes' : 'Unlisted'];
    values.forEach((value, i) => {
      const cell = row.insertCell();
      cell.textContent = value;
      cell.dataset.label = columns[i + 1][0];
      if (value === '—') cell.title = 'Not reported';
    });
  }
  return table;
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
    const cache = new Map();
    let fromRow;
    function showModelList() {
      lookup?.abort();
      choice.hidden = false;
      back.hidden = details.hidden = true;
      title.textContent = live ? 'Change model' : 'Recorded models';
      error.textContent = '';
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
      lookup?.abort();
      const controller = new AbortController();
      lookup = controller;
      choice.hidden = true;
      back.hidden = details.hidden = false;
      title.textContent = option.label;
      error.textContent = '';
      table.replaceChildren();
      $('endpoint-prices').textContent = '';
      const currentTag = option.value === current ? view.session.provider_endpoint : null;
      automatic.setAttribute('aria-current', String(!currentTag));
      automatic.onclick = () => apply(option);
      automatic.focus();
      status.textContent = 'Loading providers…';
      try {
        let routes = cache.get(option.value);
        if (!routes) {
          const path = '/models/connections/' + encodeURIComponent(connection) + '/endpoints?';
          const data = await live.json(path + new URLSearchParams({model:option.value}), undefined, controller.signal);
          if (!active() || controller.signal.aborted) return;
          routes = data.endpoints;
          cache.set(option.value, routes);
        }
        status.textContent = routes.length ? '' : 'OpenRouter lists no endpoints for this model ID.';
        if (currentTag && !routes.some(r => r.tag === currentTag)) status.textContent = 'Current endpoint is no longer listed: ' + currentTag;
        if (routes.length) {
          $('endpoint-prices').textContent = 'Listed input ' + rateRange(routes,'input_usd_per_token') + ' · output ' + rateRange(routes,'output_usd_per_token');
          table.append(endpointTable(routes, option, currentTag, tag => apply(option, tag)));
        }
      } catch (e) {
        if (!active() || controller.signal.aborted) return;
        status.textContent = 'Could not load providers. ';
        status.append(button('Retry', () => providerPage(option, row), 'text-button'));
      }
    }
    dialog.onclose = () => lookup?.abort();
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
      const prices = options.some(option => option.details);
      $('model-label').textContent = prices ? 'USD per million tokens' : '';
      list.classList.toggle('with-prices', prices);
      const columns = [['Model', o => o.label], ['Input', o => fixedRate(o.details?.input_usd_per_token)], ['Output', o => fixedRate(o.details?.output_usd_per_token)]];
      let sortColumn, descending;
      function filterModels() {
        const words = search.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
        const matching = options.filter(option => words.every(word =>
          (option.label + ' ' + (option.features || '')).toLowerCase().includes(word)));
        const rows = sortedRows(matching, sortColumn?.[1], descending).map(option => {
          const row = button('', () => hasProviders ? providerPage(option, row) : apply(option), 'model-row');
          if (option.value === current) row.setAttribute('aria-current', 'true');
          const name = element('span', option.label, 'model-name');
          const features = option.details && !option.details.reasoning
            ? [option.features, 'Reasoning unlisted'].filter(Boolean).join(' · ') : option.features;
          if (features) name.append(element('small', features));
          row.append(name);
          if (prices) {
            for (const [label,rate] of [['Input',option.details?.input_usd_per_token],['Output',option.details?.output_usd_per_token]]) {
              const price = element('span',modelRate(rate),'model-price');
              price.setAttribute('aria-label',label + ': ' + (price.textContent === '—' ? 'rate unavailable' : price.textContent + ' per million tokens'));
              row.append(price);
            }
          }
          return row;
        });
        list.replaceChildren();
        if (prices && rows.length) {
          const header = element('div',null,'model-columns');
          columns.forEach((column, index) => {
            const active = column === sortColumn;
            const toggle = button(column[0] + (active ? descending ? ' ↓' : ' ↑' : ''), () => {
              descending = column === sortColumn && !descending;
              sortColumn = column;
              filterModels();
              list.querySelectorAll('.sort-column')[index].focus();
            }, 'sort-column');
            toggle.setAttribute('aria-label','Sort by ' + column[0] + (active ? descending ? ', descending' : ', ascending' : ''));
            header.append(toggle);
          });
          list.append(header);
        }
        list.append(...rows);
        error.textContent = rows.length ? '' : 'No matching models';
      }
      search.oninput = filterModels;
      search.onkeydown = event => {
        if (event.key === 'ArrowDown' || event.key === 'Enter') {
          event.preventDefault();
          const first = list.querySelector('.model-row');
          if (event.key === 'Enter') first?.click(); else first?.focus();
        }
      };
      filterModels();
    } catch (e) { if (active()) error.textContent = e.message; }
  };
}
