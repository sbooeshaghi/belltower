import {bindBrowserLogout, sameBrowserSession} from './home.mjs';
import {configureWorkspaceTransport} from './assets/live.mjs';
import {chatReturnPath, openInvitation, prepareWorkspaceLink} from './invitation.mjs';

const pin = location.pathname.split('/')[2];
const page = document.getElementById('loading');
const peerPath = '/connect/hosts/' + pin;
const inviteKey = 'opensci.invite.' + pin;
const returnKey = 'opensci.return.' + pin;
const shareKey = 'opensci.share.' + pin;

function hostsLink() {
  if (/BelltowerDesktop\/2\b/.test(navigator.userAgent)) return; // Native Hosts button.
  const link = document.createElement('a');
  link.href = '/connect/account';
  link.className = 'control';
  link.textContent = 'Hosts';
  page.append(' ',link);
}

function offer(text, label, action) {
  page.textContent = text + ' ';
  const button = document.createElement('button');
  button.className = 'control';
  button.textContent = label;
  button.addEventListener('click', () => { button.disabled = true; action().catch(failed); });
  page.append(button);
  return button;
}

function failed(error) {
  offer(error.message || 'Connection lost.', 'Reconnect', async () => location.reload());
  hostsLink();
}

function invalidInvitation() {
  sessionStorage.removeItem(inviteKey);
  page.textContent = 'This invitation has expired or was used. Ask for a new link.';
  hostsLink();
}

