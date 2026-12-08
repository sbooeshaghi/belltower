const key = 'opensci.desktop.pairing';
const status = document.getElementById('context');
const button = document.getElementById('action');
const code = document.getElementById('code');
async function setup() {
  const fields = new URLSearchParams(location.hash.slice(1) || sessionStorage.getItem(key));
  const pin = fields.get('pin'), challenge = fields.get('challenge');
  if (![pin, challenge].every(value => /^[a-f0-9]{64}$/.test(value || ''))) {
    status.textContent = 'Choose Host on this computer in the Belltower app to start.'; return;
  }
  sessionStorage.setItem(key, new URLSearchParams({pin, challenge}).toString());
  history.replaceState(null, '', location.pathname);
  code.textContent = challenge.slice(0, 8).toUpperCase();
  const response = await fetch('/connect/desktop/account', {cache:'no-store'});
  button.hidden = false;
  if (response.status === 401) {
    status.textContent = 'Match this code with the one in your Belltower app, then sign in.';
    button.textContent = 'Sign in with ORCID';
    button.onclick = () => location.assign('/connect/login/desktop'); return;
  }
  if (!response.ok) throw Error();
  const {name, subject} = await response.json();
  status.textContent = `If this code matches your app, approve this computer to host as ${name} (${subject}).`;
  button.textContent = 'Approve this computer';
  button.onclick = async () => {
    button.disabled = true;
    try {
      const result = await fetch('/connect/desktop/approve', {method:'POST', body:new URLSearchParams({pin, challenge}), redirect:'error'});
      if (!result.ok) throw Error();
      sessionStorage.removeItem(key); button.hidden = true; code.hidden = true;
      status.textContent = 'Approved. Your workspace will open in Belltower.';
    } catch { button.disabled = false; status.textContent = 'Approval failed. Try again from the app.'; }
  };
}
setup().catch(() => { status.textContent = 'Could not reach OpenSci. Open host setup again from the app.'; });
