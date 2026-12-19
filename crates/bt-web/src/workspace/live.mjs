import {isContextMaintenance} from './thread.mjs';

// A routed host supplies an authenticated Fetch-compatible transport before startup.
export let workspaceFetch = (...args) => fetch(...args);
export let workspacePath = '/workspace';
export let routerSubject, routerMessages;
export function configureWorkspaceTransport(request, path, subject, messages) {
  workspaceFetch = request;
  workspacePath = path;
  routerSubject = subject;
  routerMessages = messages;
}

export async function ownedHosts(directory = []) {
  if (!routerSubject || !/^\/connect\/[a-f0-9]{64}\/workspace$/.test(workspacePath)) return [];
  const pins = [...new Set(directory.map(e => e.route?.match(/^\/connect\/([a-f0-9]{64})\/workspace$/)?.[1]).filter(Boolean))].slice(0,64);
  const response = await fetch('/connect/desktop/account'+(pins.length ? '?known='+pins.join(',') : ''),{cache:'no-store',redirect:'error'});
  if (!response.ok) throw new Error('Sign in to OpenSci to see your hosts.');
  const account = await response.json();
  if (account.subject !== routerSubject) throw new Error('Your OpenSci account changed. Reconnect to this host.');
  for (const entry of directory) {
    const online = account.online?.[entry.route?.split('/')[2]];
    if (typeof online === 'boolean') entry.online = online;
  }
  return (account.hosts || []).filter(host => /^[a-f0-9]{64}$/.test(host.pin) && typeof host.name === 'string')
    .map(host => ({name:host.name, route:'/connect/'+host.pin+'/workspace', online:host.online === true}));
}

// Direct hosts already have their own origin. Routed hosts share the router's origin.
export function workspaceStorageScope(space, path = workspacePath) {
  return path === '/workspace' ? space : path + ':' + space;
}

