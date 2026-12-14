const $ = id => document.getElementById(id);
let subject, editing;

async function request(url, body) {
  const response = await fetch('/connect/'+url, {
    redirect:'error',
    ...(body && {method:'POST', headers:{'Content-Type':'application/json'},body:JSON.stringify(body)})
  });
  if (response.status === 401) {
    $('login').hidden = false;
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
function providerRow(target) {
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
    cancelEdit();
    editing = target;
    $('secret-label').textContent = 'New key for '+target.id+' · '+purpose+' · '+target.endpoint;
    $('editor').hidden = false;
    $('secret').focus();
  };
  remove.onclick = () => {
    if (confirm('Remove the '+purpose+' key for '+target.id+' from all installations?')) {
      cancelEdit();
      void change('keys/remove',{target});
    }
  };
  actions.append(edit,remove);
}
let revision = 0;
async function refresh() {
  const current = ++revision;
  const [inventory, {devices, subject:owner}] = await Promise.all([request('keys/list'),request('device/devices',{})]);
  if (current !== revision) return;
  if (inventory.subject !== owner || subject !== owner) {
    $('devices').hidden = $('settings').hidden = true;
    throw new Error('Your account changed. Reload this page.');
  }
  $('account').textContent = (inventory.name && inventory.name !== subject ? inventory.name : 'Signed in with ORCID')+' · '+subject;
  const providers = inventory.keys;
  $('settings').hidden = !providers.length;
  $('key-help').textContent = providers.length ? 'Replacing or removing a key affects all installations that use it.'
    : 'No saved keys. Open a host above or This Mac in Belltower, then choose Settings → API keys.';
  cancelEdit();
  $('keys').replaceChildren();
  providers.forEach(providerRow);
  $('devices').hidden = false;
  const list = $('installations');
  list.replaceChildren();
  for (const device of devices) {
    const row = document.createElement('p');
    const button = document.createElement('button');
    button.textContent = 'Sign out';
    button.onclick = () => {
      if (confirm('End this session and revoke its provider access?')) void change('device/forget',{id:device.id});
    };
    row.append(device.machine+' · '+device.id.slice(-6)+' ',button);
    list.append(row);
  }
  if (!devices.length) list.textContent = 'No active installations.';
}
async function change(url, body) {
  $('fields').disabled = true;
  $('keys-error').textContent = $('status').textContent = $('secret').value = '';
  try {
    await request(url,{subject,...body});
    await refresh();
    $('status').textContent = 'Changes saved.';
  } catch (error) { $('keys-error').textContent = error.message; }
  finally { $('fields').disabled = false; }
}
$('cancel').onclick = cancelEdit;
$('settings').onsubmit = event => {
  event.preventDefault();
  if (!editing) return;
  const key = $('secret').value.trim();
  if (!key) {
    $('keys-error').textContent = 'Enter an API key.';
    $('secret').focus();
    return;
  }
  void change('keys/save',{target:editing,key});
};
export async function showAccountKeys(owner) {
  subject = owner;
  $('keys-error').textContent = $('status').textContent = $('secret').value = '';
  $('devices').hidden = $('settings').hidden = true;
  try { await refresh(); }
  catch (error) { $('keys-error').textContent = error.message; }
}
