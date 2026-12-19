// Sign in through the real router. Only the upstream ORCID issuer is simulated.
import assert from 'node:assert/strict';
import {createHash, X509Certificate} from 'node:crypto';
import {readFileSync} from 'node:fs';

const {chromium} = await import(process.env.PLAYWRIGHT_MODULE);
const {origin, cert, people, texts} = JSON.parse(readFileSync(0, 'utf8'));
const key = new X509Certificate(readFileSync(cert)).publicKey.export({type:'spki', format:'der'});
const pin = createHash('sha256').update(key).digest('base64');
const browser = await chromium.launch({executablePath:process.env.CHROME_EXECUTABLE,
  args:['--ignore-certificate-errors-spki-list=' + pin]});
const failures = [];

async function account(page) {
  await page.locator('#my-profile').click();
  await page.getByRole('menuitem',{name:'Account',exact:true}).click();
}
async function devices(page) {
  await account(page);
  await page.locator('#manage-devices').click();
}

async function signIn(code, pending=false, target) {
  const context = await browser.newContext();
  const page = await context.newPage();
  page.setDefaultTimeout(10000);
  page.on('pageerror', error => { console.error(error); failures.push(error.message); });
  page.on('websocket', () => failures.push('Unexpected host connection'));
  page.on('request', request => {
    if (texts.some(text => request.postData()?.includes(text))) failures.push('Plaintext request');
  });
  await page.route(origin + '/connect/login/**', async route => {
    const response = await route.fetch({maxRedirects:0});
    const destination = new URL(response.headers().location);
    assert.equal(destination.origin, 'https://orcid.example');
    const callback = new URL('/auth/callback', origin);
    callback.search = new URLSearchParams({state:destination.searchParams.get('state'), code}).toString();
    await route.fulfill({response, headers:{...response.headers(), location:callback.href}});
  });
  await page.goto(target || origin + '/connect/account');
  await page.getByRole('link', {name:'Sign in with ORCID'}).click();
  if (!target) {
    await page.getByText(/No hosts connected/).waitFor();
    await page.getByRole('link', {name:'Messages', exact:true}).click();
  }
  if (pending) await page.getByRole('heading',{name:'Approve this device'}).waitFor();
  else await page.locator('#chats').getByText('Saved messages', {exact:true}).waitFor();
  return page;
}

const conversation = (page, peer) => page.locator('#chats').getByText(peer, {exact:true});
const message = (page, text) => page.locator('#thread').getByText(text, {exact:true});

async function send(from, text) {
  await from.getByRole('textbox', {name:'Message', exact:true}).fill(text);
  await from.getByRole('button', {name:'Send message'}).click();
}