export function liveClient(token, expired, prefix = '', participant, fetcher = workspaceFetch) {
  async function request(path, {body, headers, signal} = {}) {
    const response = await fetcher(prefix + path, {
      method: body === undefined ? 'GET' : 'POST',
      headers: {
        ...(token ? {Authorization:`Bearer ${token}`} : {'X-Belltower-Workspace':'1'}),
        ...(participant ? {'X-Belltower-Participant':encodeURIComponent(participant)} : {}),
        ...(body === undefined ? {} : {'Content-Type':body instanceof Blob ? 'application/octet-stream' : 'application/json'}),
        ...headers
      },
      body:body instanceof Blob ? body : JSON.stringify(body),
      cache:'no-store',
      redirect:'error',
      signal
    });
    if (!response.ok && !(response.status === 304 && headers?.['If-None-Match'])) {
      if (response.status === 401) expired?.();
      const contentType = response.headers.get('content-type') || '';
      const error = contentType.includes('json') ? await response.json().catch(() => null) : null;
      const detail = contentType.startsWith('text/plain') ? (await response.text()).slice(0, 400) : error?.message;
      throw Object.assign(new Error(detail || `Server returned ${response.status}.`), {status:response.status, code:error?.code});
    }
    return response;
  }

  const catalogs = new Map();
  function catalog(connection) {
    const entry = catalogs.get(connection) || {};
    catalogs.set(connection, entry);
    // Recheck a failed probe when the picker reopens after host configuration.
    const ready = entry.value?.connections?.[0]?.probe_ready;
    if (!entry.pending && (!ready || Date.now() - entry.updated >= 300_000)) {
      entry.pending = request('/models/connections/' + encodeURIComponent(connection))
        .then(response => response.json()).then(value => {
          entry.value = value;
          entry.updated = Date.now();
          return value;
        }).finally(() => { entry.pending = null; });
    }
    return entry.pending ?? entry.value;
  }

  const routes = new Map();
  function endpoints(connection, model, {refresh = false} = {}) {
    const path = '/models/connections/' + encodeURIComponent(connection) + '/endpoints?' + new URLSearchParams({model});
    const cached = routes.get(path);
    if (!refresh && cached && Date.now() < cached.expires) return cached.pending;
    const entry = {expires:Infinity};
    entry.pending = request(path).then(response => response.json()).then(data => {
      if (!Array.isArray(data.endpoints)) throw new Error('Missing provider list');
      entry.expires = Date.now() + 300_000;
      return data.endpoints;
    }).catch(error => {
      if (routes.get(path) === entry) routes.delete(path);
      throw error;
    });
    routes.set(path, entry);
    return entry.pending;
  }

  return {
    catalog, endpoints,
    invalidateModelCatalog() {
      // In-flight lookups retain their own entries and cannot populate the new cache.
      catalogs.clear();
      routes.clear();
    },
    async terminal(path,body,signal) { return (await request(path,{body,signal})).body; },
    async file(path, etag) {
      const response = await request(path,{headers:etag ? {'If-None-Match':etag} : {}});
      if (response.status === 304) return null;
      const blob = await response.blob();
      return {blob,size:Number(response.headers.get('x-workspace-file-size') ?? blob.size),etag:response.headers.get('etag')};
    },
    async upload(path, file) { await request(path,{body:file}); },
    async download(path) { return (await request(path)).blob(); },
    async json(path, body, signal) {
      const response = await request(path, {body, signal});
      const content = await response.text();
      return content ? JSON.parse(content) : undefined;
    },
    async watch(id, cursor, signal, receive, status) {
      // A task can have more agents than the browser allows outstanding
      // HTTP connections. Share one SSE reader but resume each child separately.
      const children = cursor instanceof Map ? new Map(cursor) : null;
      while (!signal.aborted) {
        let reader;
        try {
          const suffix = children ? 'subagents/stream?' + new URLSearchParams(children) : 'events/stream';
          const response = await request(`/sessions/${id}/${suffix}`, {
            headers:children || cursor == null ? {} : {'Last-Event-ID':String(cursor)},
            signal
          });
          status('Live');
          reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
          let pending = '';
          while (!signal.aborted) {
            const {value, done} = await reader.read();
            if (done) break;
            pending += value;
            let boundary;
            while ((boundary = /\r?\n\r?\n/.exec(pending))) {
              const frame = pending.slice(0, boundary.index);
              pending = pending.slice(boundary.index + boundary[0].length);
              const data = frame.split(/\r?\n/).filter(line => line.startsWith('data:'))
                .map(line => line.slice(5).replace(/^ /, '')).join('\n');
              if (!data) continue;
              const envelope = JSON.parse(data);
              if (envelope.event === 'error' || !envelope.data?.payload) {
                throw new Error(envelope.data?.message || 'Event stream interrupted.');
              }
              const event = envelope.data;
              if (signal.aborted) return;
              if (children && !children.has(event.session_id)) continue;
              const last = children ? children.get(event.session_id) : cursor;
              if (last != null && event.seq_id <= last) continue;
              receive(event);
              if (children) children.set(event.session_id, event.seq_id);
              else cursor = event.seq_id;
            }
          }
        } catch (error) {
          if (signal.aborted) return;
          if (error.status === 401 || error.status === 403) {
            status('Access expired. Reload to reconnect.');
            return;
          }
        } finally {
          await reader?.cancel().catch(() => {});
        }
        if (signal.aborted) return;
        status('Reconnecting…');
        await new Promise(resolve => setTimeout(resolve, 1000));
      }
    }
  };
}

// randomUUID is unavailable on plain HTTP LAN origins.
export function messageId() {
  if (crypto.randomUUID) return crypto.randomUUID();
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join('');
  return [hex.slice(0,8), hex.slice(8,12), hex.slice(12,16), hex.slice(16,20), hex.slice(20)].join('-');
}

// The native OffsetDateTime wire representation is calendar year + ordinal day.
export function wireTime(date = new Date()) {
  const year = date.getUTCFullYear();
  const day = Math.floor((date - Date.UTC(year, 0, 1)) / 86400000) + 1;
  return [year, day, date.getUTCHours(), date.getUTCMinutes(), date.getUTCSeconds(),
    date.getUTCMilliseconds() * 1000000, 0, 0, 0];
}

