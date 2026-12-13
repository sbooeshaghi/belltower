const el = id => document.getElementById(id);
const key = 'opensci.device';
let subject, code;
async function post(action, body = {}) {
  const response = await fetch('/connect/device/' + action, {
    method:'POST', redirect:'error', headers:{'Content-Type':'application/json'},
    body:JSON.stringify(body)
  });
  if (response.status === 401) {
    if (code) sessionStorage.setItem(key, code);
    location.replace('/connect/login/device');
    throw Error('Sign in with ORCID to continue.');
  }
  if (!response.ok) throw Error(response.status === 429
    ? 'Too many attempts. Wait a minute and try again.'
    : 'This request is no longer valid. Check the code or start sign-in again.');
  return response.json();
}
function run(action) {
  el('error').textContent = '';
  action().catch(error => {el('error').textContent = error.message;});
}
async function review() {
  code = el('code').value.trim().toUpperCase().replace('-', '');
  const {machine} = await post('confirm', {subject,code});
  el('machine').textContent = machine;
  el('check').textContent = code.slice(0,4)+'-'+code.slice(4);
  el('enter').hidden = true;
  el('confirm').hidden = false;
  el('allow').focus();
}
el('enter').onsubmit = event => {event.preventDefault(); run(review);};
for (const id of ['allow','deny']) el(id).onclick = () => run(async () => {
  await post('confirm', {subject,code,approve:id==='allow'});
  el('confirm').hidden = true;
  el('identity').textContent = id==='allow' ? 'Approved. Return to Belltower.' : 'Sign-in cancelled.';
});
run(async () => {
  code = location.hash.slice(1) || sessionStorage.getItem(key);
  sessionStorage.removeItem(key);
  history.replaceState(null,'',location.pathname);
  const account = await post('devices');
  subject = account.subject;
  el('identity').textContent = 'Signed in with ORCID · '+subject;
  for (const device of account.devices) {
    const li = document.createElement('li'), button = document.createElement('button');
    li.append(device.machine,button);
    button.textContent = 'Sign out';
    button.onclick = () => run(async () => {
      await post('forget',{id:device.id});
      li.remove();
    });
    el('devices').append(li);
  }
  el('manage').hidden = !account.devices.length;
  el('enter').hidden = false;
  el('code').focus();
  if (code && /^[A-Z2-9]{8}$/.test(code)) {
    el('code').value = code;
    await review();
  }
});