try {
  const [ada, lin] = await Promise.all([signIn('first'), signIn('second')]);
  const savedURL = ada.url();
  const target = {kind:'model',id:'sample',provider:'sample',endpoint:'https://model.example/v1'};
  const saved = await ada.request.post(origin+'/connect/keys/save',{headers:{Origin:origin},
    data:{subject:people.first[0],target,key:'fixture-only'}});
  assert.equal(saved.status(),200);
  await ada.locator('#settings').click();
  await ada.locator('.settings-nav [href="#settings/keys"]').click();
  await ada.locator('#key-location').filter({hasText:'Connect a host'}).waitFor();
  await ada.locator('#key-commands').getByRole('button',{name:'Remove'}).click();
  await ada.getByText(/any linked model connection/).waitFor();
  await ada.locator('#key-commands').getByRole('button',{name:'Cancel'}).click();
  await ada.locator('#key-commands').getByRole('button',{name:'Replace key'}).click();
  await ada.locator('#key-commands input').fill('second-fixture-only');
  await ada.locator('#key-commands').getByRole('button',{name:'Save in OpenSci'}).click();
  await ada.locator('#key-commands').getByText('Key saved.').waitFor();
  await ada.locator('.settings-nav [href="#settings/workspaces"]').click();
  await ada.getByText(/No hosts connected/).waitFor();
  await ada.locator('#leave-settings').click();
  await ada.locator('#new-chat').click();
  await ada.locator('#new-contact').click();
  await ada.getByLabel('ORCID iD').fill(people.second[0]);
  await ada.getByRole('button', {name:'Send request'}).click();
  await lin.locator('#notifications').click();
  await lin.locator('#notification-items').getByText('Contact request from '+people.first[1]).click();
  await lin.getByRole('button', {name:/Accept/}).click();
  await lin.locator('#notifications:not([data-unread])').waitFor();
  await conversation(ada, people.second[1]).click();
  await ada.locator('#message-input').fill(texts[0]);
  await ada.locator('#message-input').press('Enter');
  await message(lin, texts[0]).waitFor();
  await lin.locator('#add-agent').click();
  await lin.locator('#host-note').waitFor();
  assert.equal(await lin.locator('#apply-agent').isDisabled(),true);
  await lin.getByRole('button',{name:'Manage hosts'}).click();
  await lin.locator('#settings-workspaces').getByText(/No hosts connected/).waitFor();
  await lin.locator('#leave-settings').click();
  await message(lin, texts[0]).waitFor();
  await send(lin, texts[1]);
  await message(ada, texts[1]).waitFor();

  // A bad link must never select another plausible destination. Back
  // restores only the authorized room and the tab's protected text.
  const directURL = ada.url();
  const editor = ada.locator('#message-input');
  const draft = 'Unsent '+texts[0]+'🔬'.repeat(8200);
  await editor.fill(draft);
  const missing = origin+'/connect/messages#00000000-0000-0000-0000-000000000000';
  await ada.goto(missing);
  await ada.locator('#state-heading').filter({hasText:'Chat unavailable'}).waitFor();
  assert.equal(ada.url(),missing);
  assert.equal(await editor.isVisible(),false);
  assert.equal(await ada.locator('#send-message').isDisabled(),true);
  await ada.reload();
  await ada.locator('#state-heading').filter({hasText:'Chat unavailable'}).waitFor();
  assert.equal(await editor.isVisible(),false);
  await ada.goBack();
  await message(ada,texts[0]).waitFor();
  assert.equal(ada.url(),directURL);
  assert.equal(await editor.inputValue(),draft);
  assert.ok(!(await ada.evaluate(()=>JSON.stringify([localStorage,sessionStorage]))).includes(draft));
  await ada.goto(origin+'/connect/account');
  await ada.goBack();
  await message(ada,texts[0]).waitFor();
  assert.equal(await editor.inputValue(),draft);
  await editor.clear();

  if (process.env.BT_INBOX_SCREENSHOTS)
    await ada.screenshot({path:process.env.BT_INBOX_SCREENSHOTS+'/direct.png'});
  await ada.context().setOffline(true);
  await ada.locator('#workspace-status').filter({hasText:'Offline'}).waitFor();
  await send(ada, texts[2]);
  await message(ada, texts[2]).waitFor();
  await ada.getByText('Queued', {exact:true}).waitFor();
  assert.equal(await message(lin, texts[2]).count(), 0);
  const stored = await ada.evaluate(() => JSON.stringify([localStorage, sessionStorage]));
  assert.ok(stored.includes('opensci.outbox.'));
  assert.equal(stored.includes(texts[2]), false);
  await ada.context().setOffline(false);
  await message(lin, texts[2]).waitFor();
  await ada.getByText('Queued', {exact:true}).waitFor({state:'hidden'});

  // A separate browser with a valid sign-in still needs explicit approval.
  const other = await signIn('first',true,savedURL);
  assert.equal(other.url(),savedURL);
  assert.equal(await conversation(other,people.second[1]).count(),0);
  await devices(other);
  const fingerprint = await other.locator('#device-list code').textContent();
  await other.keyboard.press('Escape');
  await other.locator('#leave-settings').click();
  await devices(ada);
  await ada.getByRole('button',{name:'Verify key'}).click();
  await ada.locator('#verify-fingerprint').fill('different key');
  assert.ok(await ada.locator('#confirm-action').isDisabled());
  await ada.locator('#verify-fingerprint').fill(fingerprint);
  await ada.locator('#confirm-action').click();
  await other.locator('#title').filter({hasText:'Saved'}).waitFor();
  assert.equal(other.url(),savedURL);
  assert.equal(await other.locator('#message-input').inputValue(),'');
  await conversation(other,people.second[1]).click();
  await other.locator('#thread article:has-text("transfer history from an approved device")').first().waitFor();
  assert.equal(await message(other,texts[0]).count(),0);
  await send(lin,texts[3]);
  await message(other,texts[3]).waitFor();
  await ada.getByRole('button',{name:'Transfer history'}).click();
  await ada.locator('#confirm-action').click();
  await ada.locator('#transfer-status').filter({hasText:'History transferred'}).waitFor();
  for (const text of texts.slice(0,4)) await message(other,text).waitFor();
  await other.reload();
  for (const text of texts.slice(0,4)) await message(other,text).waitFor();
  assert.equal(await other.locator('#thread article:has-text("transfer history from an approved device")').count(),0);
  assert.equal(await other.locator('#thread article').count(),4);
  await ada.locator('#device-list .device-entry').last().getByRole('button',{name:'Revoke'}).click();
  await ada.locator('#confirm-action').click();
  await other.getByRole('button',{name:'Request access as a new device'}).waitFor();
  assert.equal(await message(other,texts[3]).count(),0);
  await other.reload();
  await other.getByRole('button',{name:'Request access as a new device'}).click();
  await other.getByRole('heading',{name:'Approve this device'}).waitFor();
  await ada.locator('#device-list .device-entry').filter({hasText:'Awaiting approval'})
    .getByRole('button',{name:'Revoke'}).click();
  await ada.locator('#confirm-action').click();
  await other.getByRole('button',{name:'Request access as a new device'}).waitFor();
  await other.close();
  await ada.locator('#confirm-dialog').waitFor({state:'hidden'});
  await ada.locator('#devices-dialog').getByRole('button',{name:'Done'}).click();
  await ada.locator('#leave-settings').click();

  // A different account can sign in from the same URL but cannot open it.
  const sam = await signIn('third',false,savedURL);
  await sam.locator('#state-heading').filter({hasText:'Chat unavailable'}).waitFor();
  assert.equal(sam.url(),savedURL);
  assert.equal(await sam.locator('#message-input').isVisible(),false);
  await ada.locator('#new-chat').click();
  await ada.locator('#new-contact').click();
  await ada.getByLabel('ORCID iD').fill(people.third[0]);
  await ada.getByRole('button',{name:'Send request'}).click();
  await conversation(sam,people.first[1]).click();
  await sam.getByRole('button',{name:'Accept',exact:true}).waitFor();
  await ada.getByRole('button',{name:'Withdraw request'}).click();
  for (const page of [ada,sam]) {
    await page.locator('#state-heading').filter({hasText:'Chat unavailable'}).waitFor();
    assert.equal(await page.locator('#message-input').isVisible(),false);
  }
  for (const [sender, person] of [[ada,'first'],[lin,'second']]) {
    await sender.locator('#new-chat').click();
    await sender.locator('#new-contact').click();
    await sender.getByLabel('ORCID iD').fill(people.third[0]);
    await sender.getByRole('button',{name:'Send request'}).click();
    await conversation(sam,people[person][1]).click();
    await sam.getByRole('button',{name:'Accept',exact:true}).click();
    await sender.locator('#title').filter({hasText:people.third[1]}).waitFor();
  }
  await sam.locator('#new-chat').click();
  await sam.locator('#new-group').click();
  for (const person of ['first','second'])
    await sam.getByRole('checkbox',{name:new RegExp(people[person][1])}).check();
  // Lose the first receipt after the server has committed the group.
  let loseReceipt = true;
  const operations = [];
  await sam.route('**/connect/inbox', async route => {
    const body = route.request().postDataJSON();
    if (body.op !== 'group') return route.continue();
    operations.push(body.operation);
    if (!loseReceipt) return route.continue();
    loseReceipt = false;
    const response = await route.fetch();
    assert.ok(response.ok());
    await route.fulfill({status:409,json:{code:'conflict'}});
  });
  await sam.locator('#create-group').click();
  await sam.locator('#group-dialog [role=alert]').waitFor();
  await sam.keyboard.press('Escape');
  await sam.reload();
  await conversation(sam,'Ada, Lin').waitFor();
  await sam.locator('#new-chat').click();
  await sam.locator('#new-group').click();
  for (const person of ['first','second'])
    await sam.getByRole('checkbox',{name:new RegExp(people[person][1])}).check();
  await sam.locator('#create-group').click();
  await sam.locator('#title').filter({hasText:'Ada, Lin'}).waitFor();
  assert.deepEqual(operations,[operations[0],operations[0]]);
  await send(sam,texts[4]);
  await sam.locator('#thread').getByText('Sent',{exact:true}).waitFor();
  await sam.reload();
  await message(sam,texts[4]).waitFor();
  assert.equal(await conversation(sam,'Ada, Lin').count(),1);
  for (const [page, names] of [[ada,'Lin, Sam'],[lin,'Ada, Sam']]) {
    await conversation(page,names).click();
    await message(page,texts[4]).waitFor();
    assert.equal(await message(page,texts[0]).count(),0);
  }
  await editor.fill(draft);
  await sam.locator('#title').click();
  await sam.locator('#leave-group').click();
  await sam.locator('#confirm-action').click();
  await sam.locator('#state-heading').filter({hasText:'Chat unavailable'}).waitFor();
  assert.equal(await sam.locator('#message-input').isVisible(),false);
  await ada.locator('#participants[aria-label="Members (2)"]').waitFor();
  await conversation(ada,'Lin · Group').waitFor();
  assert.equal(await conversation(ada,'Lin').count(),1);
  assert.equal(await editor.inputValue(),'');
  await message(ada,texts[4]).waitFor();
  await ada.reload();
  await message(ada,texts[4]).waitFor();
  assert.equal(await editor.inputValue(),'');
  // After a confirmed creation an intentional second group is a new chat.
  const closed = sam.url();
  await sam.locator('#new-chat').click();
  await sam.locator('#new-group').click();
  for (const person of ['first','second'])
    await sam.getByRole('checkbox',{name:new RegExp(people[person][1])}).check();
  await sam.locator('#create-group').click();
  await sam.locator('#title').filter({hasText:'Ada, Lin'}).waitFor();
  assert.equal(operations.length,3);
  assert.notEqual(operations[2],operations[0]);
  assert.notEqual(sam.url(),closed);
  assert.equal(await message(sam,texts[4]).count(),0);
  await account(sam);
  await sam.getByRole('button',{name:'Sign out'}).click();
  await sam.getByRole('link',{name:'Sign in with ORCID'}).waitFor();

  for (const page of [ada,lin]) {
    await page.goto(directURL);
    for (const text of texts.slice(0,4)) await message(page, text).waitFor();
    assert.equal(await page.locator('#message-input').inputValue(),'');
    assert.equal(await message(page,texts[4]).count(),0);
    await account(page);
    await page.getByRole('button', {name:'Sign out'}).click();
    await page.getByRole('link', {name:'Sign in with ORCID'}).waitFor();
  }
  assert.deepEqual(failures, []);
} catch (error) {
  for (const ctx of browser.contexts()) for (const p of ctx.pages())
    console.error((await p.locator('body').innerText()).slice(0,400));
  throw error;
} finally {
  await browser.close();
}
