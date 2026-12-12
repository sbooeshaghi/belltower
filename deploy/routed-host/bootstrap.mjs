import {configureWorkspaceTransport} from './assets/live.mjs';
import {chatReturnPath, openInvitation, prepareWorkspaceLink} from './invitation.mjs';

const pin = location.pathname.split('/')[2];
const page = document.getElementById('loading');
const peerPath = '/connect/hosts/' + pin;
const accountPath = '/connect/desktop/account';
const inviteKey = 'opensci.invite.' + pin;
const returnKey = 'opensci.return.' + pin;
const shareKey = 'opensci.share.' + pin;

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
      <a class="control" data-open-app rel="noreferrer">Open in Belltower</a>
      <button type="button" class="control">Continue in browser</button>
    </div>
    <p><a href="https://opensci.chat/download/" target="_blank" rel="noopener noreferrer">Download Belltower for Mac</a></p>`;
  entry.querySelector('[data-open-app]').href = desktopURL;
  page.hidden = true;
  page.before(entry);
  // The app opens its own copy. Keep this choice available if the app isn't installed.
  return new Promise(resolve => entry.querySelector('button').addEventListener('click', () => {
    entry.remove();
    page.hidden = false;
    resolve();
  }, {once:true}));
}

// A closed wire alone cannot distinguish an expired router login from an outage.
// Re-enter through this tab's URL only on a confirmed change. Never replay the request.
function sessionRequest(request, connection, routerSubject) {
  let pending, focused, leaving = false;
  function conceal() {
    focused ??= document.activeElement;
    document.documentElement.hidden = true;
  }
  async function changed(response, key, previous) {
    if (!response.ok) return response.status === 401;
    const current = (await response.json())[key];
    return typeof current === 'string' && current.length > 0 && current !== previous;
  }
  async function check() {
    if (pending || leaving) return;
    const options = {cache:'no-store', redirect:'error', signal:AbortSignal.timeout(3000)};
    pending = options;
    let expired = false;
    try {
      const peer = await fetch(peerPath, options);
      // An offline host has no peer record. Compare router identities, never a host alias.
      expired = peer.status === 503 && routerSubject
        ? await changed(await fetch(accountPath, options), 'subject', routerSubject)
        : await changed(peer, 'connection', connection);
    } catch { /* Keep the existing workspace during an outage. */ }
    if (pending !== options || leaving) return;
    pending = null;
    document.documentElement.hidden = expired;
    if (expired) {
      leaving = true;
      location.reload();
    } else {
      focused?.focus({preventScroll:true});
      focused = null;
    }
  }
  function resume() {
    // A check started before the tab was parked cannot vouch for the current login.
    pending = null;
    conceal();
    check();
  }
  window.addEventListener('focus', () => { if (!pending && !document.hidden) resume(); });
  document.addEventListener('visibilitychange', () => { if (!document.hidden) resume(); });
  window.addEventListener('pagehide', event => {
    leaving = true;
    if (event.persisted) conceal();
  });
  window.addEventListener('pageshow', event => {
    if (event.persisted) { leaving = false; resume(); }
  });
  return async (path, options) => {
    try { return await request(path,options); }
    catch (error) {
      if (!options?.signal?.aborted) check();
      throw error;
    }
  };
}

async function start() {
  const entry = await prepareWorkspaceLink(window, {inviteKey, returnKey, shareKey}, chooseClient);
  if (entry === 'invalid') return invalidInvitation();
  const peer = await fetch(peerPath, {cache:'no-store'}).catch(() => null);
  if (peer?.status === 401) {
    const signIn = async () => {
      sessionStorage.setItem(returnKey, chatReturnPath(location.search,location.hash));
      location.assign('/connect/login/' + pin);
    };
    if (entry === 'invitation' || entry === 'share' || sessionStorage.getItem(shareKey)) return signIn();
    offer('Sign in to open this workspace.', 'Sign in with ORCID', signIn);
    return;
  }
  if (!peer?.ok) {
    if (peer?.status === 404) throw new Error('This host is not enrolled. Open a current workspace link.');
    if (peer?.status === 503 && (await peer.json().catch(() => null))?.code === 'host_offline')
      throw new Error('This host is offline. Ask the host owner to reconnect it to OpenSci, then retry.');
    throw new Error('OpenSci could not look up the host. Retry the connection.');
  }
  // Only the router can identify whose cross-host navigation history to open.
  const directoryAccount = /BelltowerDesktop\/2\b/.test(navigator.userAgent) ? null :
    fetch(accountPath,{cache:'no-store',redirect:'error',signal:AbortSignal.timeout(3000)})
      .then(response => response.ok ? response.json() : null).catch(() => null);
  const saved = sessionStorage.getItem(returnKey);
  sessionStorage.removeItem(returnKey);
  if (saved && !location.search) {
    const split = saved.indexOf('#');
    const dest = chatReturnPath(split < 0 ? saved : saved.slice(0,split),split < 0 ? '' : saved.slice(split));
    history.replaceState(null,'',location.pathname+dest);
  }
  page.textContent = 'Connecting securely to the workspace…';
  const {openWorkspaceSession} = await import('./transport.mjs');
  const host = await peer.json();
  const {request, account} = await openWorkspaceSession(pin, host);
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
    const subject = (await directoryAccount)?.subject;
    configureWorkspaceTransport(sessionRequest(request,host.connection,subject), location.pathname, subject);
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
