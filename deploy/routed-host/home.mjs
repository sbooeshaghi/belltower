export function workspaceLink(value, origin) {
  let url;
  try { url = new URL(value.trim()); } catch { return null; }
  if (url.origin !== origin || url.username || url.password ||
      !/^\/connect\/[a-f0-9]{64}\/workspace$/.test(url.pathname)) return null;
  return url.href;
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
  window.addEventListener('pageshow', event => { if (event.persisted) location.reload(); });
  const tools = $('account-tools');
  const showKeys = location.pathname === '/connect/keys';
  const showAccount = location.pathname === '/connect/account';
  if (showKeys) $('signin').href = '/connect/login/keys';
  tools.ontoggle = () => {
    if (!tools.open) {
      $('secret').value = '';
      $('settings').hidden = $('devices').hidden = true;
      return;
    }
    import('./account-keys.mjs').then(keys => keys.showAccountKeys(tools.dataset.subject)).catch(() => {
      $('keys-error').textContent = 'Could not load the key editor. Reload to try again.';
    });
  };

  function signedOut() {
    $('directory').hidden = $('logout').hidden = tools.hidden = $('install').hidden = true;
    $('hosts').replaceChildren();
    $('name').textContent = $('secret').value = '';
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
  $('logout').addEventListener('signedout', signedOut);
  $('loading').hidden = false;
  fetch('/connect/desktop/account',{cache:'no-store',redirect:'error',signal:AbortSignal.timeout(5000)}).then(async response => {
    if (response.status === 401) return signedOut();
    if (!response.ok) throw Error();
    const {hosts = [], subject, name} = await response.json();
    tools.dataset.subject = subject;
    $('name').textContent = name || subject;
    document.title = (showKeys ? 'API keys and devices' : 'Your hosts')+' · OpenSci';
    const list = $('hosts');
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
    if (showKeys) {
      $('directory').before(tools);
      tools.open = true;
    }
  }).catch(() => {
    signedOut();
    $('host-error').hidden = false;
  }).finally(() => {
    $('loading').hidden = true;
    $('shortcuts').hidden = false;
    if (location.hash === '#join') $('join').open = true;
  });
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
