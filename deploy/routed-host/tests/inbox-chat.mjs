import assert from 'node:assert/strict';
import {createHash, X509Certificate} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {setTimeout as delay} from 'node:timers/promises';

const {chromium} = await import(process.env.PLAYWRIGHT_MODULE);
const {origin, cert, pin, people, consistency, traceDir} = JSON.parse(readFileSync(0, 'utf8'));
const key = new X509Certificate(readFileSync(cert)).publicKey.export({type:'spki', format:'der'});
const hash = createHash('sha256').update(key).digest('base64');
const browser = await chromium.launch({executablePath:process.env.CHROME_EXECUTABLE,
  args:['--ignore-certificate-errors-spki-list=' + hash]});
const errors = [];
async function signIn(code) {
  const context = await browser.newContext();
  const page = await context.newPage();
  page.setDefaultTimeout(12000);
  page.on('pageerror', error => errors.push(error.message));
  const login = await page.request.get(origin+'/connect/login/messages', {maxRedirects:0});
  const issuer = new URL(login.headers().location);
  assert.equal(issuer.origin, 'https://orcid.example');
  await page.goto(origin+'/auth/callback?'+new URLSearchParams({state:issuer.searchParams.get('state'),code}));
  await page.locator('#chats').getByText('Saved messages', {exact:true}).click();
  return page;
}
const [page,peer] = await Promise.all([signIn('first'),signIn('second')]);
const screenshot = async name => {
  if (process.env.BT_INBOX_SCREENSHOTS)
    await page.screenshot({path:process.env.BT_INBOX_SCREENSHOTS+'/'+name+'.png'});
};
try {
  peer.on('websocket', () => errors.push('Contact connected to a private host'));
  await page.locator('#new-chat').click();
  await page.getByRole('searchbox',{name:'Find a person'}).waitFor();
  await screenshot('new');
  await page.locator('#new-contact').click();
  await page.getByLabel('ORCID iD').fill(people.second[0]);
  await page.getByRole('button',{name:'Send request'}).click();
  await peer.locator('#chats').getByText(people.first[1],{exact:true}).click();
  await peer.getByRole('button',{name:'Accept',exact:true}).click();
  await page.locator('#chats').getByText(people.second[1],{exact:true}).click();
  const sample = 'Sample A, 42 records';
  // A slow receipt must not hold the composer or the conversation list.
  let release;
  const hold = new Promise(resolve => { release = resolve; });
  let held = false;
  await page.route('**/connect/inbox', async route => {
    if (!held && route.request().postDataJSON().op === 'send') {
      held = true;
      await hold;
    }
    await route.continue();
  });
  const notes = ['Unrelated private note', sample];
  for (const text of notes) {
    await page.getByRole('textbox', {name:'Message', exact:true}).fill(text);
    await page.getByRole('button', {name:'Send message'}).click();
    await page.locator('#thread article').filter({hasText:text}).waitFor();
  }
  await page.locator('#chats').getByText('Saved messages',{exact:true}).click();
  await page.locator('#title').filter({hasText:'Saved'}).waitFor();
  assert.ok(held);
  release();
  await page.locator('#chats').getByText(people.second[1],{exact:true}).click();
  for (const text of notes) {
    await page.locator('#thread article').filter({hasText:text}).getByText('Sent', {exact:true}).waitFor();
  }
  const checkpoint = async () => (await (await page.request.get(origin+'/test/checkpoint')).json());
  // Playwright's waitForFunction treats the promise from an async predicate
  // as truthy before the provider has actually received the request.
  async function waitForCompletionCount(expected) {
    const deadline = Date.now()+12000;
    let received;
    while ((received = (await checkpoint()).completions) < expected && Date.now() < deadline)
      await delay(50);
    assert.equal(received,expected,'number of requests reaching the provider');
  }
  const room = page.url();
  await screenshot('direct');
  const tray = page.locator('#show-details');
  const files = page.locator('#browser-home [data-page=files]');
  const keys = page.locator('.settings-nav [href="#settings/keys"]');
  await tray.click();
  await page.locator('#browser-empty').filter({hasText:'no folder'}).waitFor();
  assert.equal(await files.isVisible(),false);
  await tray.click();
  await page.locator('#notifications').click();
  await page.locator('#back-chats').click();
  await page.locator('#settings').click();
  assert.equal(await page.locator('.settings-nav a:visible').count(),4);
  await keys.click();
  await page.locator('#key-commands tbody').first().waitFor();
  await screenshot('api-keys');
  const providerHost = page.getByLabel('Provider host');
  assert.equal(await providerHost.inputValue(),pin);
  await page.locator('#browse-models').click();
  await page.locator('#model-dialog[open]').waitFor();
  await page.locator('#close-model').click();
  await providerHost.selectOption('');
  await page.locator('#key-location').filter({hasText:'Connect a host'}).waitFor();
  await page.locator('#settings-filter').fill('hosts');
  await page.locator('#settings-filter').press('Enter');
  await page.getByRole('table',{name:'Hosts'}).waitFor();
  await screenshot('hosts');
  await keys.click();
  await page.locator('#browse-models').waitFor();
  assert.equal(await providerHost.inputValue(),pin);
  await page.locator('#leave-settings').click();
  await page.locator('#message-input').waitFor();
  assert.equal(page.url(),room);

  assert.equal(await page.locator('iframe').count(),0);
  await page.locator('#add-agent').click();
  await screenshot('review');
  await page.locator('#apply-agent').click();
  await peer.locator('#thread').getByText('Added agent on Fixture host',{exact:true}).waitFor();
  assert.equal(page.url(),room);
  assert.equal(await peer.locator('#mention-agent').isVisible(),false);
  assert.equal(await page.locator('#chat-agent').isVisible(),true);
  await page.locator('#chat-folder').click();
  await page.getByRole('searchbox',{name:'Search folders'}).waitFor();
  await screenshot('folders');
  await page.keyboard.press('Escape');
  await page.locator('#change-model').click();
  await page.getByRole('searchbox',{name:'Search models'}).fill('gpt-5.4');
  const option = page.locator('#model-list .model-option').first();
  await option.waitFor();
  await screenshot('models');
  await option.click();
  await page.locator('#thread article').filter({hasText:sample}).locator('[data-quote]').click();
  assert.equal(await page.locator('#agent-quotes').textContent(), '> You\n> '+sample);
  const field=page.locator('#message-input');
  const send=page.locator('#send-message');
  if (consistency) {
    await checkConsistency();
  } else {
    await checkChat();
  }

  async function checkConsistency() {
    await field.fill('wrong destination');
    await page.locator('#mention-agent').click();
    const tab2 = await page.context().newPage();
    tab2.setDefaultTimeout(7000);
    await tab2.goto(room);
    await tab2.locator('#chat-folder').click();
    await tab2.locator('#draft-project-dialog').getByText('ProjectTwo',{exact:true}).click();
    await tab2.getByRole('button',{name:'Use this folder'}).waitFor();
    let pause,releaseRefresh;
    const pendingRefresh = new Promise(resolve => pause=resolve);
    const resume = new Promise(resolve => releaseRefresh=resolve);
    let suspended=false;
    await page.route('**/connect/inbox',async route=>{
      if (!suspended && route.request().postDataJSON().op==='list') {
        suspended=true; pause(); await resume;
      }
      await route.continue();
    });
    await peer.locator('#message-input').fill('check this with me');
    await peer.locator('#send-message').click();
    await Promise.race([pendingRefresh,delay(6000)]);
    assert.ok(suspended);
    await tab2.getByRole('button',{name:'Use this folder'}).click();
    await tab2.locator('#chat-folder').filter({hasText:'ProjectTwo'}).waitFor();
    try {
      assert.doesNotMatch(await page.locator('#chat-folder').textContent(),/ProjectTwo/);
      await send.click();
    } finally { releaseRefresh(); }
    await page.locator('#chat-folder').filter({hasText:'ProjectTwo'}).waitFor();
    await tab2.close();
    assert.equal(await field.inputValue(),'wrong destination');
    assert.match(await page.locator('#agent-quotes').textContent(),/Sample A/);
    assert.deepEqual(await checkpoint(),{messages:4,completions:0,tasks:0,writes:0,contacted:false});
    await field.fill('Review this folder');
    const mention=page.locator('#mention-agent');
    if (await mention.getAttribute('aria-pressed') !== 'true') await mention.click();

    // Take the exact durable snapshot between recording the sealed intent
    // and admitting the outbox item. A restart alone must never dispatch it.
    await page.evaluate(() => {
      const write = Storage.prototype.setItem;
      Storage.prototype.setItem = function (key,value) {
        if (this === localStorage && key.startsWith('opensci.outbox.')) {
          Storage.prototype.setItem = write;
          const link = Object.keys(this).find(k => k.startsWith('opensci.agent.'));
          window.interruptedLink = [link,this.getItem(link)];
          throw new DOMException('Interrupted before enqueue','QuotaExceededError');
        }
        return write.call(this,key,value);
      };
    });
    await send.click();
    await page.locator('#inbox-error').filter({hasText:'Interrupted before enqueue'}).waitFor();
    assert.equal(await field.inputValue(),'Review this folder');
    await page.evaluate(() => localStorage.setItem(...window.interruptedLink));
    await page.reload();
    const retry=page.getByRole('button',{name:'Retry same request',exact:true});
    await retry.waitFor();
    assert.deepEqual(await checkpoint(),{messages:4,completions:0,tasks:0,writes:0,contacted:false});
    await retry.click();
    await waitForCompletionCount(1);
    await page.request.post(origin+'/test/finish');
    const replies=p=>p.locator('#thread .assistant');
    await replies(peer).filter({hasText:'Truncated'}).waitFor();
    assert.match(await replies(peer).innerText(),/fixture-reported/);
    assert.equal(await peer.locator('[data-task-source]').count(),0);
    await page.reload();
    await page.locator('[data-task-source]').waitFor();
    for (let i=0;i<52;i++) {
      await field.fill('ordinary '+i);
      await send.click();
      await page.waitForFunction(()=>document.getElementById('message-input').value==='');
    }
    const latest=peer.locator('#thread').getByText('ordinary 51',{exact:true});
    await latest.waitFor({timeout:30000});
    await peer.reload();
    await latest.waitFor();
    await peer.locator('#chat-agent').waitFor();
    assert.equal(await replies(peer).count(),0);
    await peer.locator('#load-older').click();
    await replies(peer).waitFor();
    assert.ok((await page.request.post(origin+'/test/change-model')).ok());
    await field.fill('stale model');
    await mention.click();
    await send.click();
    const conflict=page.locator('#agent-activity').filter({hasText:'Host settings changed'});
    await conflict.waitFor();
    await page.reload();
    await conflict.waitFor();
    assert.equal(await mention.isDisabled(),true);
    assert.equal((await checkpoint()).completions,1);
    await page.locator('#change-model').click();
    await page.getByRole('searchbox',{name:'Search models'}).fill('gpt-5.4');
    await option.click();
    await conflict.waitFor({state:'hidden'});
    const beforeSharing = await checkpoint();
    await page.request.post(origin+'/test/hold');
    await field.fill('Check again');
    await mention.click();
    await send.click();
    await waitForCompletionCount(2);
    assert.ok((await page.request.post(origin+'/test/share')).ok());
    await page.locator('#agent-activity').filter({hasText:/access|private|Reconnect|expired/i}).waitFor({timeout:25000});
    await field.fill('still here');
    await send.click();
    await peer.locator('#thread').getByText('still here',{exact:true}).waitFor();
    assert.equal(await replies(peer).count(),1);
    assert.equal((await checkpoint()).messages,beforeSharing.messages+2,'no private answer returned after sharing');
    assert.deepEqual(errors,[]);
  }

  async function checkChat() {
    await field.fill('Describe this sample.');
    await page.locator('#mention-agent').click();
    assert.equal(await page.locator('#mention-agent').getAttribute('aria-pressed'),'true');
    assert.deepEqual(await checkpoint(), {messages:3, completions:0, tasks:0, writes:0, contacted:false});
    await send.click();
    await waitForCompletionCount(1);
    await peer.locator('#thread').getByText('@agent Describe this sample.',{exact:true}).waitFor();
    const followup = 'Can we compare the controls next?';
    await peer.locator('#message-input').fill(followup);
    await peer.locator('#send-message').click();
    await page.locator('#thread').getByText(followup).waitFor();
    await screenshot('working');
    const submitted = await checkpoint();
    assert.equal(submitted.messages, 5);
    assert.equal(submitted.completions, 1);
    assert.equal(submitted.tasks, 1);
    // Leave the conversation while the model is still working.
    await page.locator('#chats').getByText('Saved messages',{exact:true}).click();
    await page.locator('#title').filter({hasText:'Saved'}).waitFor();
    await field.fill('Human draft');
    await page.locator('#settings').click();
    await page.getByRole('checkbox',{name:'Show timestamps'}).uncheck();
    await page.locator('#leave-settings').click();
    await field.waitFor();
    assert.equal(await field.inputValue(),'Human draft');
    await page.locator('#settings').click();
    await page.getByRole('checkbox',{name:'Show timestamps'}).check();
    // A notice opened over Settings must return to the producing room.
    await page.request.post(origin+'/test/finish');
    const answer = p => p.locator('#thread .assistant').getByText('Fixture reply',{exact:true});
    await answer(peer).waitFor();
    await page.locator('#message-notice[data-source=agent]').waitFor();
    assert.equal(await page.locator('#message-notice').getAttribute('data-room'),room.split('#')[1]);
    assert.equal(await field.inputValue(),'Human draft');
    assert.equal(await answer(page).count(),0);
    await page.locator('#notice-open').click();
    await page.locator('#settings-page').waitFor({state:'hidden'});
    await answer(page).waitFor();
    await screenshot('inline');
    assert.equal(await peer.locator('#session-usage').isVisible(),false);
    await page.locator('#usage-metrics').waitFor();
    await page.locator('#session-usage').click();
    await page.locator('#usage-tools').filter({hasText:'model call'}).waitFor();
    await screenshot('usage');
    await page.locator('#edit-budget').click();
    await page.locator('#close-budget').click();
    await peer.locator('#show-details').click();
    await peer.locator('#browser-empty').filter({hasText:'No folder is shared'}).waitFor();
    assert.equal(await peer.locator('#browser-home [data-page=terminal]').isVisible(),false);
    await peer.locator('#show-details').click();
    await tray.click();
    await files.waitFor();
    await screenshot('browser');
    await page.locator('#focus-browser').click();
    await page.locator('#app.browser-focused').waitFor();
    await page.locator('#focus-browser').click();
    await page.locator('[data-page=graph]').click();
    await page.locator('#agent-tree .agent-name').filter({hasText:'Main chat'}).waitFor();
    await page.locator('#file-back').click();
    await files.click();
    await page.locator('#file-crumbs .path-part').first().waitFor();
    await tray.click();

    await page.setViewportSize({width:390,height:844});
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await screenshot('compact');
    assert.equal(await page.evaluate(() => document.body.scrollWidth > innerWidth),false);
    assert.equal(await page.evaluate(() => document.querySelector('#composer').getBoundingClientRect().bottom <= innerHeight),true);
    await page.setViewportSize({width:1280,height:800});
    await page.request.post(origin+'/test/interrupt-usage');
    await page.reload();
    await answer(page).waitFor();
    assert.equal(await answer(page).count(),1);
    assert.deepEqual(await checkpoint(), {...submitted, messages:6});
    await page.locator('#usage-notice').filter({hasText:'Usage unavailable'}).waitFor();
    await page.locator('#session-usage').click();
    await page.locator('#usage-metrics').waitFor();
    await page.locator('#edit-budget').click();
    await page.locator('#budget-cost').fill('2');
    await page.locator('#save-budget').click();
    await page.locator('#budget-dialog').waitFor({state:'hidden'});
    await page.locator('#session-usage').click();
    await page.locator('#edit-budget').filter({hasText:'Limits set'}).waitFor();
    await page.keyboard.press('Escape');
    // An explicit file upload and terminal start are separate from message replay.
    await tray.click();
    await files.click();
    const chooser = page.waitForEvent('filechooser');
    await page.locator('#upload-file').click();
    await (await chooser).setFiles({name:'counts.csv',mimeType:'text/csv',buffer:Buffer.from('Sample,Count\nA,42\nB,14\n')});
    await page.locator('#project-files .file-link').filter({hasText:'counts.csv'}).click();
    await page.locator('#file-body table').filter({hasText:'42'}).waitFor();
    await screenshot('file-preview');
    await page.locator('#new-tab').click();
    await page.locator('[data-page=terminal]').click();
    await page.locator('.terminal-status').filter({hasText:'recorded'}).waitFor();
    await screenshot('terminal');
    await page.locator('#chats').getByText('Saved messages',{exact:true}).click();
    await page.locator('#browser-empty').filter({hasText:'no folder'}).waitFor();
    assert.equal(await page.locator('.workspace-terminal, #file-body table').count(),0);
    assert.equal(await page.locator('#session-usage').isVisible(),false);
    assert.equal(await page.getByText('counts.csv',{exact:true}).count(),0);
    await page.locator('#chats').getByText(people.second[1],{exact:true}).click();
    await files.waitFor();
    assert.equal(await page.locator('.workspace-terminal').count(),0);
    await tray.click();
    assert.equal((await checkpoint()).completions,1);
    assert.deepEqual(errors, []);
    // The next request reuses this chat's execution and its earlier prompts.
    async function ask(text) {
      await page.locator('#agent-dialog').waitFor({state:'hidden'});
      await field.fill(text);
      assert.equal(await field.inputValue(),text);
      await page.locator('#mention-agent').click();
      await send.click();
    }
    await page.request.post(origin+'/test/expire-stream');
    await ask('Same task please');
    await page.getByRole('button',{name:'Reconnect',exact:true}).click();
    await answer(peer).nth(1).waitFor();
    await answer(page).nth(1).waitFor();
    assert.equal((await checkpoint()).tasks,1);
    // Corruption in the optional host link cannot block history or human sends.
    const key = await page.evaluate(() => Object.keys(localStorage).find(k=>k.startsWith('opensci.agent.')));
    const raw = await page.evaluate(k=>localStorage.getItem(k),key);
    await page.evaluate(k=>localStorage.setItem(k,'damaged'),key);
    await page.reload();
    await page.locator('#agent-activity').filter({hasText:'unavailable'}).waitFor();
    await answer(page).nth(1).waitFor();
    await field.fill('Human chat still works');
    await send.click();
    await peer.locator('#thread').getByText('Human chat still works').waitFor();
    await page.evaluate(([k,v])=>localStorage.setItem(k,v),[key,raw]);
    await page.reload();
    await answer(page).nth(1).waitFor();
    await page.locator('#participants').click();
    await page.locator('#remove-agent').click();
    await peer.locator('#thread').getByText('Removed agent on Fixture host',{exact:true}).waitFor();
    // Source belongs to the original device, even after disconnecting.
    const source = page.locator('[data-task-source]').first();
    const [task,space] = await Promise.all(['data-id','data-space'].map(attr=>source.getAttribute(attr)));
    const [,branch,event] = (await source.getAttribute('title')).match(/^Branch ([a-f0-9-]+) · Event ([a-f0-9-]+)$/);
    const opened = page.context().waitForEvent('page');
    await source.click();
    const hosted = await opened;
    await hosted.waitForURL(url=>url.pathname==='/connect/'+pin+'/workspace' &&
      url.searchParams.get('task')===task && url.searchParams.get('space')===space);
    await hosted.locator('#thread').getByText('Fixture reply',{exact:true}).first().waitFor({timeout:15000});
    // Compare the original answer with the ordinary hosted export, offline.
    await hosted.locator('#title').click();
    const downloading = hosted.waitForEvent('download',{timeout:12000});
    await hosted.locator('#export-session').click();
    const archive = await downloading;
    assert.equal(archive.suggestedFilename(),'belltower-'+task+'.bttrace');
    await archive.saveAs(traceDir+'/'+branch+'_'+event+'.bttrace');
    await hosted.close();
    await field.fill('@agent plain pasted text');
    await send.click();
    await peer.locator('#thread').getByText('@agent plain pasted text',{exact:true}).waitFor();
    assert.equal((await checkpoint()).completions,2);

    const sam = await signIn('third');
    await page.locator('#new-chat').click();
    await page.locator('#new-contact').click();
    await page.getByLabel('ORCID iD').fill(people.third[0]);
    await page.getByRole('button',{name:'Send request'}).click();
    await sam.locator('#chats').getByText('Ada',{exact:true}).click();
    await sam.getByRole('button',{name:'Accept',exact:true}).click();
    await page.locator('#title').filter({hasText:'Sam'}).waitFor();
    await page.locator('#new-chat').click();
    await page.locator('#new-group').click();
    for (const name of ['Lin','Sam']) await page.getByRole('checkbox',{name:new RegExp(name)}).check();
    await page.locator('#create-group').click();
    await page.locator('#group-dialog [role=alert]').filter({hasText:'accepted contacts'}).waitFor();
    await peer.locator('#new-chat').click();
    await peer.locator('#new-contact').click();
    await peer.getByLabel('ORCID iD').fill(people.third[0]);
    await peer.getByRole('button',{name:'Send request'}).click();
    await sam.locator('#chats').getByText('Lin',{exact:true}).click();
    await sam.getByRole('button',{name:'Accept',exact:true}).click();
    await peer.locator('#title').filter({hasText:'Sam'}).waitFor();
    await page.locator('#create-group').click();
    await page.locator('#title').filter({hasText:'Lin, Sam'}).waitFor();
    await peer.locator('#chats').getByText('Ada, Sam',{exact:true}).click();
    await sam.locator('#chats').getByText('Ada, Lin',{exact:true}).click();
    await field.fill('Which data should we review?');
    await send.click();
    await sam.locator('#thread').getByText('Which data should we review?').waitFor();
    await screenshot('group');
    await page.locator('#add-agent').click();
    await page.locator('#apply-agent').click();
    await ask('Separate group task');
    const question = page.getByRole('combobox',{name:'Which sample?'});
    await question.selectOption({label:'B'});
    await screenshot('question');
    assert.equal(await peer.getByRole('combobox',{name:'Which sample?'}).count(),0);
    await peer.locator('#message-input').fill('I will check the data.');
    await peer.locator('#send-message').click();
    await page.locator('#thread').getByText('I will check the data.').waitFor();
    assert.equal(await question.inputValue(),'B');
    await page.getByRole('button',{name:'Answer',exact:true}).click();
    const approve = page.getByRole('button',{name:'Approve once'});
    await approve.waitFor();
    await screenshot('approval');
    assert.equal(await sam.getByRole('button',{name:'Approve once'}).count(),0);
    // Losing host discovery cannot take away human sends. A targeted retry
    // must restore the pending approval without another message or reload.
    const account=origin+'/connect/desktop/account';
    await page.route(account,async route=>{
      const response=await route.fetch();
      const data=await response.json();
      for (const h of data.hosts) h.online=false;
      await route.fulfill({response,json:data});
    });
    await page.reload();
    const retryHost=page.getByRole('button',{name:'Refresh host'});
    await retryHost.waitFor();
    await field.fill('Still chatting while offline');
    assert.equal(await send.isEnabled(),true);
    await field.fill('');
    await page.unroute(account);
    await retryHost.click();
    await page.getByRole('button',{name:'Tool request',exact:true}).click();
    await page.locator('#inspector-body').filter({hasText:'echo sample'}).waitFor();
    await page.locator('#close').click();
    await approve.click();
    for (const p of [peer,sam,page]) await answer(p).waitFor();
    assert.equal((await checkpoint()).tasks,2);
    await screenshot('group-agent');

    // A second tab may watch but cannot deliver after the first detaches.
    await page.request.post(origin+'/test/hold');
    await ask('Disconnect before the answer');
    await waitForCompletionCount(6);
    const other = await page.context().newPage();
    await other.goto(page.url());
    await other.locator('#show-details').click();
    await other.locator('#browser-home [data-page=files]').waitFor();
    await other.locator('#participants').click();
    await other.locator('#remove-agent').waitFor();
    await page.locator('#participants').click();
    await page.locator('#remove-agent').click();
    await page.locator('#confirm-action').click();
    await peer.locator('#thread').getByText('Removed agent on Fixture host',{exact:true}).waitFor();
    await other.locator('#add-agent').waitFor();
    await other.locator('#browser-empty').waitFor();
    assert.equal(await other.locator('#browser-home [data-page=terminal]').isVisible(),false);
    await other.close();
    await page.request.post(origin+'/test/finish');
    await field.fill('Just us again');
    await send.click();
    await sam.locator('#thread').getByText('Just us again').waitFor();
    assert.equal(await answer(peer).count(),1);
    // A request that never reached the account journal cannot invoke the
    // host. Removing it must also release the outstanding operation.
    await page.locator('#add-agent').click();
    await page.locator('#apply-agent').click();
    await peer.locator('#thread').getByText('Added agent on Fixture host',{exact:true}).nth(1).waitFor();
    let rejectNext = true;
    await page.route('**/connect/inbox',async route => {
      if (!rejectNext || route.request().postDataJSON().op !== 'send') return route.fallback();
      rejectNext = false;
      return route.fulfill({status:409,json:{code:'devices_changed'}});
    });
    await ask('Never submitted');
    await page.getByRole('button',{name:'Remove from outbox',exact:true}).click();
    await page.locator('#confirm-action').click();
    await page.locator('#add-agent').waitFor();
    await peer.locator('#thread').getByText('Removed agent on Fixture host',{exact:true}).nth(1).waitFor();
    assert.equal(await peer.locator('#thread').getByText(/Never submitted/).count(),0);
    assert.equal((await checkpoint()).completions,6);
    assert.deepEqual(errors, []);
    await page.goto(origin + '/connect/account');
    await page.getByRole('button', {name:'Sign out'}).click();
    await page.getByRole('link', {name:'Sign in with ORCID'}).waitFor();
  }
} catch (error) {
  await screenshot('error');
  for (const p of [page,peer]) console.error((await p.locator('body').innerText()).slice(0,1200));
  console.error(errors);
  throw error;
} finally { await browser.close(); }
