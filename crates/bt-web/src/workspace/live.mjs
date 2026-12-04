// The browser speaks the native authenticated HTTP protocol to its own server.
export function liveClient(token, expired, prefix = '') {
  async function request(path, {body, headers, signal} = {}) {
    const response = await fetch(prefix + path, {
      method: body === undefined ? 'GET' : 'POST',
      headers: {
        ...(token ? {Authorization:`Bearer ${token}`} : {'X-Belltower-Workspace':'1'}),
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
      const detail = contentType.includes('json') ? (await response.json().catch(() => ({}))).message
        : contentType.startsWith('text/plain') ? (await response.text()).slice(0, 400) : '';
      throw Object.assign(new Error(detail || `Server returned ${response.status}.`), {status:response.status});
    }
    return response;
  }

  const catalogs = new Map();
  function catalog(connection) {
    const entry = catalogs.get(connection) || {};
    catalogs.set(connection, entry);
    if (!entry.pending && (!entry.value || Date.now() - entry.updated >= 300_000)) {
      entry.pending = request('/models/connections/' + encodeURIComponent(connection))
        .then(response => response.json()).then(value => {
          if (value.connections?.[0]?.probe_ready || !entry.value) {
            entry.value = value; entry.updated = Date.now();
          }
          return entry.value;
        }).finally(() => { entry.pending = null; });
      if (entry.value) entry.pending.catch(() => {});
    }
    return entry.value ?? entry.pending;
  }

  return {
    catalog,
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
      while (!signal.aborted) {
        let reader;
        try {
          const response = await request(`/sessions/${id}/events/stream`, {
            headers:cursor == null ? {} : {'Last-Event-ID':String(cursor)},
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
              if (cursor != null && event.seq_id <= cursor) continue;
              receive(event);
              cursor = event.seq_id;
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

export function agentActivity(previous, event) {
  const p = event.payload;
  if (p.TurnFinished || p.SessionError) return '';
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
export function rateRange(routes, field) {
  const known = routes.map(row => fixedRate(row[field])).filter(value => value !== null);
  if (!known.length) return '—';
  const lo = Math.min(...known), hi = Math.max(...known);
  return modelRate(String(lo)) + (lo === hi ? '' : '–' + modelRate(String(hi)));
}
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

export function modelFeatures(details) {
  return details ? [modelModality(details), details.reasoning && 'Reasoning'].filter(Boolean).join(' · ') : '';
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
