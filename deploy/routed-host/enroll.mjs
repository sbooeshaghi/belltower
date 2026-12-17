const key = 'opensci.desktop.pairing';
const status = document.getElementById('context');
const button = document.getElementById('action');
const code = document.getElementById('code');
async function setup() {
  const fields = new URLSearchParams(location.hash.slice(1) || sessionStorage.getItem(key));
  const pin = fields.get('pin'), challenge = fields.get('challenge');
  if (![pin, challenge].every(value => /^[a-f0-9]{64}$/.test(value || ''))) {
    status.textContent = 'Start sharing in Belltower or run belltower host on your server.'; return;
  }
  const headless = fields.get('client') === 'headless';
  const codeSource = headless ? 'the server terminal' : 'your Belltower app';
  if (headless) document.getElementById('title').textContent = 'Connect your server';
  const intent = new URLSearchParams({pin, challenge});
  if (headless) intent.set('client', 'headless');
  if (headless && !location.hash && fields.get('approved') === '1') intent.set('approved', '1');
  sessionStorage.setItem(key, intent.toString());
  history.replaceState(null, '', location.pathname);
  code.textContent = challenge.slice(0, 8).toUpperCase();
  const identity = document.getElementById('identity');
  identity.hidden = button.hidden = true;
  code.hidden = false;
  const response = await fetch('/connect/desktop/account', {cache:'no-store'});
  if (response.status === 401) {
    button.hidden = button.disabled = false;
    status.textContent = `Match this code with the one in ${codeSource}, then sign in.`;
    button.textContent = 'Sign in with ORCID';
    button.onclick = () => location.assign('/connect/login/desktop'); return;
  }
  if (!response.ok) throw Error();
  const openHost = async () => {
    code.hidden = true; button.hidden = true;
    status.textContent = 'Waiting for your server to connect…';
    for (let attempt = 0; attempt < 30; attempt++) {
      const peer = await fetch('/connect/hosts/' + pin, {cache:'no-store'}).catch(() => null);
      if (peer?.ok) {
        const path = '/connect/' + pin + '/workspace';
        document.getElementById('desktop').href = 'belltower://' + location.host + path;
        document.getElementById('browser').href = path;
        document.getElementById('clients').hidden = false;
        status.textContent = 'Your host is ready.';
        sessionStorage.removeItem(key); return;
      }
      // Approval precedes the server's signed claim (404) and relay connection (503).
      if (peer && peer.status !== 404 && peer.status !== 503) break;
      await new Promise(resolve => setTimeout(resolve, 1000));
    }
    status.textContent = 'Check belltower host status on the server, then try again.';
    button.textContent = 'Check connection'; button.hidden = false; button.disabled = false;
    button.onclick = () => location.reload();
  };
  if (intent.has('approved')) return openHost();
  const {name, subject} = await response.json();
  identity.textContent = (name && name !== subject ? name : 'Signed in with ORCID')+' · '+subject;
  identity.hidden = false;
  status.textContent = `Only enable remote access if this code matches the one in ${codeSource}.`;
  button.hidden = button.disabled = false;
  button.textContent = headless ? 'Approve server' : 'Approve this computer';
  button.onclick = async () => {
    button.disabled = true;
    try {
      const result = await fetch('/connect/desktop/approve', {method:'POST', body:new URLSearchParams({pin, challenge, subject}), redirect:'error'});
      if ([401, 409].includes(result.status)) {
        status.textContent = 'Checking which account is signed in…';
        return await setup();
      }
      if (!result.ok) throw Error();
      if (headless) {
        intent.set('approved', '1');
        sessionStorage.setItem(key, intent.toString());
        return await openHost();
      }
      sessionStorage.removeItem(key); button.hidden = true; code.hidden = true;
      status.textContent = 'Approved. Your host will open in Belltower.';
    } catch { button.disabled = false; status.textContent = 'Approval failed. Open the setup link again.'; }
  };
}
setup().catch(() => { status.textContent = 'Could not reach OpenSci. Open the setup link again.'; });
