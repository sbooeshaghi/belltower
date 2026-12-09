import {configureWorkspaceTransport} from './assets/live.mjs';
import {chatReturnPath, openInvitation, prepareWorkspaceLink} from './invitation.mjs';

const pin = location.pathname.split('/')[2];
const page = document.getElementById('loading');
const inviteKey = 'opensci.invite.' + pin;
const returnKey = 'opensci.return.' + pin;
const shareKey = 'opensci.share.' + pin;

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

function invalidInvitation() {
  sessionStorage.removeItem(inviteKey);
  page.textContent = 'This invitation has expired or was used. Ask for a new link.';
}

function chooseClient(desktopURL) {
  const entry = document.createElement('main');
  entry.className = 'hosting-entry';
  entry.innerHTML = `<strong>Belltower</strong><h1>Workspace invitation</h1>
    <div class="invitation-actions">
      <a class="control" rel="noreferrer">Open in Belltower</a>
      <button type="button" class="control">Continue in browser</button>
    </div>`;
  entry.querySelector('a').href = desktopURL;
  page.hidden = true;
  page.before(entry);
  // The app opens its own copy. Keep this choice available if the app isn't installed.
  return new Promise(resolve => entry.querySelector('button').addEventListener('click', () => {
    entry.remove();
    page.hidden = false;
    resolve();
  }, {once:true}));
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
  const entry = await prepareWorkspaceLink(window, {inviteKey, returnKey, shareKey}, chooseClient);
  if (entry === 'invalid') return invalidInvitation();
  const peer = await fetch('/connect/hosts/' + pin, {cache:'no-store'});
  if (peer.status === 401) {
    const signIn = async () => {
      sessionStorage.setItem(returnKey, chatReturnPath(location.search,location.hash));
      location.assign('/connect/login/' + pin);
    };
    if (entry === 'invitation' || entry === 'share' || sessionStorage.getItem(shareKey)) return signIn();
    offer('Sign in to open this workspace.', 'Sign in with ORCID', signIn);
    return;
  }
  if (!peer.ok) throw new Error('The workspace host is offline.');
  // Only the router can identify whose cross-host navigation history to open.
  const directoryAccount = /BelltowerDesktop\/2\b/.test(navigator.userAgent) ? null :
    fetch('/connect/desktop/account',{cache:'no-store',redirect:'error',signal:AbortSignal.timeout(3000)})
      .then(response => response.ok ? response.json() : null).catch(() => null);
  const saved = sessionStorage.getItem(returnKey);
  sessionStorage.removeItem(returnKey);
  if (saved && !location.search) {
    const split = saved.indexOf('#');
    const dest = chatReturnPath(split < 0 ? saved : saved.slice(0,split),split < 0 ? '' : saved.slice(split));
    history.replaceState(null,'',location.pathname+dest);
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
  const share = JSON.parse(sessionStorage.getItem(shareKey) || 'null');
  if (share) {
    const [token, space] = share;
    offer('Share this workspace as '+account.name+'?', 'Create invite link', async () => {
      const result = await request('/routed/share', {method:'POST', headers:{'Content-Type':'application/json'},
        body:JSON.stringify({space, token})});
      if (!result.ok) {
        throw new Error(result.status === 403 ? 'Sign in with the OpenSci account that owns this Mac host.'
          : 'Reopen Share via OpenSci on the host Mac to create an invitation.');
      }
      const {url} = await result.json();
      sessionStorage.removeItem(shareKey);
      const input = document.createElement('input');
      input.readOnly = true; input.value = url; input.setAttribute('aria-label','Single-use invitation');
      const copy = document.createElement('button'); copy.className = 'control'; copy.textContent = 'Copy invitation';
      copy.onclick = async () => {
        try { await navigator.clipboard.writeText(url); copy.textContent = 'Copied'; }
        catch { input.focus(); input.select(); }
      };
      const back = document.createElement('a'); back.className = 'control'; back.textContent = 'Open workspace';
      back.href = location.pathname + '?space=' + encodeURIComponent(space);
      page.replaceChildren(input, copy, back);
    });
    return;
  }
  async function open() {
    configureWorkspaceTransport(request, location.pathname, (await directoryAccount)?.subject);
    await import('./assets/app.mjs');
  }
  // Only this signed-in account can resume a deferred invitation on this host in this tab.
  const pendingKey = 'opensci.pending.'+pin+'.'+encodeURIComponent(account.subject);
  const pending = () => JSON.parse(sessionStorage.getItem(pendingKey) || '[]');
  function reviewPending() {
    const item = pending()[0];
    if (!item) return;
    sessionStorage.setItem(inviteKey,JSON.stringify(item));
    location.assign(location.pathname);
  }
  if (pending().length) window.workspaceInvitation = {review:reviewPending};
  const invite = JSON.parse(sessionStorage.getItem(inviteKey) || 'null');
  if (!invite) { await open(); return; }
  await openInvitation(request, invite, {
    offer:accept => {
      offer('Workspace invitation', 'Join workspace', accept);
      const later = document.createElement('button'); later.type = 'button'; later.className = 'text-button'; later.textContent = 'Later';
      later.onclick = async () => {
        later.disabled = true;
        try {
          const items = pending().filter(([token]) => token !== invite[0]);
          sessionStorage.setItem(pendingKey,JSON.stringify([invite,...items].slice(0,20)));
          sessionStorage.removeItem(inviteKey);
          window.workspaceInvitation = {review:reviewPending};
          const response = await request('/api/workspace'); await response.body?.cancel();
          if (response.ok) { page.textContent = 'Opening chats…'; await open(); }
          else offer('Invitation saved in this tab.', 'Review invitation', async () => reviewPending());
        } catch (error) { failed(error); }
      };
      page.append(' ',later);
    },
    invalid() { sessionStorage.setItem(pendingKey,JSON.stringify(pending().filter(([token]) => token !== invite[0]))); invalidInvitation(); },
    async enter(space) {
      sessionStorage.removeItem(inviteKey);
      const others = pending().filter(([token]) => token !== invite[0]);
      sessionStorage.setItem(pendingKey,JSON.stringify(others));
      if (!others.length) delete window.workspaceInvitation;
      const url = new URL(location.pathname, location.origin);
      url.searchParams.set('space', space);
      history.replaceState(null, '', url);
      await open();
    }
  });
}

start().catch(failed);