// Keep the original message in the trace. Only an explicit, standalone mention dispatches.
export function mentionsAgent(text) {
  const prose = text.replace(/(`+)[\s\S]*?\1/g, ' ');
  return /(?:^|\s)@agent(?=$|\s|[,:;!?.](?=\s|$))/iu.test(prose);
}

export function providerWait(until, now = Date.now(), reason) {
  const seconds = Math.ceil((until - now) / 1000);
  const label = reason === 'provider_credit_wait' ? 'Waiting for credits to settle' : 'Provider busy';
  return seconds > 0 ? `${label} · retrying in ${seconds}s` : 'Waiting for provider';
}

export function recoveryEvent(events, branch) {
  const last = events.findLast(e => e.branch_id === branch && (e.payload.TurnStarted || e.payload.TurnFinished
    || e.payload.SessionError || deferredFailure(e)));
  return last && (['provider_busy', 'provider_credit_wait', 'provider_billing', 'provider_authentication'].includes(last.payload.TurnFinished?.finish_reason) || deferredFailure(last)) ? last.event_id : null;
}

function deferredFailure(event) {
  const receipt = event.payload.RelatedSessionMessageRecorded;
  return receipt?.direction === 'received' && receipt.message.kind === 'error' && receipt.message.delivery_mode === 'notify';
}

export function agentActivity(previous, event) {
  const p = event.payload;
  const completion = p.CompletionRequested || p.CompletionChunk || p.CompletionFinished;
  if (isContextMaintenance(completion?.llm_call_ordinal)) return 'Compacting context';
  if (p.ContextCompacted || p.TurnFinished || p.SessionError) return '';
  if (p.TurnStarted) return 'Starting';
  if (p.CompletionRequested) return 'Contacting model';
  if (p.ToolApprovalRequested) return 'Awaiting approval';
  if (p.ToolCallRequested) return 'Using ' + p.ToolCallRequested.tool_name;
  if (p.CompletionFinished || p.ToolExecutionFinished) return '';
  if (p.CompletionChunk) {
    let status = previous;
    for (const delta of p.CompletionChunk.deltas) {
      if (delta.AppendReasoning) status = 'Thinking';
      if (delta.AppendText || delta.AppendRefusal) status = 'Writing';
      if (delta.OpenToolCall) status = 'Preparing tool call';
    }
    return status;
  }
  return previous;
}

// OpenRouter publishes decimal USD per token. Missing and variable rates have no fixed price.
export function fixedRate(raw) {
  if (typeof raw !== 'string' || !raw.trim()) return null;
  const value = Number(raw);
  return Number.isFinite(value) && value >= 0 ? value : null;
}
export function modelRate(raw) {
  const rate = fixedRate(raw);
  return rate === null ? '—' : '$' + (rate * 1e6).toLocaleString('en-US', {maximumSignificantDigits:8});
}
export function catalogNumber(raw) {
  return Number.isFinite(raw) && raw >= 0 ? raw : fixedRate(raw);
}
export function routeRange(routes, field) {
  const values = routes.map(row => catalogNumber(row[field])).filter(value => value != null);
  return values.length ? [Math.min(...values), Math.max(...values)] : null;
}

export function formatRange(range, format) {
  if (!range) return '—';
  const [lo, hi] = range;
  return lo === hi ? format(lo) : format(lo) + '–' + format(hi);
}
export const tokenPrice = rate => modelRate(String(rate));
export function sortedRows(rows, get, desc) {
  if (!get) return rows;
  return [...rows].sort((a, b) => {
    const x = get(a), y = get(b);
    if (x == null || y == null) return Number(x == null) - Number(y == null);
    const order = typeof x === 'number' ? x - y : String(x).localeCompare(String(y));
    return desc ? -order : order;
  });
}

export function modelModality(details) {
  if (!details) return '';
  const input = details.input_modalities.join(', ');
  const output = details.output_modalities.join(', ');
  return input || output ? (input || '—') + ' → ' + (output || '—') : '';
}

export function modelLatency(ms) {
  if (!Number.isFinite(ms) || ms < 0) return '—';
  return ms < 1000 ? Math.round(ms) + ' ms' : (ms / 1000).toLocaleString('en-US', {maximumFractionDigits:2}) + ' s';
}

const observedForms = {
  text: {label:'Raw', note:'The provider returned reasoning text.'},
  summary: {label:'Summary', note:'The provider returned a labeled reasoning summary.'},
  none_readable: {label:'None', note:'The provider returned no readable reasoning.'},
  text_or_none: {label:'Raw / None', note:'Some calls returned reasoning text and others returned no readable reasoning.'},
  text_without_answer_or_none: {label:'Raw / None', note:'Some calls returned reasoning text with an empty answer. Ordinary answers had no readable reasoning.'},
  summary_or_none: {label:'Summary / None', note:'Some calls returned a labeled summary and others returned no readable reasoning.'},
  inconclusive: {label:null, note:'The observations were inconclusive.'}
};
export const providerReasoning = form => observedForms[form] ?? {label:null, note:'This named provider was not tested.'};

export function modelRawReasoning(coverage) {
  if (coverage?.text > 0) return 'Yes';
  if (!coverage?.sampled || coverage.inconclusive) return null;
  return 'No';
}

export function modelFeatures(details) {
  return details ? [modelModality(details), details.reasoning && 'Reasoning controls listed'].filter(Boolean).join(' · ') : '';
}

export function reasoningCoverage(c) {
  if (!c?.sampled) return 'No named providers tested.';
  const seen = [c.text + ' with reasoning text', c.summary + ' with a labeled summary'];
  if (c.without_readable) seen.push(c.without_readable + ' without readable reasoning');
  if (c.inconclusive) seen.push(c.inconclusive + ' inconclusive');
  return c.readable + '/' + c.sampled + ' returned readable reasoning. ' + c.sampled + ' named ' + (c.sampled === 1 ? 'provider' : 'providers') + ' tested through ' +
    c.observed_through + ' · ' + seen.join(' · ');
}

export function formatUsd(decimal) {
  const [dollars, fraction = ''] = String(decimal).split('.');
  const grouped = dollars.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  return '$' + grouped + '.' + fraction.replace(/0+$/, '').padEnd(2, '0');
}

// Encode only a file the participant selected. The server checks its signature and digest.
export async function imageInput(file) {
  if (file.size > 1024 * 1024) throw new Error('Crop or resize the image to 1 MiB or less.');
  if (!['image/png','image/jpeg','image/gif','image/webp'].includes(file.type))
    throw new Error('Choose a PNG, JPEG, GIF, or WebP image.');
  if (!globalThis.crypto?.subtle) throw new Error('Image attachments require HTTPS or localhost.');
  const bytes = new Uint8Array(await file.arrayBuffer());
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  const hash = 'sha256:' + Array.from(digest, b => b.toString(16).padStart(2,'0')).join('');
  let binary = '';
  for (let start = 0; start < bytes.length; start += 8192)
    binary += String.fromCharCode(...bytes.subarray(start,start + 8192));
  return {hash, media_type:file.type, data:btoa(binary)};
}

const counted = (n, noun) => n.toLocaleString() + ' ' + noun + (n === 1 ? '' : 's');

export function durationText(seconds) {
  const time = [];
  for (const [unit, size] of [['d',86400],['h',3600],['m',60],['s',1]]) {
    const value = Math.floor(seconds / size);
    if (value) time.push(value+unit);
    seconds %= size;
  }
  return time.join(' ') || '0s';
}

export function titleUsage(receipt) {
  if (!receipt) return '';
  const tokens = receipt.tokens == null ? '' : counted(receipt.tokens, 'token') + ' · ';
  return 'Auto-title (separate) · ' + tokens + usagePrice({calls:1, cost:receipt.cost});
}

export function usagePrice(usage) {
  if (!usage.calls) return 'No model calls';
  const {usd, settled_calls, estimated_usd, estimated_calls, pending_calls} = usage.cost;
  if (settled_calls && !estimated_calls && !pending_calls) return formatUsd(usd);
  const charges = [];
  if (settled_calls) charges.push(formatUsd(usd) + ' settled');
  if (estimated_calls) charges.push(formatUsd(estimated_usd) + ' estimated');
  if (pending_calls) charges.push(counted(pending_calls, 'charge') + ' pending');
  return charges.join(' · ') || 'Charges unavailable';
}

// Keep precision and the full billing breakdown in the usage popover.
function compactPrice(usage) {
  if (!usage.calls) return '$0.00';
  const cost = usage.cost;
  if (!cost.settled_calls && !cost.estimated_calls) return cost.pending_calls ? 'Pending' : 'Unknown';
  const amount = Number(cost.usd || 0) + Number(cost.estimated_usd || 0);
  const text = amount > 0 && amount < .0001 ? '<$0.0001' : formatUsd(amount.toFixed(4));
  return (cost.estimated_calls ? '≈' : '') + text + (cost.pending_calls ? ' + …' : '');
}

export function taskUsage(snapshot, selected) {
  if (!snapshot) return null;
  const wholeTask = selected === snapshot.root_session_id;
  const usage = wholeTask ? snapshot.total : snapshot.sessions.find(row => row.session_id === selected)?.usage;
  if (!usage) return null;
  const shortTokens = usage.calls && usage.calls === usage.calls_without_usage ? '—'
    : usage.tokens.toLocaleString(undefined,{notation:'compact',maximumFractionDigits:1}) + (usage.calls_without_usage ? '+' : '');
  return {...sessionUsage(usage), shortTokens, compactPrice:compactPrice(usage),
    subagents:wholeTask ? counted(snapshot.sessions.length - 1,'subagent') : null};
}

export function sessionUsage(usage) {
  const tokenText = usage.calls_without_usage
    ? (usage.calls === usage.calls_without_usage ? 'Tokens unreported' : usage.tokens.toLocaleString() + '+ tokens')
    : counted(usage.tokens, 'token');
  return {
    tokens:tokenText, price:usagePrice(usage), time:durationText(Math.round(usage.turn_duration_ms / 1000)),
    tools:counted(usage.tool_calls, 'tool call'), models:counted(usage.models.length, 'model'),
    modelNames:usage.models.join(', ') || 'No recorded models',
    calls:counted(usage.calls,'model call'), toolCount:usage.tool_calls,
  };
}

export function promptSize(row) {
  if (!row?.usage?.calls) return '';
  const n = row.last_prompt_tokens;
  return n == null ? 'Last prompt size unavailable' : 'Last prompt · ' + counted(n,'token');
}

export function limitNotice(snapshot, selected) {
  for (const row of budgetScopes(snapshot,selected)) {
    const inherited = row.session_id !== selected;
    const kind = row.reached_limits?.find(k => !inherited || k === 'spend' || k === 'time');
    if (!kind) continue;
    const label = {tokens:'Token',turns:'Turn',spend:'Spend',time:'Time'}[kind];
    if (label) return inherited ? 'Inherited ' + label.toLowerCase() + ' limit reached' : label + ' limit reached';
  }
  return '';
}

export function budgetValues(cost, seconds, previous = {}, {tokens, turns} = {}) {
  const budget = {...previous};
  delete budget.max_cost_usd;
  delete budget.max_wall_clock_seconds;
  if (cost !== '') {
    const value = Number(cost);
    if (!Number.isFinite(value) || value < 0) throw new Error('Enter a nonnegative USD amount.');
    budget.max_cost_usd = value;
  }
  if (seconds !== '') {
    const value = Number(seconds);
    if (!Number.isSafeInteger(value) || value < 0) throw new Error('Enter a nonnegative whole number of seconds.');
    budget.max_wall_clock_seconds = value;
  }
  for (const [field, text] of Object.entries({tokens,turns})) {
    if (text === undefined) continue;
    const key = 'max_' + field;
    if (text === '') { delete budget[key]; continue; }
    const value = Number(text);
    if (!Number.isSafeInteger(value) || value < 0 || (field === 'turns' && value > 4294967295))
      throw new Error('Enter a nonnegative whole number of ' + field + ' within the supported range.');
    budget[key] = value;
  }
  return budget;
}

export function budgetScopes(snapshot, selected, inheritedOnly = false) {
  const rows = new Map(snapshot?.sessions.map(row => [row.session_id, row]));
  const scopes = [];
  let row = rows.get(selected);
  while (row) {
    const budget = row.budget;
    const local = !inheritedOnly && row.session_id === selected && (budget?.max_tokens != null || budget?.max_turns != null);
    if (local || budget?.max_cost_usd != null || budget?.max_wall_clock_seconds != null) scopes.push(row);
    rows.delete(row.session_id);
    row = rows.get(row.parent_session_id);
  }
  return scopes;
}