function chooseClient(desktopURL) {
  const entry = document.createElement('main');
  entry.className = 'hosting-entry';
  entry.innerHTML = `<a class="invitation-home" href="/">OpenSci</a><h1>Belltower invitation</h1>
    <p>Review before joining. No download needed.</p>
    <div class="invitation-actions">
      <button type="button" class="control primary">Continue in browser</button>
      <a class="control" data-open-app rel="noreferrer">Open in Belltower</a>
    </div>`;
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
function sessionRequest(request, connection) {
  let pending, focused, leaving = false, scheduled = false;
  const checking = document.createElement('p');
  checking.className = 'loading checking-account';
  checking.setAttribute('role','status');
  checking.textContent = 'Checking your OpenSci sign-in…';
  function conceal() {
    focused ??= document.activeElement;
    if (!checking.isConnected) {
      // Keep the account private even if the stylesheet fails.
      document.body.hidden = true;
      document.documentElement.append(checking);
    }
  }
  // The Mac replaces its private web data store on sign-out. Browser tabs
  // share cookies, so mask the old view if that login generation changed.
  function sameView() {
    if (/BelltowerDesktop\/2\b/.test(navigator.userAgent)) return true;
    return sameBrowserSession(connection);
  }
  async function check(foreground = false) {
    if (leaving || ((pending || scheduled) && !foreground)) return;
    // Another window may have changed the sign-in since the previous check began.
    const options = {cache:'no-store', redirect:'error', signal:AbortSignal.timeout(3000)};
    pending = options;
    let expired = false, verified = false;
    try {
      const peer = await fetch(peerPath, options);
      if (peer.status === 401) expired = true;
      else if ([200,404,503].includes(peer.status)) {
        const current = (await peer.json()).connection;
        verified = typeof current === 'string' && current.length > 0;
        expired = verified && current !== connection;
      }
    } catch { /* Keep the existing workspace during an outage. */ }
    if (pending !== options || leaving || scheduled) return;
    pending = null;
    if (expired) {
      leaving = true;
      conceal();
      location.reload();
    } else if (!verified && checking.isConnected && !sameView()) {
      checking.textContent = 'Couldn’t verify your OpenSci sign-in. ';
      const retry = document.createElement('button');
      retry.textContent = 'Reconnect';
      retry.onclick = () => location.reload();
      checking.append(retry);
    } else {
      document.body.hidden = false;
      checking.remove();
      focused?.focus({preventScroll:true});
      focused = null;
    }
  }
  function resume() {
    if (document.hidden || leaving || scheduled) return;
    // Coalesce visibilitychange and focus. Always check, but leave an
    // unchanged account's draft, focus and current selection undisturbed.
    if (!sameView()) conceal();
    scheduled = true;
    requestAnimationFrame(() => {
      scheduled = false;
      if (!document.hidden && !leaving) check(true);
    });
  }
  window.addEventListener('focus', resume);
  document.addEventListener('visibilitychange', resume);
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
  const lookup = fetch(peerPath, {cache:'no-store'}).catch(() => null);
  const transport = import('./transport.mjs');
  // Report a loading failure when we await the transport below. A signed-out
  // or offline visitor can still use the sign-in or recovery screen.
  transport.catch(() => {});
  const peer = await lookup;
  if (peer?.status === 401) {
    const signIn = async () => {
      sessionStorage.setItem(returnKey, chatReturnPath(location.search,location.hash));
      location.assign('/connect/login/' + pin);
    };
    if (entry === 'invitation' || entry === 'share' || sessionStorage.getItem(shareKey)) return signIn();
    offer('Sign in to connect to this host.', 'Sign in with ORCID', signIn);
    hostsLink();
    return;
  }
  if (!peer?.ok) {
    if (peer?.status === 404) throw new Error('This host is not enrolled. Open a current host link.');
    if (peer?.status === 503 && (await peer.json().catch(() => null))?.code === 'host_offline')
      throw new Error('This host is offline. Ask the host owner to reconnect it to OpenSci, then retry.');
    throw new Error('OpenSci could not look up the host. Retry the connection.');
  }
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
  page.textContent = 'Connecting securely to the host…';
  hostsLink();
  const {openWorkspaceSession} = await transport;
  const host = await peer.json();
  // Load the interface while negotiating the encrypted session. Leave the
  // chat dormant until authentication and any invitation review are complete.
  const [{request, account}, {openWorkspace}] = await Promise.all([
    openWorkspaceSession(pin, host), import('./assets/app.mjs')
  ]);
  const share = JSON.parse(sessionStorage.getItem(shareKey) || 'null');
  if (share) {
    const [token, space] = share;
    offer('Create a private invitation as '+account.name+'?', 'Create invite link', async () => {
      const result = await request('/routed/share', {method:'POST', headers:{'Content-Type':'application/json'},
        body:JSON.stringify({space, token})});
      if (!result.ok) {
        throw new Error(result.status === 403 ? 'Sign in with the OpenSci account that owns this Mac host.'
          : 'Reopen Share via OpenSci on the host Mac to create an invitation.');
      }
      const {url, task} = await result.json();
      sessionStorage.removeItem(shareKey);
      const input = document.createElement('input');
      input.readOnly = true; input.value = url; input.setAttribute('aria-label','Single-use invitation');
      const copy = document.createElement('button'); copy.className = 'control'; copy.textContent = 'Copy invitation';
      copy.onclick = async () => {
        try { await navigator.clipboard.writeText(url); copy.textContent = 'Copied'; }
        catch { input.focus(); input.select(); }
      };
      const back = document.createElement('a'); back.className = 'control'; back.textContent = task ? 'Back to chat' : 'Open chats';
      back.href = location.pathname + '?' + new URLSearchParams(task ? {space,task} : {space});
      page.replaceChildren(input, copy, back);
    });
    return;
  }
  async function open() {
    const directory = await directoryAccount;
    let messages;
    if (directory?.messaging && directory.connection === host.connection && directory.subject === (account.orcid || account.subject)) {
      const {accountDirectory} = await import('./inbox-directory.mjs');
      messages = accountDirectory(directory);
    }
    configureWorkspaceTransport(sessionRequest(request,host.connection), location.pathname, directory?.subject, messages);
    if (!/BelltowerDesktop\/2\b/.test(navigator.userAgent))
      bindBrowserLogout(document.getElementById('signout'));
    openWorkspace();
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
    offer:(accept, details) => {
      const {task, title, name, owner, host, messages_only} = details;
      const join = offer('', task ? 'Join as '+(account.name || account.subject) : 'Accept invitation', accept);
      join.classList.add('primary');
      const review = document.createElement('section');
      review.className = 'hosting-entry invitation-review';
      function line(tag,text) {
        const node = document.createElement(tag);
        node.textContent = text;
        review.append(node);
        return node;
      }
      line('strong',task ? 'Chat invitation' : 'Host invitation');
      line('h1', task ? title || 'New chat' : name);
      const where = host === owner ? owner : owner+' on '+host;
      line('div', 'Hosted by '+where);
      if (details.inviter) line('div','Invited by '+details.inviter);
      const scope = details.guest_agent ? 'Chat, browse and download files, or ask @agent to run tools.'
        : details.guest_files ? 'People only · Chat, browse and download files.'
        : details.people_only ? 'People only · Read and send messages' : 'Read and send messages in this chat.';
      line('p', task ? scope : messages_only ? 'Start conversations and join shared chats. No access to files or tools.'
        : 'Includes shared chats, new conversations, tools and all files in this folder.').className = 'invitation-scope';
      if (!task) line('div','Joining as '+(account.name || account.subject));
      const actions = line('div','');
      actions.className = 'invitation-actions';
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
          else {
            offer('Invitation saved in this tab.', 'Review invitation', async () => reviewPending());
            hostsLink();
          }
        } catch (error) { failed(error); }
      };
      actions.append(join,later);
      page.replaceChildren(review);
    },
    invalid() { sessionStorage.setItem(pendingKey,JSON.stringify(pending().filter(([token]) => token !== invite[0]))); invalidInvitation(); },
    async enter(space, task) {
      sessionStorage.removeItem(inviteKey);
      const others = pending().filter(([token]) => token !== invite[0]);
      sessionStorage.setItem(pendingKey,JSON.stringify(others));
      if (!others.length) delete window.workspaceInvitation;
      const url = new URL(location.pathname, location.origin);
      url.searchParams.set('space', space);
      if (task) url.searchParams.set('task', task);
      history.replaceState(null, '', url);
      await open();
    }
  });
}

start().catch(failed);
