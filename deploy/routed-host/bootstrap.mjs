import {configureWorkspaceTransport} from './assets/live.mjs';

const pin = location.pathname.split('/')[2];
const page = document.getElementById('loading');
const inviteKey = 'opensci.invite.' + pin;
const returnKey = 'opensci.return.' + pin;
const original = new URLSearchParams(location.hash.slice(1));
if (original.has('invite')) {
  sessionStorage.setItem(inviteKey, JSON.stringify([original.get('invite'), original.get('space')]));
  history.replaceState(null, '', location.pathname + location.search);
}

function base64url(bytes) {
  return btoa(String.fromCharCode(...bytes)).replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '');
}

function offer(text, label, action) {
  page.textContent = text + ' ';
  const button = document.createElement('button');
  button.className = 'control';
  button.textContent = label;
  button.addEventListener('click', () => { button.disabled = true; action().catch(failed); });
  page.append(button);
}

function failed(error) {
  offer(error.message || 'Connection lost.', 'Reconnect', async () => location.reload());
}

function browserFetch(send) {
  return async (path, options = {}) => {
    const body = options.body instanceof Blob ? new Uint8Array(await options.body.arrayBuffer())
      : new TextEncoder().encode(options.body ?? '');
    const signal = options.signal ?? new AbortController().signal;
    const result = await send(options.method || 'GET', path,
      JSON.stringify(Object.fromEntries(new Headers(options.headers))), body, signal);
    const init = {status:result.status, headers:result.headers};
    if ([204, 205, 304].includes(result.status)) { result.close(); return new Response(null, init); }
    let closed = false;
    function finish() { if (!closed) { closed = true; result.close(); } }
    const stream = new ReadableStream({
      async pull(controller) {
        const data = await result.read();
        if (closed) return;
        if (data === null) { closed = true; controller.close(); }
        else controller.enqueue(data);
      },
      cancel:finish
    });
    return new Response(stream, init);
  };
}

async function start() {
  const peer = await fetch('/connect/hosts/' + pin, {cache:'no-store'});
  if (peer.status === 401) {
    offer('Sign in to open this workspace.', 'Sign in with ORCID',
      async () => {
        sessionStorage.setItem(returnKey, location.search);
        location.assign('/connect/login/' + pin);
      });
    return;
  }
  if (!peer.ok) throw new Error('The workspace host is offline.');
  const saved = sessionStorage.getItem(returnKey);
  sessionStorage.removeItem(returnKey);
  if (saved && !location.search) {
    const params = new URLSearchParams(saved), url = new URL(location.href);
    for (const name of ['task','space']) {
      const id = params.get(name);
      if (/^[a-f0-9-]{36}$/.test(id || '')) url.searchParams.set(name, id);
    }
    history.replaceState(null, '', url);
  }
  page.textContent = 'Connecting securely to the workspace…';
  await import('./wasm_exec.js');
  const go = new Go();
  const {instance} = await WebAssembly.instantiateStreaming(fetch('/connect/client.wasm'), go.importObject);
  void go.run(instance).catch(failed);
  const wire = new URL('/connect/wire/' + pin, location.origin);
  wire.protocol = 'wss:';
  const send = openWorkspaceTLS(wire.href, pin, (await peer.json()).certificate);
  if (typeof send !== 'function') throw new Error(send);
  const request = browserFetch(send);
  const verifier = base64url(crypto.getRandomValues(new Uint8Array(32)));
  const challenge = base64url(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier))));
  const grant = await fetch('/connect/grant/' + pin, {method:'POST', body:new URLSearchParams({challenge}), redirect:'error'});
  if (!grant.ok) throw new Error('Your sign-in expired.');
  const {code} = await grant.json();
  const session = await request('/routed/session', {method:'POST', headers:{'Content-Type':'application/json'},
    body:JSON.stringify({code, verifier})});
  if (!session.ok) throw new Error('The workspace host could not verify this sign-in.');
  const account = await session.json();
  async function open() {
    configureWorkspaceTransport(request, location.pathname);
    await import('./assets/app.mjs');
  }
  const invite = JSON.parse(sessionStorage.getItem(inviteKey) || 'null');
  if (!invite) { await open(); return; }
  const [token, space] = invite;
  if (!/^[a-zA-Z0-9_-]{43}$/.test(token) || !/^[a-f0-9-]{36}$/.test(space)) throw new Error('Invalid invitation.');
  const existing = await request('/api/workspace?space=' + space);
  await existing.body?.cancel();
  async function enter() {
    sessionStorage.removeItem(inviteKey);
    const url = new URL(location.href); url.searchParams.set('space', space);
    history.replaceState(null, '', url);
    await open();
  }
  if (existing.ok) { await enter(); return; }
  offer('Join this workspace as ' + account.name + '.', 'Accept invitation', async () => {
    const response = await request('/join/' + token, {method:'POST'});
    await response.body?.cancel();
    if (response.status !== 303) throw new Error('This invitation expired or was already used.');
    await enter();
  });
}

start().catch(failed);
