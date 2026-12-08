export function workspaceLink(value, origin) {
  let url;
  try { url = new URL(value.trim()); } catch { return null; }
  if (url.origin !== origin || url.username || url.password ||
      !/^\/connect\/[a-f0-9]{64}\/workspace$/.test(url.pathname)) return null;
  return url.href;
}

// Invitations stay in the URL fragment until the workspace host accepts them.
if (typeof document !== 'undefined') {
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
