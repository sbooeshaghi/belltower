const $ = id => document.getElementById(id);
const base = '/connect/keys';
const resumeKey = 'opensci.key-approval';
const defaults = [
  ['model', 'openrouter', 'openrouter', 'https://openrouter.ai/api/v1'],
  ['model', 'openai', 'openai', 'https://api.openai.com/v1'],
  ['model', 'anthropic', 'anthropic', 'https://api.anthropic.com'],
  ['model', 'kimi', 'kimi', 'https://api.moonshot.ai/v1'],
  ['search', 'exa', 'exa', 'https://api.exa.ai'],
  ['search', 'openai', 'openai', 'https://api.openai.com/v1'],
].map(([kind,id,provider,endpoint]) => ({kind,id,provider,endpoint}));
const names = {openrouter:'OpenRouter', openai:'OpenAI', anthropic:'Anthropic', kimi:'Kimi', exa:'Exa'};
const same = (a, b) => ['kind','id','provider','endpoint'].every(k => a[k] === b[k]);
let person, targets, intent;

function readIntent(fragment) {
  if (!fragment) return null;
  const parts = new URLSearchParams(fragment);
  const target = JSON.parse(parts.get('target'));
  const cli = parts.get('cli'), host = parts.get('host');
  if (!target || Object.keys(target).length !== 4 || !['model','search'].includes(target.kind) ||
      ![target.id,target.provider].every(s => typeof s === 'string' && /^[\w.-]{1,128}$/.test(s)) ||
      typeof target.endpoint !== 'string' || target.endpoint.length > 2048 || /[?#\\\s]/.test(target.endpoint) ||
      (!!cli === !!host) || (cli && !/^[\w-]{43}$/.test(cli)) || (host && !/^[a-f0-9]{64}$/.test(host))) {
    throw Error('This approval link is invalid. Start a new request from Belltower.');
  }
  const endpoint = new URL(target.endpoint);
  if (endpoint.protocol !== 'https:' || endpoint.username || endpoint.password) throw Error('Invalid provider endpoint.');
  return {target,cli,host};
}

function selected() { return targets[$('provider').selectedIndex]; }
function stored() { return person.keys.some(key => same(key, selected())); }
function draw() {
  const saved = stored(), input = Boolean($('secret').value);
  const cli = intent?.cli;
  const host = person.hosts.find(row => row.pin === $('host').value);
  $('endpoint').textContent = selected().endpoint;
  $('provider').selectedOptions[0].text = label(selected());
  $('secret-label').textContent = saved ? 'Replace saved key' : 'API key';
  $('secret').placeholder = saved ? 'Leave blank to use your saved key' : 'Enter a provider key';
  $('save').disabled = !input;
  $('remove').hidden = !saved;
  $('destination-title').textContent = cli ? 'Approve this CLI installation' : 'Use on a host';
  $('host-choice').hidden = Boolean(cli) || !person.hosts.length;
  $('cli-code').hidden = !cli;
  if (cli) $('cli-code').querySelector('code').textContent = cli.slice(0,8);
  $('copy-note').textContent = cli
    ? 'The CLI that displayed this code will receive a copy of this key. Approve only a request you started.'
    : !host ? (intent?.host ? 'Sign in as the owner of the selected host to use a key there.'
      : 'To use a saved key from a standalone CLI, choose the OpenSci account option during setup.')
    : !host.online ? 'Reconnect this host to use a key on it.'
    : 'This host will keep a copy for its chats, including shared chats. You can replace or remove the copy in host settings.';
  $('use').hidden = !cli && !host;
  $('use').disabled = (!saved && !input) || (!cli && !host?.online);
  $('use').textContent = (input ? 'Save and use' : 'Use saved key') + (cli ? ' in CLI' : ' on host');
}

function label(t) {
  return (names[t.id] || t.id) + (t.kind === 'search' ? ' · Web search' : ' · Model') +
    (person.keys.some(k => same(k,t)) ? ' (saved)' : '');
}

async function change(action, data = {}) {
  const response = await fetch(base + '/' + action, {method:'POST', credentials:'same-origin', redirect:'error',
    headers:{'Content-Type':'application/json'}, body:JSON.stringify({subject:person.subject, target:selected(), ...data})});
  if (response.status === 401 || response.status === 409 && action === 'save') {
    throw Error('Your session or saved key changed. Reload this page and try again.');
  }
  if (!response.ok) throw Error('The account could not complete this request (' + response.status + '). Reload and try again.');
  return response.json();
}

async function save(key) {
  await change('save', {key});
  if (!stored()) person.keys.push(selected());
}

async function use() {
  if (intent?.cli) {
    await change('cli-grant', {challenge:intent.cli});
    return 'Approved. Return to the CLI to finish.';
  }
  const pin = $('host').value;
  const peer = await fetch('/connect/hosts/' + pin, {cache:'no-store', redirect:'error'});
  if (!peer.ok) throw Error('Could not reach this host. Reconnect it and try again.');
  const {openWorkspaceSession} = await import('./transport.mjs');
  const {request, account} = await openWorkspaceSession(pin, (await peer.json()).certificate);
  const {code} = await change('host-grant', {pin});
  const target = selected();
  const result = await request('/api/admin/credentials/' + target.kind + '/' + encodeURIComponent(target.id) + '/use-account',
    {method:'POST', headers:{'Content-Type':'application/json','X-Belltower-Workspace':'1',
      'X-Belltower-Participant':encodeURIComponent(account.subject)}, body:JSON.stringify({code})});
  if (!result.ok) throw Error('Your account key is saved. Check that this host supports account keys and has this provider and endpoint configured.');
  const row = (await result.json()).credential;
  const host = person.hosts.find(h => h.pin === pin);
  return 'Key saved on ' + host.name + '.' + (row.source === 'external' ? ' Its externally configured key is still in use.' : '');
}

async function act(action) {
  if ($('fields').disabled) return;
  $('error').textContent = $('status').textContent = '';
  if (action === 'remove' && !confirm('Remove this key from your account? Copies already installed on a host must be removed there.')) return;
  $('fields').disabled = true;
  const key = $('secret').value;
  $('secret').value = '';
  try {
    if (action === 'remove') {
      await change('remove');
      person.keys = person.keys.filter(t => !same(t, selected()));
      $('status').textContent = 'Removed from your account.';
    } else {
      if (key) await save(key);
      $('status').textContent = action === 'use' ? await use() : 'Saved to your account.';
      if (action === 'use' && intent) {
        history.replaceState(null,'',location.pathname);
        $('settings').hidden = true;
      }
    }
  } catch (error) {
    $('error').textContent = error.message;
  } finally {
    $('fields').disabled = false;
    draw();
  }
}

async function start() {
  const incoming = location.hash.slice(1) || sessionStorage.getItem(resumeKey) || '';
  sessionStorage.removeItem(resumeKey);
  intent = readIntent(incoming);
  const fragment = intent ? new URLSearchParams({
    ...(intent.cli ? {cli:intent.cli} : {host:intent.host}), target:JSON.stringify(intent.target),
  }).toString() : '';
  const response = await fetch(base + '/list', {cache:'no-store', redirect:'error'});
  if (response.status === 401) {
    $('login').hidden = false;
    $('login').querySelector('a').onclick = () => { if (fragment) sessionStorage.setItem(resumeKey, fragment); };
    return;
  }
  if (!response.ok) throw Error('Personal provider keys are unavailable on this OpenSci service.');
  if (intent && !location.hash) history.replaceState(null,'','#' + fragment);
  person = await response.json();
  $('account').textContent = 'Signed in as ' + person.name + ' · ' + person.subject;
  targets = [];
  for (const t of [...(intent ? [intent.target] : []), ...person.keys, ...defaults]) {
    if (targets.some(other => same(t, other))) continue;
    targets.push(t);
    $('provider').add(new Option(label(t)));
  }
  $('provider').disabled = !!intent;
  $('host').add(new Option('Choose a host', ''));
  for (const h of person.hosts) $('host').add(new Option(h.name + (h.online ? '' : ' (offline)'),h.pin));
  if (intent?.host) {
    $('host').value = intent.host;
    $('host').disabled = true;
    if ($('host').value) {
      $('back').href = '/connect/' + intent.host + '/workspace';
      $('back').textContent = '← Back to workspace';
    }
  }
  $('provider').onchange = () => { $('secret').value = $('error').textContent = $('status').textContent = ''; draw(); };
  $('host').onchange = $('secret').oninput = draw;
  $('settings').onsubmit = e => { e.preventDefault(); void act('save'); };
  $('remove').onclick = () => act('remove');
  $('use').onclick = () => act('use');
  draw();
  $('settings').hidden = false;
}

window.addEventListener('pageshow', event => { if (event.persisted) location.reload(); });
start().catch(error => { $('error').textContent = error.message; });
