export function workspaceLink(value, origin) {
  let url;
  try { url = new URL(value.trim()); } catch { return null; }
  if (url.origin !== origin || url.username || url.password ||
      !/^\/connect\/[a-f0-9]{64}\/workspace$/.test(url.pathname)) return null;
  return url.href;
}

// This public cookie identifies a browser view. Authorization comes from the router.
export function sameBrowserSession(connection) {
  if (!connection) return false;
  try { return document.cookie.split(/;\s*/).includes('__Host-opensci-view=' + connection); }
  catch { return false; }
}

// A navigation POST under no-referrer can omit its origin. Keep the router’s
// same-origin check and use the same authenticated fetch as other account actions.
export function bindBrowserLogout(form) {
  form.addEventListener('submit', async event => {
    event.preventDefault();
    const button = form.querySelector('button');
    button.disabled = true;
    try {
      const response = await fetch('/connect/logout',{method:'POST',redirect:'error'});
      if (!response.ok && response.status !== 401) throw Error();
      form.dispatchEvent(new Event('signedout'));
      location.replace('/connect/account');
    } catch {
      button.textContent = 'Sign out failed. Try again';
      button.disabled = false;
    }
  });
}

// Invitations stay in the URL fragment until the workspace host accepts them.
if (typeof document !== 'undefined' && document.getElementById('account-tools')) {
  const $ = id => document.getElementById(id);
  bindBrowserLogout($('logout'));
  const tools = $('account-tools');
  const showKeys = location.pathname === '/connect/keys';
  const showAccount = location.pathname === '/connect/account';
  let account, keyEditor, directoryRequest = 0, scheduled = false;
  if (showKeys) $('signin').href = '/connect/login/keys';
  tools.ontoggle = async () => {
    if (!tools.open || !account) {
      $('secret').value = '';
      keyEditor?.clearAccountKeys();
      return;
    }
    const opened = account;
    const current = () => tools.open && account === opened && sameBrowserSession(opened.connection);
    try {
      keyEditor ??= await import('./account-keys.mjs');
      if (current()) await keyEditor.showAccountKeys(opened.subject, current);
    } catch {
      if (current()) $('keys-error').textContent = 'Could not load the key editor. Reload to try again.';
    }
  };

  function conceal() {
    account = null;
    $('directory').hidden = $('logout').hidden = tools.hidden = true;
    tools.open = false;
    $('hosts').replaceChildren();
    $('name').textContent = $('secret').value = '';
    keyEditor?.clearAccountKeys();
  }

  function signedOut() {
    ++directoryRequest;
    conceal();
    $('loading').hidden = $('install').hidden = true;
    $('login').hidden = $('welcome').hidden = false;
    if (showKeys || showAccount) {
      const title = showKeys ? 'API keys and devices' : 'Your hosts';
      document.title = title+' · OpenSci';
      $('welcome').querySelector('h1').textContent = title;
      $('welcome').querySelector('.intro').textContent = showKeys
        ? 'Sign in to manage your saved keys and devices.' : 'Sign in to open a connected computer.';

      $('welcome').querySelector('.actions').replaceChildren($('login'));
      $('signin').classList.add('primary');
      $('install').hidden = false;
    }
  }

  function showDirectory(next) {
    const {hosts = [], subject, name} = next;
    const changed = account?.connection !== next.connection;
    if (changed) {
      conceal();
      account = next;
    }
    $('login').hidden = $('welcome').hidden = true;
    $('name').textContent = name || subject;
    $('messages').hidden = !next.messaging;
    document.title = (showKeys ? 'API keys and devices' : 'Your hosts')+' · OpenSci';
    const list = $('hosts');
    list.replaceChildren();
    $('offline').hidden = true;
    for (const host of hosts.sort((a,b) => Number(b.online) - Number(a.online))) {
      if (!/^[a-f0-9]{64}$/.test(host.pin)) continue;
      const row = list.insertRow();
      row.className = host.online ? 'online' : 'offline';
      const item = document.createElement(host.online ? 'a' : 'span');
      item.textContent = host.name;
      if (host.online) item.href = '/connect/'+host.pin+'/workspace';
      else $('offline').hidden = false;
      row.insertCell().append(item);
      row.insertCell().textContent = host.online ? 'Online' : 'Offline';
    }
    $('host-table').hidden = !list.rows.length;
    $('empty-hosts').hidden = !!list.rows.length;
    $('directory').hidden = $('logout').hidden = tools.hidden = $('install').hidden = false;
    if (showKeys && changed) {
      $('directory').before(tools);
      tools.open = true;
    }
  }

  async function refreshAccount() {
    const current = ++directoryRequest;
    if (!account) $('loading').hidden = false;
    $('host-error').hidden = true;
    try {
      const response = await fetch('/connect/desktop/account',{
        cache:'no-store',redirect:'error',signal:AbortSignal.timeout(5000)
      });
      if (current !== directoryRequest) return;
      if (response.status === 401) return signedOut();
      if (!response.ok) throw Error();
      const next = await response.json();
      if (current !== directoryRequest) return;
      if (!sameBrowserSession(next.connection)) throw Error();
      showDirectory(next);
    } catch {
      if (current !== directoryRequest) return;
      if (!sameBrowserSession(account?.connection)) signedOut();
      $('host-error').hidden = false;
    } finally {
      if (current === directoryRequest) $('loading').hidden = true;
      $('shortcuts').hidden = false;
    }
  }

  function resume() {
    if (document.hidden) return;
    if (!sameBrowserSession(account?.connection)) conceal();
    if (scheduled) return;
    scheduled = true;
    requestAnimationFrame(() => {
      scheduled = false;
      if (!document.hidden) void refreshAccount();
    });
  }
  $('logout').addEventListener('signedout', signedOut);
  window.addEventListener('focus', resume);
  document.addEventListener('visibilitychange', resume);
  window.addEventListener('pagehide', event => {
    if (event.persisted) {
      ++directoryRequest;
      conceal();
    }
  });
  window.addEventListener('pageshow', event => { if (event.persisted) resume(); });
  void refreshAccount().then(() => { if (location.hash === '#join') $('join').open = true; });
  const input = $('link');
  const error = $('error');
  $('join').ontoggle = () => {
    if ($('join').open) input.focus();
    else { input.value = ''; error.hidden = true; }
  };
  $('join').querySelector('form').addEventListener('submit', event => {
    event.preventDefault();
    const target = workspaceLink(input.value, location.origin);
    if (target) return location.assign(target);
    error.hidden = false;
    input.focus();
  });
  input.addEventListener('input', () => { error.hidden = true; });
}
