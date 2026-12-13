const $ = id => document.getElementById(id);
let subject, providers = [];

async function request(url, body) {
  const response = await fetch('/connect/'+url, {
    redirect:'error',
    ...(body && {method:'POST', headers:{'Content-Type':'application/json'},body:JSON.stringify(body)})
  });
  if (response.status === 401) $('login').hidden = false;
  if (!response.ok) throw new Error(response.status === 401 ? 'Sign in again to continue.' : 'Could not update OpenSci. Please retry.');
  return response.json();
}
function select() {
  $('secret').value = '';
  $('endpoint').textContent = providers[$('provider').selectedIndex]?.endpoint || '';
}
async function refresh() {
  const inventory = await request('keys/list');
  const {devices, subject:owner} = await request('device/devices',{});
  if (inventory.subject !== owner || (subject && subject !== owner)) throw new Error('Your account changed. Reload this page.');
  subject = owner;
  $('account').textContent = 'Signed in with ORCID · '+subject;
  providers = inventory.keys;
  $('settings').hidden = !providers.length;
  $('provider').replaceChildren(...providers.map(t => new Option(t.id+' · '+t.kind+' · '+t.endpoint)));
  select();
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
  $('error').textContent = $('status').textContent = $('secret').value = '';
  try {
    await request(url,{subject,...body});
    await refresh();
    $('status').textContent = 'Changes saved.';
  } catch (error) { $('error').textContent = error.message; }
  finally { $('fields').disabled = false; }
}
$('provider').onchange = select;
$('settings').onsubmit = event => {
  event.preventDefault();
  const key = $('secret').value.trim();
  if (key) void change('keys/save',{target:providers[$('provider').selectedIndex],key});
};
$('remove').onclick = () => {
  if (confirm('Remove this key from all installations?')) void change('keys/remove',{target:providers[$('provider').selectedIndex]});
};
refresh().catch(error => { $('error').textContent = error.message; });
