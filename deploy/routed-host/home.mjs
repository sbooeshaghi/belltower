export function workspaceLink(value, origin) {
  let url;
  try { url = new URL(value.trim()); } catch { return null; }
  if (url.origin !== origin || url.username || url.password ||
      !/^\/connect\/[a-f0-9]{64}\/workspace$/.test(url.pathname)) return null;
  return url.href;
}

// Invitations stay in the URL fragment until the workspace host accepts them.
if (typeof document !== 'undefined') {
  fetch('/connect/desktop/account',{cache:'no-store',redirect:'error'}).then(async response => {
    if (!response.ok) return;
    const {hosts = []} = await response.json();
    document.getElementById('account').hidden = true;
    for (const host of hosts) {
      if (!/^[a-f0-9]{64}$/.test(host.pin)) continue;
      const row = document.createElement('p');
      const item = document.createElement(host.online ? 'a' : 'span');
      item.textContent = host.name + (host.online ? '' : ' · Offline');
      if (host.online) item.href = '/connect/'+host.pin+'/workspace';
      row.append(item); document.getElementById('hosts').append(row);
    }
    if (!hosts.length) document.getElementById('hosts').textContent = 'Your connected hosts will appear here.';
  }).catch(() => {});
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
