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
  if (response.status === 429) throw Error('Too many attempts. Wait a minute and try again.');
  if (action === 'confirm' && response.status === 410)
    throw Error('Code not found or expired. Check both groups of four or start sign-in again.');
  if (action === 'confirm' && response.status === 409)
    throw Error('This code was already approved or your account changed. Check Belltower before trying again.');
  if (!response.ok) throw Error('OpenSci could not complete the request. Please try again.');
  return response.json();
}
function run(action) {
  el('error').textContent = '';
  action().catch(error => {el('error').textContent = error.message;});
}
async function review() {
  const input = el('code');
  code = input.value.toUpperCase().replace(/[\s\u2010-\u2015-]/gu,'');
  if (!/^[A-HJ-NP-Z2-9]{8}$/.test(code)) {
    input.setAttribute('aria-invalid','true');
    input.focus();
    throw Error(code.length === 7 ? 'One character is missing. Check both groups of four in Belltower.'
      : 'Enter both groups of four letters or numbers from Belltower.');
  }
  input.value = code.slice(0,4)+'-'+code.slice(4);
  const {machine} = await post('confirm', {subject,code});
  el('machine').textContent = machine;
  el('check').textContent = code.slice(0,4)+'-'+code.slice(4);
  el('enter').hidden = true;
  el('confirm').hidden = false;
  el('allow').focus();
}
el('code').oninput = () => {
  el('code').removeAttribute('aria-invalid');
  el('error').textContent = '';
};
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
