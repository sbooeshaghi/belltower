const $ = id => document.getElementById(id);
let account, editing;
const current = view => account === view && view?.isCurrent();

async function request(view, url, body) {
  const response = await fetch('/connect/'+url, {
    redirect:'error',
    ...(body && {method:'POST', headers:{'Content-Type':'application/json'},body:JSON.stringify(body)})
  });
  if (current(view) && response.status === 401) {
    $('logout').dispatchEvent(new Event('signedout'));
    $('logout').hidden = $('devices').hidden = $('settings').hidden = true;
    $('account').textContent = $('secret').value = '';
  }
  if (!response.ok) throw new Error(response.status === 401 ? 'Sign in again to continue.' : 'Could not update OpenSci. Please retry.');
  return response.json();
}
function cancelEdit() {
  $('secret').value = '';
  $('editor').hidden = true;
  editing = null;
}
function providerRow(view, target) {
  const row = $('keys').insertRow();
  const name = row.insertCell(), endpoint = document.createElement('small');
  name.textContent = target.id;
  endpoint.textContent = target.endpoint;
  name.append(endpoint);
  const purpose = ({model:'LLM',search:'Web search',fetch:'Web fetch'})[target.kind] || 'Other API';
  row.insertCell().textContent = purpose;
  const actions = row.insertCell();
  const edit = document.createElement('button'), remove = document.createElement('button');
  edit.type = remove.type = 'button';
  edit.textContent = 'Replace key';
  remove.textContent = 'Remove';
  edit.onclick = () => {
    if (!current(view)) return;
    cancelEdit();
    editing = target;
    $('secret-label').textContent = 'New key for '+target.id+' · '+purpose+' · '+target.endpoint;
    $('editor').hidden = false;
    $('secret').focus();
  };
  remove.onclick = () => {
    const scope = target.kind === 'model' ? ' and any linked model connection' : '';
    if (confirm('Remove the '+purpose+' key for '+target.id+scope+' from all installations?')) {
      cancelEdit();
      void change(view,'keys/remove',{target});
    }
  };
  actions.append(edit,remove);
}
let revision = 0;
async function refresh(view) {
  const requestRevision = ++revision;
  const [inventory, {devices, subject:owner}] = await Promise.all([
    request(view,'keys/list'), request(view,'device/devices',{})
  ]);
  if (!current(view) || requestRevision !== revision) return;
  const {subject} = view;
  if (inventory.subject !== owner || subject !== owner) {
    $('devices').hidden = $('settings').hidden = true;
    throw new Error('Your account changed. Reload this page.');
  }
  $('account').textContent = (inventory.name && inventory.name !== subject ? inventory.name : 'Signed in with ORCID')+' · '+subject;
  const providers = inventory.keys;
  $('settings').hidden = !providers.length;
  $('key-help').textContent = providers.length ? 'Changes apply everywhere you use this key.'
    : 'No saved keys. In Belltower, go to Settings → API keys.';
  cancelEdit();
  $('keys').replaceChildren();
  providers.forEach(target => providerRow(view,target));
  $('devices').hidden = false;
  const list = $('installations');
  list.replaceChildren();
  for (const device of devices) {
    const row = document.createElement('p');
    const button = document.createElement('button');
    button.textContent = 'Sign out';
    button.onclick = () => {
      if (confirm('End this session and revoke its provider access?')) void change(view,'device/forget',{id:device.id});
    };
    row.append(device.machine+' · '+device.id.slice(-6)+' ',button);
    list.append(row);
  }
  if (!devices.length) list.textContent = 'No active installations.';
}
async function change(view, url, body) {
  if (!current(view)) return;
  $('fields').disabled = true;
  $('keys-error').textContent = $('status').textContent = $('secret').value = '';
  try {
    await request(view,url,{subject:view.subject,...body});
    if (!current(view)) return;
    await refresh(view);
    if (current(view)) $('status').textContent = 'Changes saved.';
  } catch (error) { if (current(view)) $('keys-error').textContent = error.message; }
  finally { if (current(view)) $('fields').disabled = false; }
}
$('cancel').onclick = cancelEdit;
$('settings').onsubmit = event => {
  event.preventDefault();
  if (!editing || !current(account)) return;
  const key = $('secret').value.trim();
  if (!key) {
    $('keys-error').textContent = 'Enter an API key.';
    $('secret').focus();
    return;
  }
  void change(account,'keys/save',{target:editing,key});
};
export function clearAccountKeys() {
  account = null;
  cancelEdit();
  $('fields').disabled = false;
  $('account').textContent = $('keys-error').textContent = $('status').textContent = '';
  $('key-help').textContent = 'Loading account…';
  $('devices').hidden = $('settings').hidden = true;
  $('keys').replaceChildren();
  $('installations').replaceChildren();
}
export async function showAccountKeys(subject, isCurrent) {
  clearAccountKeys();
  const view = account = {subject,isCurrent};
  try { await refresh(view); }
  catch (error) { if (current(view)) $('keys-error').textContent = error.message; }
}
