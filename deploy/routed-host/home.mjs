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
  bindBrowserLogout(document.getElementById('logout'));
  window.addEventListener('pageshow', event => { if (event.persisted) location.reload(); });
  const tools = document.getElementById('account-tools');
  const showKeys = location.pathname === '/connect/keys';
  if (showKeys) document.getElementById('signin').href = '/connect/login/keys';
  tools.ontoggle = () => {
    if (!tools.open) {
      document.getElementById('secret').value = '';
      document.getElementById('settings').hidden = document.getElementById('devices').hidden = true;
      return;
    }
    import('./account-keys.mjs').then(keys => keys.showAccountKeys(tools.dataset.subject)).catch(() => {
      document.getElementById('keys-error').textContent = 'Could not load the key editor. Reload to try again.';
    });
  };
  fetch('/connect/desktop/account',{cache:'no-store',redirect:'error'}).then(async response => {
    if (response.status === 401) { document.getElementById('login').hidden = false; return; }
    if (!response.ok) throw Error();
    const {hosts = [], subject} = await response.json();
    tools.dataset.subject = subject;
    document.getElementById('logout').hidden = tools.hidden = false;
    tools.open = showKeys;
    for (const host of hosts) {
      if (!/^[a-f0-9]{64}$/.test(host.pin)) continue;
      const row = document.getElementById('hosts').insertRow();
      const item = document.createElement(host.online ? 'a' : 'span');
      item.textContent = host.name;
      if (host.online) item.href = '/connect/'+host.pin+'/workspace';
      row.insertCell().append(item);
      row.insertCell().textContent = host.online ? 'Online' : 'Offline';
    }
    const empty = !document.getElementById('hosts').rows.length;
    document.getElementById('host-table').hidden = empty;
    document.getElementById('empty-hosts').hidden = !empty;
  }).catch(() => { document.getElementById('host-error').hidden = false; });
  const input = document.querySelector('#link');
  const error = document.querySelector('#error');
  document.querySelector('#join').addEventListener('submit', event => {
    event.preventDefault();
    const target = workspaceLink(input.value, location.origin);
    if (target) return location.assign(target);
    error.hidden = false;
    input.focus();
  });
  input.addEventListener('input', () => { error.hidden = true; });
}
